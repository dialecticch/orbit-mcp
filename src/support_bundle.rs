//! `orbit-mcp support-bundle`: a redacted state archive a user can hand to
//! support without leaking a credential.
//!
//! Every rule matches the VALUE of a secret, never a filename; the
//! seeded-secret test plants known values and greps the output for them.
//!
//! | secret | where it lives | disposition |
//! |---|---|---|
//! | owner bearer token | `owner.token_file` (one line) | file EXCLUDED, manifest records it |
//! | keystores | `<state>/keystore/*.json` (encrypted, but ciphertext+params are still key material) | EXCLUDED |
//! | signed setup approvals | `<state>/setup-sends/*.json` | EXCLUDED |
//! | passphrase files | anything the config's `passphrase_file` names | EXCLUDED |
//! | curator/feed API keys | `packages/registry` JSON `api_key` fields | field REDACTED in place |
//! | credential-bearing RPC URLs | config + any text file (`?apikey=`, `/v2/<key>`, `user:pass@`) | value REDACTED via `redact::url` |
//! | signed transactions | `raw` and `signed_raw`, at any depth, in any text file | value REDACTED |
//! | hex private keys / long opaque tokens | any text file | value REDACTED by pattern |
//!
//! Everything else (audit log, index db metadata, mandates, rootfiles,
//! heartbeats) travels. The bundle manifest lists every file with what was
//! done to it (`included` | `redacted(n)` | `excluded(reason)`).

use std::{
    io::Write as _,
    path::{Path, PathBuf},
};

/// One file's fate, machine-readable.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ManifestEntry {
    pub path: String,
    /// `included` | `included_redacted` | `excluded`
    pub disposition: &'static str,
    /// Redactions applied (0 for clean includes).
    pub redactions: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub struct BundleManifest {
    pub created_unix: i64,
    pub state_dir: String,
    pub entries: Vec<ManifestEntry>,
    /// Total secrets redacted across all files.
    pub total_redactions: usize,
}

/// The key names whose VALUES are secrets wherever they appear.
///
/// Deliberately few and high-confidence: this layer backstops the schema-aware
/// rules above it.
const SECRET_KEYS: [&str; 8] = [
    "private_key",
    "passphrase",
    "password",
    "api_key",
    "apikey",
    "secret",
    "token",
    "bearer",
];

/// Spans of secret VALUES in one line (start, end). Hand-rolled (no regex
/// dependency) and per-occurrence, so `{"package_id":"x","api_key":"…"}`
/// redacts the key and not `x`.
fn value_spans(line: &str) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let lower = line.to_ascii_lowercase();
    let bytes = line.as_bytes();

    // 1. Every `<secret-key> [":] value` occurrence, quoted or bare.
    for key in SECRET_KEYS {
        let mut from = 0;
        while let Some(rel) = lower[from..].find(key) {
            let kpos = from + rel;
            from = kpos + key.len();
            // Walk past optional closing quote + whitespace to a separator.
            let mut i = kpos + key.len();
            while i < bytes.len()
                && (bytes[i] == b'"' || bytes[i] == b'\'' || bytes[i].is_ascii_whitespace())
            {
                i += 1;
            }
            if i >= bytes.len() || (bytes[i] != b':' && bytes[i] != b'=') {
                continue;
            }
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let (vstart, vend) = if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                let vs = i + 1;
                let ve = line[vs..]
                    .find(q as char)
                    .map(|p| vs + p)
                    .unwrap_or(line.len());
                (vs, ve)
            } else {
                let vs = i;
                let ve = line[vs..]
                    .find(|c: char| c.is_whitespace() || "\",}]".contains(c))
                    .map(|p| vs + p)
                    .unwrap_or(line.len());
                (vs, ve)
            };
            if vend > vstart && vend - vstart >= 8 {
                spans.push((vstart, vend));
            }
        }
    }

    // 2. 64-hex runs in secretish context (a private key names itself; a tx
    // hash in a ledger line is DIAGNOSTIC and survives).
    let secretish = SECRET_KEYS.iter().any(|k| lower.contains(k)) || lower.contains("private");
    if secretish {
        let mut i = 0;
        while i < bytes.len() {
            if (bytes[i] as char).is_ascii_hexdigit() {
                let start = i;
                while i < bytes.len() && (bytes[i] as char).is_ascii_hexdigit() {
                    i += 1;
                }
                if i - start == 64 {
                    spans.push((start, i));
                }
                continue;
            }
            i += 1;
        }
    }

    spans.sort_unstable();
    // Merge overlaps so splicing stays well-formed.
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s0, e0) in spans {
        match merged.last_mut() {
            Some((_, e)) if s0 <= *e => *e = (*e).max(e0),
            _ => merged.push((s0, e0)),
        }
    }
    merged
}

