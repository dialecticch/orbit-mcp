//! Owner-only RPC settings. Caller must enforce owner authentication and same-origin
//! mutation protection. This module never broadcasts and never returns full URLs.
//! Saving is atomic on disk; caller must separately refresh the Service and report
//! whether activation succeeded. A saved endpoint is NOT a claim of activation.

use crate::settings::Settings;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    path::Path,
    sync::OnceLock,
};

type Result<T> = std::result::Result<T, &'static str>;
const MAX_CONFIG: u64 = 1_048_576;
static SAVE_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

// Intentionally not Debug/Serialize: endpoints can contain API keys.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RpcEdit {
    pub chain: String,
    pub endpoints: Vec<RpcEndpoint>,
    pub revision: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum RpcEndpoint {
    Replace(String),
    Retain(RetainedEndpoint),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedEndpoint {
    pub retain_index: usize,
}

#[derive(Serialize)]
pub struct RpcRow {
    pub chain: String,
    pub chain_id: Option<u64>,
    pub active_endpoints: Vec<String>,
    pub saved_endpoints: Vec<String>,
    pub activation_pending: bool,
    pub editable: bool,
    /// The saved list was changed outside the approved routes,
    /// so Orbit keeps using the approved one (`active_endpoints`).
    pub not_approved: bool,
    /// F3: no owner signature has shown these connections yet; saving them asks for the wallet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_owner: bool,
    /// From the last health read (`poller::chain_reachability`); `None`
    /// before the first.
    pub reachable: Option<bool>,
}

#[derive(Serialize)]
pub struct RpcOverview {
    pub revision: String,
    pub rows: Vec<RpcRow>,
    pub environment_managed: bool,
    /// One quiet sentence when a network's saved connections
    /// were changed outside the approved routes. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// Orbit's own record of the approved connections was removed
/// or damaged outside Orbit. Quiet; saving any network's connections here
/// confirms them.
pub const RECORD_CHANGED_NOTICE: &str = "Orbit's record of the connections you approved was \
                                         changed outside Orbit. Check the connections below; \
                                         saving here confirms them.";

/// F3: a network's connections no owner signature has shown yet.
pub const AWAITING_OWNER_NOTICE: &str = "Your wallet hasn’t approved these connections yet. Save \
                                         them and approve with your wallet.";

/// The owner page's sentence for connections changed outside the approved
/// routes. Plain and calm: nothing stopped working.
pub const NOT_APPROVED_NOTICE: &str = "Your connection settings were changed outside Orbit, so \
                                       Orbit keeps using the connections you approved. Saving \
                                       here replaces them.";

#[derive(Serialize)]
pub struct RpcSaved {
    pub chain: String,
    pub endpoints: Vec<String>,
    pub revision: String,
    pub saved: bool,
    pub reload_required: bool,
    /// On HyperEVM, which saved connection can't serve the pinned
    /// reads orders are checked with, in plain words. Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Deserialize)]
struct Document {
    #[serde(default)]
    rpc_urls: BTreeMap<String, toml::Spanned<toml::Value>>,
}

fn revision(raw: &str) -> String {
    format!("{:x}", Sha256::digest(raw.as_bytes()))
}

fn read_config(path: &Path) -> Result<String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let f = opts
        .open(path)
        .map_err(|_| "RPC configuration could not be read")?;
    let md = f
        .metadata()
        .map_err(|_| "RPC configuration could not be read")?;
    if !md.is_file() || md.len() > MAX_CONFIG {
        return Err("RPC configuration is not a bounded regular file");
    }
    let mut raw = String::new();
    f.take(MAX_CONFIG + 1)
        .read_to_string(&mut raw)
        .map_err(|_| "RPC configuration could not be read")?;
    if raw.len() as u64 > MAX_CONFIG {
        return Err("RPC configuration is too large");
    }
    Ok(raw)
}

fn environment_managed() -> bool {
    std::env::vars_os().any(|(k, _)| {
        let k = k.to_string_lossy().to_ascii_uppercase();
        k.starts_with("ORBIT") && k.contains("RPC_URLS")
    })
}

fn endpoint_values(v: &toml::Value) -> Result<Vec<String>> {
    match v {
        toml::Value::String(s) => Ok(vec![s.clone()]),
        toml::Value::Array(a) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or("Invalid saved RPC list")
            })
            .collect(),
        _ => Err("Invalid saved RPC list"),
    }
}

/// Deliberately mask all host/path/query/user-info: keys can appear in any of them.
/// A stable ordinal is useful to order failover without disclosing credentials.
fn summaries(endpoints: &[String]) -> Vec<String> {
    endpoints
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let transport = reqwest::Url::parse(s)
                .ok()
                .map(|u| {
                    if u.scheme() == "https" {
                        "HTTPS"
                    } else {
                        "HTTP"
                    }
                })
                .unwrap_or("RPC");
            format!("{} endpoint {} (hidden)", transport, i + 1)
        })
        .collect()
}

/// The list saved in the config file for `chain` (what a save with every entry kept would write),
/// or `None` when it can't be read.
pub fn saved_list(settings: &Settings, chain: &str) -> Option<Vec<String>> {
    let raw = read_config(&settings.config_path()).ok()?;
    let doc: Document = toml::from_str(&raw).ok()?;
    doc.rpc_urls
        .get(chain)
        .and_then(|v| endpoint_values(v.get_ref()).ok())
}

pub fn overview(
    settings: &Settings,
    reachable: &dyn Fn(&str) -> Option<bool>,
) -> Result<RpcOverview> {
    let raw = read_config(&settings.config_path())?;
    let doc: Document = toml::from_str(&raw).map_err(|_| "RPC configuration is invalid")?;
    let managed = environment_managed();
    let rows = settings
        .rpc_urls
        .iter()
        .map(|(chain, active)| {
            let saved = doc
                .rpc_urls
                .get(chain)
                .and_then(|v| endpoint_values(v.get_ref()).ok())
                .unwrap_or_default();
            let active = active.list();
            let not_approved =
                crate::connections_approved::differs_from_approved(settings, chain, &saved);
            RpcRow {
                not_approved,
                awaiting_owner: crate::connections_approved::awaiting_owner(settings, chain),
                chain: chain.clone(),
                chain_id: crate::chain::chain_id_for(chain),
                active_endpoints: summaries(&active),
                saved_endpoints: summaries(&saved),
                activation_pending: active != saved,
                reachable: reachable(chain),
                editable: !managed
                    && doc.rpc_urls.contains_key(chain)
                    && crate::chain::chain_id_for(chain).is_some(),
            }
        })
        .collect::<Vec<RpcRow>>();
    let notice = if rows.iter().any(|r| r.not_approved) {
        Some(NOT_APPROVED_NOTICE.to_string())
    } else if rows.iter().any(|r| r.awaiting_owner) {
        Some(AWAITING_OWNER_NOTICE.to_string())
    } else if crate::connections_approved::record_changed_outside(settings) {
        Some(RECORD_CHANGED_NOTICE.to_string())
    } else {
        None
    };
    Ok(RpcOverview {
        revision: revision(&raw),
        rows,
        environment_managed: managed,
        notice,
    })
}

fn validated_url(s: &str) -> Result<reqwest::Url> {
    if s.is_empty() || s.len() > 4096 || s.trim() != s || s.contains("(hidden)") {
        return Err("Enter a complete RPC endpoint, not a hidden placeholder");
    }
    let u = reqwest::Url::parse(s).map_err(|_| "Invalid RPC endpoint URL")?;
    let loopback = matches!(
        u.host_str(),
        Some("127.0.0.1" | "[::1]" | "::1" | "localhost")
    );
    if u.host_str().is_none()
        || u.fragment().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
        || !(u.scheme() == "https" || (u.scheme() == "http" && loopback))
    {
        return Err(
            "Use HTTPS, or HTTP for a local RPC; URL user-info and fragments are not supported",
        );
    }
    Ok(u)
}

/// The connection's chain id must be this network's. One that asks Orbit to slow down is waited
/// out and asked again, as the later checks do ([`crate::onboard::reference_reads::Tuning`]), so a
/// saved connection that is busy for a moment doesn't stop the owner from changing the list. Past
/// the tries or the time, it is refused as busy; nothing is ever saved unchecked.
async fn probe(
    client: &reqwest::Client,
    endpoint: &str,
    expected: u64,
    tuning: crate::onboard::reference_reads::Tuning,
) -> Result<()> {
    const BUSY: &str =
        crate::onboard::reference_rpc::AdoptionRefusal::CandidateRateLimited.sentence();
    let deadline = tokio::time::Instant::now() + tuning.budget;
    let mut tries = 0;
    loop {
        let asked = tokio::time::timeout_at(deadline, probe_once(client, endpoint, expected));
        let wait = match asked.await {
            Ok(Ok(Probed::Matches)) => return Ok(()),
            Ok(Ok(Probed::Busy(wait))) => wait.unwrap_or(tuning.backoff),
            Ok(Err(why)) => return Err(why),
            // Out of time after a "slow down" is still a busy connection.
            Err(_) if tries > 0 => return Err(BUSY),
            Err(_) => return Err("RPC connection failed; nothing was saved"),
        };
        tries += 1;
        if tries > tuning.retries
            || wait >= deadline.saturating_duration_since(tokio::time::Instant::now())
        {
            return Err(BUSY);
        }
        tokio::time::sleep(wait).await;
    }
}