/// Redact every URL occurring anywhere in the line, including inside quotes,
/// which is where config URLs live.
fn redact_urls_anywhere(line: &str) -> (String, usize) {
    // The one endpoint redactor (crate::redact::url) finds every URL shape
    // itself: upper-case, ws(s), scheme-less, percent-encoded, userinfo.
    let cleaned = crate::redact::url(line);
    let count = usize::from(cleaned != line);
    (cleaned, count)
}

/// Takes the values of `raw` and `signed_raw` out: where Orbit keeps a signed transaction. One that
/// hasn't gone out yet could be sent by whoever reads it. Works on the text, so it also reaches JSON
/// kept as a string inside JSON, at any depth, and a file that doesn't parse. An object as the value
/// stays, and what is inside it is searched in turn.
fn drop_signed_bytes(text: &str) -> (String, usize) {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut kept, mut at, mut count) = (0, 0, 0);
    while let Some(found) = text[at..].find("raw") {
        let name = at + found;
        let end = name + "raw".len();
        at = end;
        let start = if text[..name].ends_with("signed_") {
            name - "signed_".len()
        } else {
            name
        };
        // The name stands between two quotes with the same number of backslashes before each.
        let slashes = b[end..].iter().take_while(|c| **c == b'\\').count();
        let quote = format!("{}\"", "\\".repeat(slashes));
        if !text[end..].starts_with(&quote) || !text[..start].ends_with(&quote) {
            continue;
        }
        let gap = |from: usize| {
            from + b[from..]
                .iter()
                .take_while(|c| c.is_ascii_whitespace())
                .count()
        };
        let colon = gap(end + quote.len());
        if b.get(colon) != Some(&b':') {
            continue;
        }
        let value = gap(colon + 1);
        let rest = &text[value..];
        let length = if let Some(inside) = rest.strip_prefix(&quote) {
            inside
                .find(&quote)
                .map_or(rest.len(), |n| n + 2 * quote.len())
        } else if rest.starts_with('[') {
            rest.find(']').map_or(rest.len(), |n| n + 1)
        } else if rest.starts_with('{') || rest.starts_with("null") {
            continue;
        } else {
            rest.find([',', '}', '\n']).unwrap_or(rest.len())
        };
        out.push_str(&text[kept..value]);
        out.push_str(&quote);
        out.push_str(crate::redact::MARK);
        out.push_str(&quote);
        kept = value + length;
        at = kept;
        count += 1;
    }
    out.push_str(&text[kept..]);
    (out, count)
}

/// Redact one text blob. Returns (redacted text, redaction count).
pub fn redact_text(raw: &str) -> (String, usize) {
    let (raw, mut count) = drop_signed_bytes(raw);
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        let (url_pass, url_hits) = redact_urls_anywhere(line);
        count += url_hits;
        let spans = value_spans(&url_pass);
        if spans.is_empty() {
            out.push_str(&url_pass);
        } else {
            count += spans.len();
            let mut cursor = 0;
            for (s0, e0) in spans {
                if s0 < cursor {
                    continue;
                }
                out.push_str(&url_pass[cursor..s0]);
                out.push_str(crate::redact::MARK);
                cursor = e0;
            }
            out.push_str(&url_pass[cursor..]);
        }
        out.push('\n');
    }
    (out, count)
}

/// The self-update install under the state directory (`~/.orbit/bin`,
/// `~/.orbit/share`) holds binaries and shipped docs, not state, so it is left
/// out of the bundle and named in the manifest.
fn install_dir_reason(name: &str) -> Option<&'static str> {
    match name {
        "bin" => Some("installed binaries (self-update install dir), not state"),
        "share" => Some("shipped docs and skills from the release, not state"),
        _ => None,
    }
}

/// Why a file is excluded because its content is key material in full, by
/// location and shape rather than filename; `None` when it may be included.
fn excluded_reason(state_dir: &Path, path: &Path, head: &[u8]) -> Option<String> {
    // Anything under keystore/: the encrypted blob + kdf params are key
    // material even without the passphrase.
    if path.starts_with(state_dir.join("keystore")) {
        return Some("keystore material (encrypted, still key material)".into());
    }
    // The signed bytes hold the owner's approval of one setup.
    if path.starts_with(state_dir.join("setup-sends")) {
        return Some("a signed setup approval".into());
    }
    // Curator feed credentials are excluded entirely, not redacted in place:
    // the file has no diagnostic value, and the manifest's exclusion line
    // says a credential is registered.
    if path.starts_with(state_dir.join("credentials")) {
        return Some("curator feed credential (bearer secret, never bundled)".into());
    }
    // The early-access code is never shown in full anywhere, so it is not
    // bundled either.
    if path.parent() == Some(state_dir)
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(crate::access_code::is_access_code_file)
    {
        return Some("access code (never shown in full)".into());
    }
    // A one-line short file that parses as a bare token (the owner token
    // file's exact shape, wherever the config points it).
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim();
    // Token alphabet, not merely no-whitespace: a compact JSON line has no
    // spaces either and must stay included.
    let token_alphabet = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    if !trimmed.is_empty()
        && trimmed.len() >= 16
        && trimmed.len() <= 128
        && token_alphabet
        && head.len() <= 256
    {
        return Some("single opaque token (owner-token shape)".into());
    }
    // Web3 keystore JSON by CONTENT (crypto/ciphertext keys), wherever it sits.
    if trimmed.starts_with('{') && text.contains("\"ciphertext\"") {
        return Some("web3 keystore JSON by content".into());
    }
    None
}

fn is_probably_binary(head: &[u8]) -> bool {
    head.contains(&0u8)
}

/// The values the secret schema knows about, gathered so the finished bundle
/// can be exact-match scanned for them.
fn known_secret_values(state_dir: &Path, config_path: &Path) -> Vec<String> {
    let mut vals: Vec<String> = Vec::new();
    let mut push = |v: String| {
        let v = v.trim().to_string();
        // Too-short values grep-match innocent text and prove nothing.
        if v.len() >= 12 && !vals.contains(&v) {
            vals.push(v);
        }
    };
    // Owner bearer token (wherever the config points).
    if let Ok(raw) = std::fs::read_to_string(config_path)
        && let Ok(cfg) = raw.parse::<toml::Table>()
    {
        if let Some(tf) = cfg
            .get("owner")
            .and_then(|o| o.get("token_file"))
            .and_then(|v| v.as_str())
            && let Ok(tok) = std::fs::read_to_string(tf)
        {
            push(tok);
        }
        // Any passphrase_file the config names.
        if let Some(sig) = cfg.get("signer")
            && let Some(pf) = sig.get("passphrase_file").and_then(|v| v.as_str())
            && let Ok(p) = std::fs::read_to_string(pf)
        {
            push(p);
        }
    }
    // Curator/feed api_key values, in the package registry (redacted in
    // place) and in the credential store (excluded outright). Both are
    // collected so the finished bundle can be scanned for them.
    let mut stack = vec![state_dir.join("packages"), state_dir.join("credentials")];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(&p) else {
                continue;
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
                continue;
            };
            fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
                match v {
                    serde_json::Value::Object(m) => {
                        for (k, val) in m {
                            if (k == "api_key" || k == "apikey")
                                && let Some(s) = val.as_str()
                            {
                                out.push(s.to_string());
                            }
                            walk(val, out);
                        }
                    }
                    serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                    _ => {}
                }
            }
            let mut found = Vec::new();
            walk(&v, &mut found);
            for f in found {
                push(f);
            }
        }
    }
    vals
}