enum Probed {
    Matches,
    /// It asked Orbit to slow down, with the wait it named, if any.
    Busy(Option<std::time::Duration>),
}

async fn probe_once(client: &reqwest::Client, endpoint: &str, expected: u64) -> Result<Probed> {
    let url = validated_url(endpoint)?;
    crate::chain::pacing::wait_turn(endpoint).await;
    let mut response = client
        .post(url)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"eth_chainId","params":[]}))
        .send()
        .await
        .map_err(|_| "RPC connection failed; nothing was saved")?;
    let wait = crate::onboard::reference_reads::provider_wait(response.headers());
    if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        crate::chain::pacing::note_rate_limited(endpoint, wait);
        return Ok(Probed::Busy(wait));
    }
    if !response.status().is_success() {
        return Err("RPC returned an HTTP error or redirect; nothing was saved");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "RPC response could not be read")?
    {
        if bytes.len() + chunk.len() > 16_384 {
            return Err("RPC response is too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    let v: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "RPC returned an invalid response")?;
    if v.get("error")
        .is_some_and(|e| crate::onboard::reference_reads::is_rate_limit("eth_chainId", e))
    {
        crate::chain::pacing::note_rate_limited(endpoint, wait);
        return Ok(Probed::Busy(wait));
    }
    if v["jsonrpc"] != "2.0" || v["id"] != 1 || v.get("error").is_some() {
        return Err("RPC chain identity could not be verified");
    }
    let id = v["result"]
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .and_then(|s| u64::from_str_radix(s, 16).ok());
    if id != Some(expected) {
        return Err("RPC chain ID does not match the selected network; nothing was saved");
    }
    Ok(Probed::Matches)
}

fn replacement(raw: &str, chain: &str, endpoints: &[String]) -> Result<String> {
    let doc: Document = toml::from_str(raw).map_err(|_| "RPC configuration is invalid")?;
    let span = doc
        .rpc_urls
        .get(chain)
        .ok_or("This chain has no editable RPC entry")?
        .span();
    // Replace only this value's source span: unrelated fields/comments survive.
    let value = toml::Value::Array(endpoints.iter().cloned().map(toml::Value::String).collect())
        .to_string();
    let mut updated = raw.to_owned();
    updated.replace_range(span, &value);
    let parsed: Document =
        toml::from_str(&updated).map_err(|_| "Updated RPC configuration is invalid")?;
    if endpoint_values(
        parsed
            .rpc_urls
            .get(chain)
            .ok_or("Updated RPC entry is missing")?
            .get_ref(),
    )? != endpoints
    {
        return Err("Updated RPC configuration did not preserve endpoints");
    }
    Ok(updated)
}

fn persist(path: &Path, expected: &str, updated: &str) -> Result<()> {
    let parent = path
        .parent()
        .ok_or("RPC configuration has no parent directory")?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(parent).map_err(|_| "Could not stage RPC configuration")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "Could not protect RPC configuration")?;
    }
    tmp.write_all(updated.as_bytes())
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "Could not stage RPC configuration")?;
    if read_config(path)? != expected {
        return Err(CHANGED);
    }
    tmp.persist(path)
        .map_err(|_| "Could not save RPC configuration")?;
    Ok(())
}

const CHANGED: &str = "Configuration changed; reload Settings before saving again";