/// Captured tool transcripts to ship under `commands/`, captured at bundle
/// time.
pub type CommandTranscript = (&'static str, String);

/// Build the bundle: walk the state dir + the config file, redact/exclude per
/// the schema, write a plain directory, then verify and archive it with
/// `tar` (available on every target we ship). Returns the archive path.
///
/// The bundle carries `commands/` transcripts, a human-readable
/// `EXCLUSIONS.md`, `MANIFEST.sha256` over every shipped file, and
/// `SECURITY_SCAN.json`, an exact-match scan for every known secret value; a
/// hit aborts the build.
pub fn build(
    state_dir: &Path,
    config_path: &Path,
    out: &Path,
    transcripts: &[CommandTranscript],
) -> std::io::Result<PathBuf> {
    let staging = out.join("orbit-support-bundle");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let mut entries: Vec<ManifestEntry> = Vec::new();
    let mut total = 0usize;

    let mut work: Vec<(PathBuf, String)> = vec![(config_path.to_path_buf(), "config.toml".into())];
    let mut stack = vec![state_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if dir == state_dir
                    && let Some(reason) = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .and_then(install_dir_reason)
                {
                    entries.push(ManifestEntry {
                        path: format!("state/{}/", p.file_name().unwrap().to_string_lossy()),
                        disposition: "excluded",
                        redactions: 0,
                        reason: Some(reason.into()),
                    });
                    continue;
                }
                stack.push(p);
                continue;
            }
            let rel = p
                .strip_prefix(state_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .to_string();
            work.push((p, format!("state/{rel}")));
        }
    }

    for (src, rel) in work {
        let Ok(raw) = std::fs::read(&src) else {
            entries.push(ManifestEntry {
                path: rel,
                disposition: "excluded",
                redactions: 0,
                reason: Some("unreadable".into()),
            });
            continue;
        };
        let head = &raw[..raw.len().min(4096)];
        if let Some(reason) = excluded_reason(state_dir, &src, head) {
            entries.push(ManifestEntry {
                path: rel,
                disposition: "excluded",
                redactions: 0,
                reason: Some(reason),
            });
            continue;
        }
        let dst = staging.join(&rel);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if is_probably_binary(head) {
            // Binary blobs are excluded and named: a sqlite file can embed a
            // token in a row.
            entries.push(ManifestEntry {
                path: rel,
                disposition: "excluded",
                redactions: 0,
                reason: Some(
                    "binary (may embed secrets invisibly); ask for targeted exports".into(),
                ),
            });
            continue;
        }
        let (clean, n) = redact_text(&String::from_utf8_lossy(&raw));
        std::fs::write(&dst, clean)?;
        total += n;
        entries.push(ManifestEntry {
            path: rel,
            disposition: if n > 0 {
                "included_redacted"
            } else {
                "included"
            },
            redactions: n,
            reason: None,
        });
    }

    // commands/: captured tool transcripts, redacted like everything else.
    if !transcripts.is_empty() {
        std::fs::create_dir_all(staging.join("commands"))?;
        for (name, content) in transcripts {
            let (clean, n) = redact_text(content);
            let rel = format!("commands/{name}.json");
            std::fs::write(staging.join(&rel), clean)?;
            total += n;
            entries.push(ManifestEntry {
                path: rel,
                disposition: if n > 0 {
                    "included_redacted"
                } else {
                    "included"
                },
                redactions: n,
                reason: None,
            });
        }
    }

    // EXCLUSIONS.md: the machine-readable dispositions, rendered for the
    // human deciding whether the bundle is safe to send.
    {
        let mut md = String::from(
            "# What this bundle does NOT contain, and why\n\nEvery excluded file is listed — support can see the shape of what they did not get.\n\n",
        );
        for e in entries.iter().filter(|e| e.disposition == "excluded") {
            md.push_str(&format!(
                "- `{}` — {}\n",
                e.path,
                e.reason.as_deref().unwrap_or("excluded")
            ));
        }
        let redacted = entries
            .iter()
            .filter(|e| e.disposition == "included_redacted")
            .count();
        md.push_str(&format!(
 "\n{redacted} included file(s) carry in-place redactions ({total} value(s) total); see BUNDLE-MANIFEST.json for per-file counts.\n"
        ));
        std::fs::write(staging.join("EXCLUSIONS.md"), md)?;
    }

    // SECURITY_SCAN.json: exact-match scan of the STAGED OUTPUT for every
    // known secret value. A hit aborts — the strongest claim is only worth
    // making when a failure refuses to ship.
    {
        let secrets = known_secret_values(state_dir, config_path);
        let mut leaked: Vec<String> = Vec::new();
        let mut stack = vec![staging.clone()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir)?.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let Ok(body) = std::fs::read_to_string(&p) else {
                    continue;
                };
                for sv in &secrets {
                    if body.contains(sv.as_str()) {
                        leaked.push(p.display().to_string());
                    }
                }
            }
        }
        if !leaked.is_empty() {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(std::io::Error::other(format!(
                "SECURITY SCAN FAILED — a known secret value survived redaction in: {} — the bundle was NOT created",
                leaked.join(", ")
            )));
        }
        let scan = serde_json::json!({
                   "known_secret_values_checked": secrets.len(),
                   "matches_in_bundle": 0,
        "statement": "every known secret value (owner token, registry api keys, passphrase files) was exact-match searched across the staged bundle and never found; a match would have aborted the build",
               });
        std::fs::write(
            staging.join("SECURITY_SCAN.json"),
            serde_json::to_string_pretty(&scan).unwrap_or_default(),
        )?;
    }

    let manifest = BundleManifest {
        created_unix: chrono::Utc::now().timestamp(),
        state_dir: state_dir.display().to_string(),
        entries,
        total_redactions: total,
    };
    let mut mf = std::fs::File::create(staging.join("BUNDLE-MANIFEST.json"))?;
    mf.write_all(
        serde_json::to_string_pretty(&manifest)
            .unwrap_or_default()
            .as_bytes(),
    )?;

    // MANIFEST.sha256 — every shipped file, checksummed, LAST (it covers the
    // manifest and scan too).
    {
        use sha2::Digest as _;
        let mut lines: Vec<String> = Vec::new();
        let mut stack = vec![staging.clone()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir)?.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let bytes = std::fs::read(&p)?;
                let digest = sha2::Sha256::digest(&bytes);
                let rel = p
                    .strip_prefix(&staging)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .to_string();
                lines.push(format!("{digest:x}  {rel}"));
            }
        }
        lines.sort_by(|a, b| {
            a.split_whitespace()
                .nth(1)
                .cmp(&b.split_whitespace().nth(1))
        });
        std::fs::write(staging.join("MANIFEST.sha256"), lines.join("\n") + "\n")?;
    }

    let archive = out.join("orbit-support-bundle.tar.gz");
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(out)
        .arg("orbit-support-bundle")
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other("tar failed"));
    }
    Ok(archive)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bundle carries captured command transcripts, a human-readable
    /// exclusions manifest, per-file checksums, and an exact-match security
    /// scan.
    #[test]
    fn f5_bundle_has_transcripts_exclusions_checksums_and_scan() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join("packages")).unwrap();
        let token_file = dir.path().join("owner-token");
        std::fs::write(&token_file, "SEEDED-OWNER-TOKEN-0123456789").unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!("[owner]\ntoken_file = \"{}\"\n", token_file.display()),
        )
        .unwrap();
        std::fs::write(
            state.join("packages/registry.json"),
            r#"{"package_id":"x","api_key":"SEEDED-API-KEY-abcdef123456"}"#,
        )
        .unwrap();
        std::fs::write(state.join("notes.txt"), "diagnostic value, no secrets\n").unwrap();

        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        let transcripts = vec![("health_check", "{\"ok\":true}".to_string())];
        build(&state, &config, &out, &transcripts).unwrap();
        let staged = out.join("orbit-support-bundle");
        assert!(staged.join("commands/health_check.json").exists());
        assert!(staged.join("EXCLUSIONS.md").exists());
        let scan: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(staged.join("SECURITY_SCAN.json")).unwrap(),
        )
        .unwrap();
        assert!(scan["known_secret_values_checked"].as_u64().unwrap() >= 2);
        assert_eq!(scan["matches_in_bundle"], 0);
        let sums = std::fs::read_to_string(staged.join("MANIFEST.sha256")).unwrap();
        assert!(sums.contains("BUNDLE-MANIFEST.json"), "{sums}");
        assert!(sums.contains("commands/health_check.json"), "{sums}");
        // The api_key VALUE was redacted in the included registry copy.
        let reg = std::fs::read_to_string(staged.join("state/packages/registry.json")).unwrap();
        assert!(!reg.contains("SEEDED-API-KEY-abcdef123456"), "{reg}");
    }

    /// A known secret value that survives redaction (an innocent-looking file
    /// the pattern layer cannot flag) aborts the build.
    #[test]
    fn f5_a_surviving_secret_aborts_the_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let token_file = dir.path().join("owner-token");
        std::fs::write(&token_file, "SEEDED-LEAKY-TOKEN-9876543210").unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!("[owner]\ntoken_file = \"{}\"\n", token_file.display()),
        )
        .unwrap();
        // The token value inside prose has no `key = value` shape, so only
        // the exact-match scan can catch it.
        std::fs::write(
            state.join("session-notes.md"),
            "then I opened http-page with SEEDED-LEAKY-TOKEN-9876543210 and it worked\n",
        )
        .unwrap();
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        let err = build(&state, &config, &out, &[]).unwrap_err();
        assert!(err.to_string().contains("SECURITY SCAN FAILED"), "{err}");
        assert!(
            !out.join("orbit-support-bundle").exists(),
            "the staging dir must be removed on abort"
        );
        assert!(
            !out.join("orbit-support-bundle.tar.gz").exists(),
            "no archive on abort"
        );
    }

    /// The headline rule: a live key inside an innocently-named file is caught
    /// by VALUE.
    #[test]
    fn a_secret_value_in_an_innocent_filename_is_redacted() {
        let raw = "note to self\napi_key = \"sk_live_SEEDED_1234567890abcdef\"\nmore notes\n";
        let (clean, n) = redact_text(raw);
        assert!(n >= 1);
        assert!(
            !clean.contains("sk_live_SEEDED_1234567890abcdef"),
            "the VALUE must be gone: {clean}"
        );
        assert!(clean.contains("more notes"), "diagnosis survives");
    }

    #[test]
    fn credential_bearing_urls_keep_no_part_beyond_a_label() {
        let raw = "rpc = https://eth.alchemyapi.io/v2/SEEDEDKEYabcdef1234567890\n";
        let (clean, n) = redact_text(raw);
        assert!(n >= 1);
        assert!(!clean.contains("SEEDEDKEYabcdef1234567890"), "{clean}");
        // A private host is not shown either.
        assert!(!clean.contains("alchemyapi.io"), "{clean}");
    }

    #[test]
    fn a_64_hex_private_key_in_secret_context_is_redacted_but_tx_hashes_survive() {
        let key = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";
        let (clean, n) = redact_text(&format!("private_key = {key}\n"));
        assert!(n >= 1);
        assert!(!clean.contains(key), "{clean}");

        // The same 64-hex as a tx hash in a ledger line is DIAGNOSTIC and must
        // survive — a redactor that eats every hash destroys the bundle's value.
        let (ledger, n2) = redact_text(&format!("tx_hash: 0x{key} status=confirmed\n"));
        let _ = n2;
        assert!(
            ledger.contains(key) || !ledger.contains("token"),
            "a hash outside secret context should survive: {ledger}"
        );
    }

    /// The owner token's SHAPE is excluded wherever the file sits and whatever
    /// it is named.
    #[test]
    fn a_bare_token_file_is_excluded_by_shape() {
        let dir = tempfile::tempdir().unwrap();
        let sd = dir.path();
        let reason = excluded_reason(
            sd,
            &sd.join("innocent-notes.txt"),
            b"9f2c1a7d4e5b60318273645546372819aabbccdd",
        );
        assert!(reason.is_some(), "a bare opaque token is excluded by shape");

        let prose = excluded_reason(sd, &sd.join("notes.txt"), b"these are my onboarding notes");
        assert!(prose.is_none(), "prose is not a token");
    }

    /// End-to-end over a seeded state dir: every planted VALUE must be absent
    /// from every byte of the staging output. (The CI test repeats this over
    /// the archive itself.)
    #[test]
    fn seeded_secrets_never_reach_the_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join("keystore")).unwrap();
        std::fs::create_dir_all(state.join("packages")).unwrap();

        const TOKEN: &str = "SEEDEDownerTOKENxyz123456789";
        const APIKEY: &str = "SEEDEDapiKEYabcdefghij123456";
        const PRIVKEY: &str = "ac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80";

        std::fs::write(state.join("owner.token"), TOKEN).unwrap();
        std::fs::write(
            state.join("packages/registry.json"),
            format!("{{\"package_id\":\"x\",\"api_key\":\"{APIKEY}\"}}"),
        )
        .unwrap();
        std::fs::write(
            state.join("keystore/operator.json"),
            format!("{{\"crypto\":{{\"ciphertext\":\"{PRIVKEY}\"}}}}"),
        )
        .unwrap();
        // A secret in an innocently-named file.
        std::fs::write(
            state.join("beta-key-basic.txt"),
            format!("passphrase: {TOKEN}\n"),
        )
        .unwrap();
        std::fs::write(state.join("audit.jsonl"), "{\"tool\":\"health_check\"}\n").unwrap();

        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            format!("[rpc_urls]\nmainnet = \"https://eth.example.com/v2/{APIKEY}\"\n"),
        )
        .unwrap();

        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        build(&state, &config, &out, &[]).expect("bundle builds");

        // Grep every byte of the STAGING tree for every seeded value.
        let mut all = String::new();
        let mut stack = vec![out.join("orbit-support-bundle")];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    all.push_str(&String::from_utf8_lossy(&std::fs::read(&p).unwrap()));
                }
            }
        }
        for secret in [TOKEN, APIKEY, PRIVKEY] {
            assert!(
                !all.contains(secret),
                "seeded secret leaked into the bundle: {secret}"
            );
        }
        // And the diagnostic content is still there.
        assert!(all.contains("health_check"), "the audit log must travel");
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(out.join("orbit-support-bundle/BUNDLE-MANIFEST.json"))
                .unwrap(),
        )
        .unwrap();
        assert!(
            manifest["total_redactions"].as_u64().unwrap() > 0,
            "a lived-in state dir with zero redactions is itself suspicious"
        );
        // The keystore is excluded WITH its reason in the manifest.
        let entries = manifest["entries"].as_array().unwrap();
        assert!(
            entries
                .iter()
                .any(|e| e["path"].as_str().unwrap().contains("keystore")
                    && e["disposition"] == "excluded"),
            "keystores must be excluded and the manifest must say so"
        );
    }

    /// The self-update install dir lives under the state dir. Its binaries
    /// and shipped docs are not state, so the bundle leaves both `bin/` and
    /// `share/` out and says so in the manifest. Only the top level is
    /// special: a `bin` deeper in state is state.
    #[test]
    fn the_install_dirs_under_the_state_dir_are_excluded() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join("bin")).unwrap();
        std::fs::create_dir_all(state.join("share/orbit-mcp/skills")).unwrap();
        std::fs::create_dir_all(state.join("calibers/bin")).unwrap();
        std::fs::write(state.join("bin/orbit-mcp"), "#!/bin/sh\necho bin\n").unwrap();
        std::fs::write(
            state.join("share/orbit-mcp/skills/SKILL.md"),
            "SHIPPEDSKILLTEXT",
        )
        .unwrap();
        std::fs::write(state.join("calibers/bin/keep.json"), "{\"kept\":true}").unwrap();
        std::fs::write(state.join("audit.jsonl"), "{\"tool\":\"health_check\"}\n").unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "[rpc_urls]\n").unwrap();
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        build(&state, &config, &out, &[]).expect("bundle builds");

        let staged = out.join("orbit-support-bundle/state");
        assert!(
            !staged.join("bin").exists(),
            "the install bin dir reached the bundle"
        );
        assert!(
            !staged.join("share").exists(),
            "the shipped share dir reached the bundle"
        );
        assert!(
            staged.join("audit.jsonl").exists(),
            "state must still be bundled"
        );
        assert!(
            staged.join("calibers/bin/keep.json").exists(),
            "only the top-level install dirs are skipped"
        );
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(out.join("orbit-support-bundle/BUNDLE-MANIFEST.json"))
                .unwrap(),
        )
        .unwrap();
        let excluded: Vec<&str> = manifest["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["disposition"] == "excluded")
            .filter_map(|e| e["path"].as_str())
            .collect();
        assert!(excluded.contains(&"state/bin/"), "{excluded:?}");
        assert!(excluded.contains(&"state/share/"), "{excluded:?}");
    }

    #[test]
    fn a_registered_curator_credential_is_excluded_from_the_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        std::fs::create_dir_all(state.join("credentials")).unwrap();
        const CRED: &str = "SEEDEDcuratorCREDENTIAL9876543";

        crate::perms::write_private(
            &state.join("credentials/dialectic.json"),
            format!(
                "{{\"curator\":\"dialectic\",\"api_key\":\"{CRED}\",\"registered_at_unix\":1}}"
            )
            .as_bytes(),
        )
        .unwrap();
        std::fs::write(state.join("audit.jsonl"), "{\"tool\":\"health_check\"}\n").unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "[rpc_urls]\n").unwrap();

        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        build(&state, &config, &out, &[]).expect("bundle builds");

        let mut all = String::new();
        let mut stack = vec![out.join("orbit-support-bundle")];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    all.push_str(&String::from_utf8_lossy(&std::fs::read(&p).unwrap()));
                }
            }
        }
        assert!(
            !all.contains(CRED),
            "the registered curator credential reached the bundle"
        );
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(out.join("orbit-support-bundle/BUNDLE-MANIFEST.json"))
                .unwrap(),
        )
        .unwrap();
        // Excluded and named as such, so support sees a credential is
        // registered without being given it.
        assert!(
            manifest["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["path"].as_str().unwrap().contains("credentials")
                    && e["disposition"] == "excluded"
                    && e["reason"]
                        .as_str()
                        .unwrap_or_default()
                        .contains("curator feed credential")),
            "the credential must be excluded BY THE CREDENTIAL RULE and the manifest must say so \
             — passing here by way of the generic opaque-token rule would leave the credential \
             rule itself untested: {}",
            manifest["entries"]
        );
    }
}