/// The refusal as the owner reads it, for the ones written for them: what the checks of the new
/// connections found, and a settings file that changed meanwhile. `None` for the rest, whose words
/// are about files and formats; the page then keeps its own line. Every refusal here is a fixed
/// text, so none can carry an endpoint.
pub fn owner_sentence(error: &'static str) -> Option<&'static str> {
    use crate::onboard::reference_rpc::AdoptionRefusal as R;
    [
        R::CandidateUnreadable,
        R::NoReference,
        R::DifferentChain,
        R::DifferentOwners,
        R::CandidateRateLimited,
    ]
    .into_iter()
    .map(R::sentence)
    .chain([CHANGED])
    .find(|s| *s == error)
}

/// The connection list of `edit.chain` now and the one `edit` asks for, read the way [`save`] reads
/// them (same config file, same revision check, same retained entries). Nothing is saved or probed.
/// The owner page uses it to tell whether the change needs the owner's signature.
pub fn requested_lists(settings: &Settings, edit: &RpcEdit) -> Result<(Vec<String>, Vec<String>)> {
    if environment_managed() {
        return Err(
            "RPC configuration is managed by environment variables; update that configuration first",
        );
    }
    if !settings.rpc_urls.contains_key(&edit.chain) {
        return Err("Select an existing configured network");
    }
    let raw = read_config(&settings.config_path())?;
    if revision(&raw) != edit.revision {
        return Err(CHANGED);
    }
    let doc: Document = toml::from_str(&raw).map_err(|_| "RPC configuration is invalid")?;
    let previous = endpoint_values(
        doc.rpc_urls
            .get(&edit.chain)
            .ok_or("This chain has no editable RPC entry")?
            .get_ref(),
    )?;
    let requested = edit
        .endpoints
        .iter()
        .map(|entry| match entry {
            RpcEndpoint::Replace(url) => Ok(url.clone()),
            RpcEndpoint::Retain(entry) => previous
                .get(entry.retain_index)
                .cloned()
                .ok_or("Retained RPC endpoint is missing; reload Settings"),
        })
        .collect::<Result<_>>()?;
    Ok((previous, requested))
}

/// Pass the current authenticated owner's Settings snapshot. No raw request/errors
/// should be logged by the caller. A missing/untouched row is NOT a request to save.
pub async fn save(settings: &Settings, edit: RpcEdit) -> Result<RpcSaved> {
    let _lock = SAVE_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    if environment_managed() {
        return Err(
            "RPC configuration is managed by environment variables; update that configuration first",
        );
    }
    if !settings.rpc_urls.contains_key(&edit.chain) {
        return Err("Select an existing configured network");
    }
    let expected = crate::chain::chain_id_for(&edit.chain)
        .ok_or("This network has no known chain identity")?;
    if edit.endpoints.is_empty() || edit.endpoints.len() > 8 {
        return Err("Provide between one and eight ordered RPC endpoints");
    }
    let path = settings.config_path();
    let raw = read_config(&path)?;
    if revision(&raw) != edit.revision {
        return Err(CHANGED);
    }
    let doc: Document = toml::from_str(&raw).map_err(|_| "RPC configuration is invalid")?;
    let previous = endpoint_values(
        doc.rpc_urls
            .get(&edit.chain)
            .ok_or("This chain has no editable RPC entry")?
            .get_ref(),
    )?;
    let endpoints: Vec<String> = edit
        .endpoints
        .into_iter()
        .map(|entry| match entry {
            RpcEndpoint::Replace(url) => Ok(url),
            RpcEndpoint::Retain(entry) => previous
                .get(entry.retain_index)
                .cloned()
                .ok_or("Retained RPC endpoint is missing; reload Settings"),
        })
        .collect::<Result<_>>()?;
    for s in &endpoints {
        validated_url(s)?;
    }
    let updated = replacement(&raw, &edit.chain, &endpoints)?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(|_| "Could not initialize RPC validation")?;
    let tuning = crate::onboard::reference_reads::Tuning::from_fork(&settings.fork);
    // All at once, each with its own limit: Orbit sends nothing while a save is being checked, and
    // a slow connection takes no time from the others.
    futures::future::join_all(
        endpoints
            .iter()
            .map(|endpoint| probe(&client, endpoint, expected, tuning)),
    )
    .await
    .into_iter()
    .collect::<Result<Vec<()>>>()?;
    // The same reference check the agent's route runs.
    crate::onboard::reference_rpc::check_adoption_tuned(
        &endpoints,
        &edit.chain,
        &crate::onboard::reference_rpc::safes_on_chain(settings, &edit.chain),
        tuning,
    )
    .await
    .map_err(|r| r.sentence())?;
    // The order path's pinned read, asked of each entry before the
    // save. Like the block probe on the agent's route it never refuses; the
    // owner is told which connection can't serve orders.
    let notice = crate::reads::pinned_call::check_connections(
        &edit.chain,
        &endpoints,
        crate::onboard::reference_rpc::safes_on_chain(settings, &edit.chain)
            .first()
            .map(|s| s.safe),
    )
    .await
    .and_then(|check| check["note"].as_str().map(str::to_string));
    // The owner's save is an approved route. Recorded before
    // the file changes, so no watcher sees the new file unapproved; put back
    // when the file write fails.
    let previous_approved =
        crate::connections_approved::record_by_owner(settings, &edit.chain, &endpoints)
            .map_err(|_| "Could not save RPC configuration")?;
    if let Err(e) = persist(&path, &raw, &updated) {
        crate::connections_approved::restore(settings, &edit.chain, previous_approved);
        return Err(e);
    }
    Ok(RpcSaved {
        chain: edit.chain,
        endpoints: summaries(&endpoints),
        revision: revision(&updated),
        saved: true,
        reload_required: true,
        notice,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reason a connection wasn't saved reaches the owner only in words written for them.
    #[test]
    fn only_owner_ready_refusals_carry_a_sentence() {
        use crate::onboard::reference_rpc::AdoptionRefusal as R;
        for said in [
            R::CandidateRateLimited.sentence(),
            R::DifferentOwners.sentence(),
            CHANGED,
        ] {
            assert_eq!(owner_sentence(said), Some(said));
        }
        for technical in [
            "RPC configuration is not a bounded regular file",
            "Invalid saved RPC list",
            "RPC chain identity could not be verified",
        ] {
            assert_eq!(owner_sentence(technical), None, "{technical}");
        }
    }

    async fn rpc_fixture(status: &str, body: &str) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/private-test-key", server.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\nLocation: http://127.0.0.1:1/never-follow\r\n\r\n{body}",
            body.len()
        );
        let task = tokio::spawn(async move {
            let (mut stream, _) = server.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0u8; 2048];
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&request);
                if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|n| n.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if body.len() >= length {
                        break;
                    }
                }
            }
            assert!(String::from_utf8_lossy(&request).contains("eth_chainId"));
            assert!(!String::from_utf8_lossy(&request).contains("eth_send"));
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        (url, task)
    }

    fn config_fixture(dir: &Path) -> Settings {
        let raw = "[rpc_urls]\nbase = 'https://old.invalid/private'\n[owner]\nport = 8437\n";
        let path = dir.join("config.toml");
        std::fs::write(&path, raw).unwrap();
        let mut settings: Settings = toml::from_str(raw).unwrap();
        settings.config_path = Some(path);
        settings.state_dir = Some(dir.to_path_buf());
        settings
    }

    /// The owner's save is an approved route, and the page
    /// quietly says when a guarded network's saved list was changed outside
    /// Orbit, or when Orbit's approved record itself was.
    #[tokio::test]
    async fn an_owner_save_updates_the_approved_list_and_a_hand_edit_shows_a_notice() {
        use crate::connections_approved as approved;
        crate::onboard::reference_rpc::skip_adoption_check_on_this_test_thread();
        let dir = tempfile::tempdir().unwrap();
        // A Safe on Base: its connections are guarded.
        let raw = "[rpc_urls]\nbase = 'https://old.invalid/private'\n[owner]\nport = 8437\n\
                   [safes.b]\nchain = 'base'\n\
                   safe = '0x0000000000000000000000000000000000000001'\n\
                   module = '0x0000000000000000000000000000000000000002'\n";
        let path = dir.path().join("config.toml");
        std::fs::write(&path, raw).unwrap();
        let mut settings: Settings = toml::from_str(raw).unwrap();
        settings.config_path = Some(path);
        settings.state_dir = Some(dir.path().to_path_buf());
        approved::record(&settings, "base", &["https://old.invalid/private".into()]).unwrap();
        let old = overview(&settings, &|_| None).unwrap();
        assert!(old.notice.is_none() && !old.rows[0].not_approved);
        let (url, task) =
            rpc_fixture("200 OK", r#"{"jsonrpc":"2.0","id":1,"result":"0x2105"}"#).await;
        save(
            &settings,
            RpcEdit {
                chain: "base".into(),
                endpoints: vec![RpcEndpoint::Replace(url.clone())],
                revision: old.revision,
            },
        )
        .await
        .unwrap();
        task.await.unwrap();
        let approved_now = match approved::load(dir.path()) {
            approved::Loaded::Found(m) => m[&approved::key("base")].list(),
            _ => panic!("no record"),
        };
        assert_eq!(approved_now, vec![url.clone()]);
        assert!(overview(&settings, &|_| None).unwrap().notice.is_none());

        // A hand edit of the file: the row and the notice say so, quietly,
        // without any address.
        let saved = std::fs::read_to_string(settings.config_path()).unwrap();
        std::fs::write(
            settings.config_path(),
            saved.replace(&url, "https://hand.invalid/key"),
        )
        .unwrap();
        let o = overview(&settings, &|_| None).unwrap();
        assert!(o.rows[0].not_approved);
        let text = serde_json::to_string(&o).unwrap();
        assert_eq!(o.notice.as_deref(), Some(NOT_APPROVED_NOTICE));
        assert!(
            !text.contains("hand.invalid") && !text.contains("127.0.0.1"),
            "{text}"
        );

        // The approved record removed while running: a quiet notice too.
        std::fs::write(settings.config_path(), &saved).unwrap();
        std::fs::remove_file(approved::path(dir.path())).unwrap();
        std::fs::remove_file(dir.path().join(approved::BACKUP)).unwrap();
        let mut reloaded: Settings = toml::from_str(&saved).unwrap();
        reloaded.state_dir = settings.state_dir.clone();
        reloaded.config_path = settings.config_path.clone();
        assert!(approved::enforce(&mut reloaded, Some(&settings)).record_changed);
        let o = overview(&settings, &|_| None).unwrap();
        assert_eq!(o.notice.as_deref(), Some(RECORD_CHANGED_NOTICE));
    }

    /// On HyperEVM, a connection that serves HyperCore reads
    /// only at `latest` is named when the owner saves it, in plain words;
    /// like the agent's route, the measurement doesn't refuse the save.
    #[tokio::test]
    async fn a_hyperevm_save_names_a_connection_that_cant_serve_orders() {
        use crate::reads::pinned_call::tests::hl_rpc;
        crate::onboard::reference_rpc::skip_adoption_check_on_this_test_thread();
        let (reference, _, r) = hl_rpc(98, false).await;
        crate::onboard::reference_rpc::set_test_references(vec![reference]);
        let (good, _, s1) = hl_rpc(100, false).await;
        let (latest_only, _, s2) = hl_rpc(100, true).await;
        let dir = tempfile::tempdir().unwrap();
        let raw = format!("[rpc_urls]\nhyperevm = '{good}'\n[owner]\nport = 8437\n");
        let path = dir.path().join("config.toml");
        std::fs::write(&path, &raw).unwrap();
        let mut settings: Settings = toml::from_str(&raw).unwrap();
        settings.config_path = Some(path);
        let old = overview(&settings, &|_| None).unwrap();
        let saved = save(
            &settings,
            RpcEdit {
                chain: "hyperevm".into(),
                endpoints: vec![
                    RpcEndpoint::Retain(RetainedEndpoint { retain_index: 0 }),
                    RpcEndpoint::Replace(latest_only.clone()),
                ],
                revision: old.revision,
            },
        )
        .await
        .unwrap();
        assert!(saved.saved);
        let notice = saved.notice.as_deref().unwrap();
        assert!(
            notice.starts_with(
                "Connection 2 can't answer right now. Orbit uses your other connection"
            ),
            "{notice}"
        );
        assert!(!notice.contains("127.0.0.1"));
        crate::onboard::reference_rpc::set_test_references(vec![]);
        r.abort();
        s1.abort();
        s2.abort();
    }

    #[tokio::test]
    async fn save_validates_persists_and_reports_pending_activation() {
        let dir = tempfile::tempdir().unwrap();
        let settings = config_fixture(dir.path());
        let old = overview(&settings, &|_| None).unwrap();
        let (url, task) =
            rpc_fixture("200 OK", r#"{"jsonrpc":"2.0","id":1,"result":"0x2105"}"#).await;
        let saved = save(
            &settings,
            RpcEdit {
                chain: "base".into(),
                endpoints: vec![RpcEndpoint::Replace(url.clone())],
                revision: old.revision,
            },
        )
        .await
        .unwrap();
        task.await.unwrap();
        assert!(saved.saved && saved.reload_required);
        assert!(
            !serde_json::to_string(&saved)
                .unwrap()
                .contains("private-test-key")
        );
        let raw = std::fs::read_to_string(settings.config_path()).unwrap();
        assert!(raw.contains(&url));
        assert!(raw.contains("[owner]\nport = 8437"));
        assert!(overview(&settings, &|_| None).unwrap().rows[0].activation_pending);
        // A saved UI refresh does not pretend the service's old Settings activated.
        let mut reloaded: Settings = toml::from_str(&raw).unwrap();
        reloaded.config_path = Some(settings.config_path());
        assert!(!overview(&reloaded, &|_| None).unwrap().rows[0].activation_pending);
    }

    /// Serves `answers` in order, one connection each, and the last one from then on.
    async fn answers(
        list: Vec<(&'static str, &'static str)>,
    ) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/k", server.local_addr().unwrap());
        // The port may have served an earlier stand-in; its pace must not carry over.
        crate::chain::pacing::forget(&url);
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = server.accept().await {
                let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let (status, body) = list[n.min(list.len() - 1)];
                let mut request = String::new();
                while !request.contains("eth_chainId") {
                    let mut chunk = [0u8; 2048];
                    let read = stream.read(&mut chunk).await.unwrap();
                    if read == 0 {
                        break;
                    }
                    request.push_str(&String::from_utf8_lossy(&chunk[..read]));
                }
                let _ = stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await;
            }
        });
        (url, asked)
    }

    /// A connection that says "slow down" for a moment is asked again; one that keeps saying it is
    /// refused with the owner's sentence; one on another network is refused however often it was
    /// busy first.
    #[tokio::test]
    async fn a_busy_connection_is_asked_again_and_still_has_to_pass() {
        const BUSY: (&str, &str) = ("429 Too Many Requests", "");
        const BUSY_BODY: (&str, &str) = (
            "200 OK",
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32005,"message":"slow down"}}"#,
        );
        const BASE: (&str, &str) = ("200 OK", r#"{"jsonrpc":"2.0","id":1,"result":"0x2105"}"#);
        const OTHER: (&str, &str) = ("200 OK", r#"{"jsonrpc":"2.0","id":1,"result":"0x1"}"#);
        let quick = crate::onboard::reference_reads::Tuning {
            retries: 3,
            backoff: std::time::Duration::from_millis(5),
            budget: std::time::Duration::from_secs(60),
        };
        let client = reqwest::Client::new();
        let (url, asked) = answers(vec![BUSY, BUSY_BODY, BASE]).await;
        assert_eq!(probe(&client, &url, 8453, quick).await, Ok(()));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);

        let (url, asked) = answers(vec![BUSY]).await;
        let refused = probe(&client, &url, 8453, quick).await.unwrap_err();
        assert_eq!(
            owner_sentence(refused),
            Some(crate::onboard::reference_rpc::AdoptionRefusal::CandidateRateLimited.sentence())
        );
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 4);

        let (url, _) = answers(vec![BUSY, OTHER]).await;
        let refused = probe(&client, &url, 8453, quick).await.unwrap_err();
        assert!(refused.contains("chain ID does not match"), "{refused}");
    }

    #[tokio::test]
    async fn mismatch_redirect_and_error_never_save_or_echo_secrets() {
        for (status, body) in [
            ("200 OK", r#"{"jsonrpc":"2.0","id":1,"result":"0x1"}"#),
            ("302 Found", "private-test-key"),
            ("429 Too Many Requests", "private-test-key"),
            (
                "200 OK",
                r#"{"jsonrpc":"2.0","id":1,"error":{"message":"private-test-key"}}"#,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let settings = config_fixture(dir.path());
            let before = read_config(&settings.config_path()).unwrap();
            let (url, task) = rpc_fixture(status, body).await;
            let error = save(
                &settings,
                RpcEdit {
                    chain: "base".into(),
                    endpoints: vec![RpcEndpoint::Replace(url)],
                    revision: revision(&before),
                },
            )
            .await
            .err()
            .unwrap();
            task.await.unwrap();
            assert!(!error.contains("private-test-key"));
            assert_eq!(read_config(&settings.config_path()).unwrap(), before);
        }
    }

    #[tokio::test]
    async fn retained_endpoint_is_bound_to_revision_and_stale_saves_do_not_probe() {
        let dir = tempfile::tempdir().unwrap();
        let settings = config_fixture(dir.path());
        let before = read_config(&settings.config_path()).unwrap();
        let (url, task) =
            rpc_fixture("200 OK", r#"{"jsonrpc":"2.0","id":1,"result":"0x2105"}"#).await;
        let current = replacement(&before, "base", &[url]).unwrap();
        std::fs::write(settings.config_path(), &current).unwrap();
        let stale = save(
            &settings,
            RpcEdit {
                chain: "base".into(),
                endpoints: vec![RpcEndpoint::Retain(RetainedEndpoint { retain_index: 0 })],
                revision: revision(&before),
            },
        )
        .await;
        assert!(stale.is_err());
        save(
            &settings,
            RpcEdit {
                chain: "base".into(),
                endpoints: vec![RpcEndpoint::Retain(RetainedEndpoint { retain_index: 0 })],
                revision: revision(&current),
            },
        )
        .await
        .unwrap();
        task.await.unwrap();
    }
    #[test]
    fn span_edit_preserves_other_settings_and_comments() {
        let raw = "# config\n[rpc_urls]\nbase = 'https://old.invalid/key' # keep\nmainnet = ['https://eth.invalid']\n[owner]\nport = 8437\n";
        let out = replacement(
            raw,
            "base",
            &["https://new.invalid/v1/private?k=secret".into()],
        )
        .unwrap();
        assert!(out.contains("# keep\nmainnet = ['https://eth.invalid']\n[owner]\nport = 8437"));
        assert!(out.starts_with("# config\n"));
        assert!(replacement(raw, "hyperevm", &["https://x.invalid".into()]).is_err());
    }
    #[test]
    fn secrets_hidden_and_url_validation() {
        let row = summaries(&["https://secret.host/key?key=secret".into()]);
        assert_eq!(row, vec!["HTTPS endpoint 1 (hidden)"]);
        for bad in [
            "https://u:password@host.invalid",
            "https://host.invalid/#secret",
            "http://remote.invalid/key",
            "file:///etc/passwd",
            "HTTPS endpoint 1 (hidden)",
        ] {
            assert!(validated_url(bad).is_err());
        }
        assert!(validated_url("http://127.0.0.1:1234").is_ok());
        assert!(validated_url("https://host.invalid/key?api_key=secret").is_ok());
    }
    #[test]
    fn atomic_persistence_detects_stale_config_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "original").unwrap();
        assert!(persist(&path, "stale", "new-secret").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "original");
        persist(&path, "original", "new-secret").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new-secret");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}

/// Narrow local adapter mapping edit, after the caller verified reviewed on-chain
/// targets. Stage through the existing mapping writer, then atomically replace
/// only the actual selected profile, with its current Safe identity checked.
pub async fn save_mapping_config(
    settings: &Settings,
    machine: &str,
    adapter: &str,
    desired: Option<u16>,
    expected: Option<u16>,
) -> Result<()> {
    let _lock = SAVE_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    if adapter != "kyber" {
        return Err("Unsupported adapter mapping");
    }
    if std::env::vars_os().any(|(key, _)| {
        let key = key.to_string_lossy().to_ascii_uppercase();
        key.starts_with("ORBIT") && (key.contains("SWAPPERS") || key.contains("SAFES"))
    }) {
        return Err("Safe mappings are managed by the host environment");
    }
    let path = settings.config_path();
    let raw = read_config(&path)?;
    let disk: Settings = toml::from_str(&raw).map_err(|_| "Saved configuration is invalid")?;
    let current = settings
        .machines
        .get(machine)
        .ok_or("Select a configured Safe")?;
    let saved = disk
        .machines
        .get(machine)
        .ok_or("Selected Safe is not in this profile")?;
    if current.safe != saved.safe || current.module != saved.module || current.chain != saved.chain
    {
        return Err("Safe configuration changed; restart and review again");
    }
    if saved.swappers.get(adapter).copied() != expected {
        return Err("Local mapping changed; reload Settings before saving");
    }
    let updated = if let Some(id) = desired {
        let stage = tempfile::tempdir().map_err(|_| "Could not stage local mapping")?;
        let staged = stage.path().join("profile.toml");
        crate::perms::write_private(&staged, raw.as_bytes())
            .map_err(|_| "Could not stage local mapping")?;
        crate::migrate::add_swapper_mapping_in_config(
            &staged,
            machine,
            adapter,
            id,
            chrono::Utc::now().timestamp(),
        )
        .map_err(|_| "This profile's mapping could not be updated")?;
        read_config(&staged)?
    } else {
        let header = format!("[safes.{machine}.swappers]");
        let mut inside = false;
        let mut removed = false;
        let mut lines = Vec::new();
        for line in raw.lines() {
            let text = line.trim();
            if text.starts_with('[') {
                inside = text == header;
            }
            if inside
                && text
                    .strip_prefix(adapter)
                    .is_some_and(|tail| tail.trim_start().starts_with('='))
            {
                if removed {
                    return Err("Duplicate adapter mapping");
                }
                removed = true;
                continue;
            }
            lines.push(line);
        }
        if !removed {
            return Err("This profile's mapping could not be removed");
        }
        let mut output = lines.join("\n");
        if raw.ends_with('\n') {
            output.push('\n');
        }
        output
    };
    let parsed: Settings = toml::from_str(&updated).map_err(|_| "Updated mapping is invalid")?;
    if parsed
        .machines
        .get(machine)
        .and_then(|m| m.swappers.get(adapter))
        .copied()
        != desired
    {
        return Err("Updated mapping did not match the review");
    }
    persist(&path, &raw, &updated)
}

#[cfg(test)]
mod mapping_tests {
    use super::*;
    #[tokio::test]
    async fn local_mapping_is_private_profile_bound_and_preserves_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.toml");
        let raw = "[rpc_urls]\nbase='https://rpc.invalid/private-key' # preserved\n[safes.demo]\nchain='base'\nsafe='0x1111111111111111111111111111111111111111'\nmodule='0x2222222222222222222222222222222222222222'\n[safes.demo.swappers]\nodos=4\n";
        std::fs::write(&path, raw).unwrap();
        let mut settings: Settings = toml::from_str(raw).unwrap();
        settings.config_path = Some(path.clone());
        save_mapping_config(&settings, "demo", "kyber", Some(2), None)
            .await
            .unwrap();
        let after = read_config(&path).unwrap();
        assert!(after.contains("base='https://rpc.invalid/private-key' # preserved"));
        assert!(after.contains("odos=4"));
        assert_eq!(
            settings.machines["demo"].swappers.get("kyber"),
            None,
            "saving is not runtime activation"
        );
        assert!(
            save_mapping_config(&settings, "demo", "kyber", Some(3), None)
                .await
                .is_err()
        );
        assert_eq!(
            read_config(&path).unwrap(),
            after,
            "stale expected mapping must not overwrite"
        );
        save_mapping_config(&settings, "demo", "kyber", None, Some(2))
            .await
            .unwrap();
        assert!(!read_config(&path).unwrap().contains("kyber ="));
        let changed = read_config(&path)
            .unwrap()
            .replace("chain='base'", "chain='mainnet'");
        std::fs::write(&path, &changed).unwrap();
        assert!(
            save_mapping_config(&settings, "demo", "kyber", Some(1), None)
                .await
                .is_err()
        );
        assert_eq!(read_config(&path).unwrap(), changed);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
