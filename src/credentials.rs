//! Curator feed credentials, stored beside the curator rather than inside a package record.
//!
//! A feed key authenticates a subscriber to a curator, so it is keyed on the curator (and the
//! Safe); a package-record write cannot reach it.
//!
//! The value enters only through a TTY prompt with echo off, or through stdin when stdin is not
//! a TTY. There is no argv or environment-variable path: argv is visible in `ps` and shell
//! history, and an environment variable is inherited by every child process.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// The curator half of a package id (`dialectic/borrow` -> `dialectic`).
///
/// `None` for an id with no curator prefix.
pub fn curator_of(package_id: &str) -> Option<&str> {
    let (curator, rest) = package_id.split_once('/')?;
    (!curator.is_empty() && !rest.is_empty()).then_some(curator)
}

/// A stored subscriber credential for one curator and, when known, one Safe.
///
/// `validated_against` records the endpoint that accepted the key; see [`CredentialStore::store`].
/// [`CredentialStore::store`], which refuses to write one that was not.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredCredential {
    pub curator: String,
    pub api_key: String,
    pub registered_at_unix: i64,
    /// The endpoint the key was validated against at registration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validated_against: Option<String>,
    /// The Safe this credential belongs to.
    ///
    /// `None` means the Safe is unknown, not that it applies everywhere: such a credential
    /// resolves as [`KeyScope::LegacyUnscoped`]. Keys minted by self-registration always carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe: Option<alloy::primitives::Address>,
}

/// How well a resolved credential matches the Safe it was asked about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyScope {
    /// Registered for exactly this `(curator, safe)`.
    Exact,
    /// A credential with no recorded Safe; it resolves for any Safe.
    LegacyUnscoped,
}

/// What the store says about one Safe's credential, corruption included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialRead {
    Exact,
    LegacyUnscoped,
    Missing,
    Unreadable(String),
}

/// A credential plus how well it matches the Safe that was asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedKey {
    pub api_key: String,
    pub scope: KeyScope,
    /// The endpoint that accepted the key, when recorded.
    pub validated_against: Option<String>,
}

impl ResolvedKey {
    /// The key, when the caller has already accounted for the scope.
    pub fn key(&self) -> &str {
        &self.api_key
    }

    /// This key with the origin it may be sent to ([`crate::key_scope`]): where it was
    /// accepted, or else the feed endpoint the package's signed manifest declares (`declared`).
    /// `None` when neither exists: such a key is never sent.
    pub fn scoped(&self, declared: Option<&str>) -> Option<crate::key_scope::ScopedKey> {
        self.validated_against
            .as_deref()
            .filter(|v| crate::key_scope::request_origin(v).is_some())
            .or(declared)
            .map(|origin| crate::key_scope::ScopedKey::new(self.api_key.clone(), origin))
    }
}

impl StoredCredential {
    /// The only form of the secret that is safe to print.
    pub fn last4(&self) -> String {
        last4(&self.api_key)
    }
}

/// `…abcd` for a key long enough to have a meaningful tail; otherwise its length.
pub fn last4(key: &str) -> String {
    let n = key.chars().count();
    if n >= 8 {
        let tail: String = key.chars().skip(n - 4).collect();
        format!("…{tail}")
    } else {
        format!("<{n} characters>")
    }
}

/// Record that a credential was stored: curator, key last4, the validating endpoint; never the value.
///
/// Write-build only: the audit log does not exist in the read-only distribution.
#[cfg(feature = "write")]
pub fn audit_stored(
    audit: &crate::safety::audit_log::AuditLog,
    surface: &str,
    curator: &str,
    cred: &StoredCredential,
) {
    audit.record(
        "register-api-key",
        "-",
        surface,
        crate::safety::audit_log::AuditOutcome::CredentialRegistered,
        &serde_json::json!({
            "curator": curator,
            "key_last4": cred.last4(),
            "validated_against": cred.validated_against,
            "registered_at_unix": cred.registered_at_unix,
        })
        .to_string(),
        None,
        None,
        None,
        None,
    );
}

/// Record that a credential was removed (`--forget`); `existed` says whether there was one.
#[cfg(feature = "write")]
pub fn audit_forgotten(
    audit: &crate::safety::audit_log::AuditLog,
    surface: &str,
    curator: &str,
    existed: bool,
) {
    audit.record(
        "register-api-key",
        "-",
        surface,
        crate::safety::audit_log::AuditOutcome::CredentialForgotten,
        &serde_json::json!({ "curator": curator, "existed": existed }).to_string(),
        None,
        None,
        None,
        None,
    );
}

/// One JSON file per curator, 0600 in a 0700 directory.
#[derive(Debug, Clone)]
pub struct CredentialStore {
    dir: PathBuf,
}

impl CredentialStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Curator names come from package ids and config keys; keeps the filename tame.
    fn tame(name: &str) -> String {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// Where an unscoped credential lives: `<curator>.json`. Read-only; nothing writes it.
    fn legacy_path(&self, curator: &str) -> PathBuf {
        self.dir.join(format!("{}.json", Self::tame(curator)))
    }

    /// Where a safe-bound credential lives: `<curator>__<0xsafe>.json`, with the Safe lower-cased.
    fn scoped_path(&self, curator: &str, safe: alloy::primitives::Address) -> PathBuf {
        self.dir.join(format!(
            "{}__{}.json",
            Self::tame(curator),
            format!("{safe:?}").to_lowercase()
        ))
    }

    /// Read one credential file. A corrupt file is an error, never a silent `None`.
    fn read_path(&self, path: &Path) -> Result<Option<StoredCredential>> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).map(Some).map_err(|e| {
                Error::Config(format!(
                    "curator credential {} is corrupt: {e}",
                    path.display()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::Config(format!(
                "curator credential {} exists but could not be read, so whether one is \
                 registered is unknown: {e}",
                path.display()
            ))),
        }
    }

    /// The credential that applies to `(curator, safe)` and how well it matches: exact first,
    /// then the legacy unscoped file.
    pub fn get_for_safe(
        &self,
        curator: &str,
        safe: alloy::primitives::Address,
    ) -> Result<Option<(StoredCredential, KeyScope)>> {
        if let Some(c) = self.read_path(&self.scoped_path(curator, safe))? {
            return Ok(Some((c, KeyScope::Exact)));
        }
        Ok(self
            .read_path(&self.legacy_path(curator))?
            .map(|c| (c, KeyScope::LegacyUnscoped)))
    }

    /// The unscoped credential for a curator, if the old file is still there.
    pub fn get_legacy(&self, curator: &str) -> Result<Option<StoredCredential>> {
        self.read_path(&self.legacy_path(curator))
    }

    /// The credential fact for one Safe, with corruption distinct from absence: an unreadable
    /// file never reads as missing.
    pub fn read_for_safe(&self, curator: &str, safe: alloy::primitives::Address) -> CredentialRead {
        match self.get_for_safe(curator, safe) {
            Ok(Some((_, KeyScope::Exact))) => CredentialRead::Exact,
            Ok(Some((_, KeyScope::LegacyUnscoped))) => CredentialRead::LegacyUnscoped,
            Ok(None) => CredentialRead::Missing,
            Err(e) => CredentialRead::Unreadable(e.to_string()),
        }
    }

    /// The key for a curator as it applies to one Safe: exact `(curator, safe)` first, then the
    /// legacy unscoped file. `safe` is an address, not a config name. Read errors are swallowed;
    /// the loud version is [`Self::get_for_safe`].
    pub fn key_for_safe(
        &self,
        curator: &str,
        safe: alloy::primitives::Address,
    ) -> Option<ResolvedKey> {
        self.get_for_safe(curator, safe)
            .ok()
            .flatten()
            .map(|(c, scope)| ResolvedKey {
                api_key: c.api_key,
                scope,
                validated_against: c.validated_against,
            })
    }

    /// The key for a package on one Safe, resolved through the curator identity its manifest was
    /// verified against (what `[packages.trusted_curators]` pins), not the package-id prefix.
    pub fn key_for_manifest_on(
        &self,
        m: &crate::packages::PackageManifest,
        safe: alloy::primitives::Address,
    ) -> Option<ResolvedKey> {
        self.key_for_safe(&m.curator.id, safe)
    }

    /// Store a validated credential. `validated_against` is the endpoint that accepted the key.
    /// `safe` is `None` only for the manual `register-api-key` path, which writes the unscoped
    /// file; a minted key always carries its Safe and lands in its own file.
    pub fn store(
        &self,
        curator: &str,
        api_key: &str,
        validated_against: &str,
        now: i64,
        safe: Option<alloy::primitives::Address>,
    ) -> Result<StoredCredential> {
        if api_key.trim().is_empty() {
            return Err(Error::Config(
                "refusing to store an empty credential — nothing was written".into(),
            ));
        }
        let cred = StoredCredential {
            curator: curator.to_string(),
            api_key: api_key.to_string(),
            registered_at_unix: now,
            validated_against: Some(validated_against.to_string()),
            safe,
        };
        let body = serde_json::to_string_pretty(&cred).map_err(|e| Error::Config(e.to_string()))?;
        let path = match safe {
            Some(s) => self.scoped_path(curator, s),
            None => self.legacy_path(curator),
        };
        crate::perms::write_private(&path, body.as_bytes())?;
        Ok(cred)
    }

    /// The feed credential for one installed package. The credential store wins; a leftover
    /// `InstalledPackage.api_key` is used only when the store has nothing for this curator and
    /// Safe, and is reported as [`KeyScope::LegacyUnscoped`].
    pub fn resolve_for(
        &self,
        pkg: &crate::packages::registry::InstalledPackage,
        safe: alloy::primitives::Address,
    ) -> Option<ResolvedKey> {
        if let Some(k) = self.key_for_manifest_on(&pkg.manifest, safe) {
            return Some(k);
        }
        pkg.api_key
            .clone()
            .filter(|k| !k.is_empty())
            .map(|k| ResolvedKey {
                api_key: k,
                scope: KeyScope::LegacyUnscoped,
                validated_against: None,
            })
    }

    /// Forget a curator's credentials, the unscoped file and every safe-bound one. `false` when
    /// there was nothing to remove.
    pub fn forget(&self, curator: &str) -> Result<bool> {
        let mut removed = false;
        let legacy = self.legacy_path(curator);
        if legacy.exists() {
            std::fs::remove_file(&legacy)?;
            removed = true;
        }
        let prefix = format!("{}__", Self::tame(curator));
        if self.dir.exists() {
            for entry in std::fs::read_dir(&self.dir)? {
                let path = entry?.path();
                let is_scoped = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".json"));
                if is_scoped {
                    std::fs::remove_file(&path)?;
                    removed = true;
                }
            }
        }
        Ok(removed)
    }

    /// Every curator with a credential that applies to this Safe, sorted. A legacy unscoped
    /// credential counts; its scope travels with it. [`Self::curators`] has no Safe dimension.
    pub fn curators_for_safe(
        &self,
        safe: alloy::primitives::Address,
    ) -> Result<Vec<(String, KeyScope)>> {
        let mut out = Vec::new();
        for curator in self.curators()? {
            if let Some((_, scope)) = self.get_for_safe(&curator, safe)? {
                out.push((curator, scope));
            }
        }
        // By curator name; `KeyScope` is deliberately not `Ord`.
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// Any stored credential, for authenticated catalog fetch. The first readable file wins.
    pub fn any_credential(&self) -> Option<StoredCredential> {
        if !self.dir.exists() {
            return None;
        }
        let entries = std::fs::read_dir(&self.dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(Some(c)) = self.read_at(&path)
                && !c.api_key.is_empty()
            {
                return Some(c);
            }
        }
        None
    }

    /// One curator's stored credential, for reading that curator's catalog: only files named
    /// for `curator` whose content names it too, in file-name order.
    pub fn curator_credential(&self, curator: &str) -> Option<StoredCredential> {
        let tame = Self::tame(curator);
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n == format!("{tame}.json")
                        || (n.starts_with(&format!("{tame}__")) && n.ends_with(".json"))
                })
            })
            .collect();
        paths.sort();
        paths.into_iter().find_map(|p| {
            self.read_at(&p)
                .ok()
                .flatten()
                .filter(|c| c.curator == curator && !c.api_key.is_empty())
        })
    }

    /// Bearer half of [`Self::any_credential`].
    pub fn any_api_key(&self) -> Option<String> {
        self.any_credential().map(|c| c.api_key)
    }

    /// Every curator with a registered credential anywhere, sorted; no Safe dimension (see
    /// [`Self::curators_for_safe`]). A missing directory is empty; other read errors propagate.
    pub fn curators(&self) -> Result<Vec<String>> {
        if !self.dir.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            // The file names the curator; the filename is sanitized and cannot be reversed.
            if let Ok(Some(c)) = self.read_at(&path) {
                out.push(c.curator);
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    fn read_at(&self, path: &Path) -> Result<Option<StoredCredential>> {
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw).ok())
    }
}

// ---------------------------------------------------------------------------
// `orbit-mcp register-api-key --curator <name> --safe <address>`: the testable core.
// Argument parsing, endpoint selection and validation are pure functions; `main.rs` keeps
// only the interactive I/O.
// ---------------------------------------------------------------------------

/// Flag names that would carry the secret itself; refused by name before anything else.
const SECRET_BEARING_FLAGS: &[&str] = &[
    "apikey",
    "api",
    "key",
    "token",
    "secret",
    "credential",
    "credentials",
    "bearer",
    "password",
    "passphrase",
    "value",
];

/// `--Api_Key=x` and `--api-key x` are the same flag; normalized before matching.
fn normalize_flag(name: &str) -> String {
    name.trim_start_matches('-')
        .split('=')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .replace(['-', '.'], "_")
}

/// What `register-api-key` was asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegisterRequest {
    /// Register (or replace) the credential for this curator, bound to `--safe`.
    Register {
        curator: String,
        safe: Option<alloy::primitives::Address>,
    },
    /// `--forget`: remove a stored credential.
    Forget { curator: String },
    /// `--help`, or nothing usable.
    Help,
}

/// The refusal that comes before everything else, including `--help` and config reads.
/// Returns the message, or `None` when the line is clean.
pub fn refuse_secret_bearing_flag(argv: &[String]) -> Option<String> {
    for arg in argv {
        if !arg.starts_with("--") {
            continue;
        }
        let name = normalize_flag(arg);
        let hit = SECRET_BEARING_FLAGS.contains(&name.as_str())
            || name.starts_with("api_key")
            || name.ends_with("_key")
            || name.ends_with("_token")
            || name.ends_with("_secret");
        if hit {
            return Some(format!(
                "refusing `--{name}`: this command never takes the key as an argument.\n\n\
                 An argument is visible to every user on this machine via `ps`, it is written to \
                 your shell history, and any harness that logs the commands it runs captures it \
                 verbatim. That exposure is exactly what this command exists to remove, so there \
                 is no flag for it and no environment variable for it either.\n\n\
                 Interactive:  orbit-mcp register-api-key --curator <name> --safe <your Safe address>    (prompts, echo off)\n\
                 Automation:   orbit-mcp register-api-key --curator <name> --safe <your Safe address> < keyfile\n\n\
                 If the key is already on this command line, treat it as exposed and rotate it."
            ));
        }
    }
    None
}

/// Parse `register-api-key`'s own arguments. `known_curators` only defaults `--curator` when
/// exactly one curator is configured.
pub fn parse_register_args(
    argv: &[String],
    known_curators: &[String],
) -> std::result::Result<RegisterRequest, String> {
    if let Some(refusal) = refuse_secret_bearing_flag(argv) {
        return Err(refusal);
    }

    let mut curator: Option<String> = None;
    let mut safe: Option<alloy::primitives::Address> = None;
    let mut forget = false;
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        let name = normalize_flag(arg);
        // A value attached with `=` travels with the flag.
        let inline = arg.split_once('=').map(|(_, v)| v.to_string());
        match name.as_str() {
            "help" | "h" => return Ok(RegisterRequest::Help),
            "curator" => {
                let v = match inline {
                    Some(v) => {
                        i += 1;
                        v
                    }
                    None => {
                        let Some(v) = argv.get(i + 1).filter(|v| !v.starts_with("--")) else {
                            return Err(
                                "`--curator` needs a curator name, e.g. `--curator dialectic`"
                                    .into(),
                            );
                        };
                        i += 2;
                        v.clone()
                    }
                };
                curator = Some(v);
            }
            "forget" => {
                forget = true;
                i += 1;
            }
            "safe" => {
                let v = match inline {
                    Some(v) => {
                        i += 1;
                        v
                    }
                    None => {
                        let Some(v) = argv.get(i + 1).filter(|v| !v.starts_with("--")) else {
                            return Err(
                                "`--safe` needs the Safe address the key is for, e.g. `--safe 0x…`"
                                    .into(),
                            );
                        };
                        i += 2;
                        v.clone()
                    }
                };
                let parsed: alloy::primitives::Address = v.parse().map_err(|_| {
                    format!("`--safe {v}` is not a Safe address (40 hex characters after 0x)")
                })?;
                if parsed.is_zero() {
                    return Err("`--safe` must name a real Safe, not the zero address".into());
                }
                safe = Some(parsed);
            }
            _ if arg.starts_with("--") => {
                return Err(format!(
                    "unknown option `{arg}` — `register-api-key` takes `--curator <name>`, \
                     `--safe <address>`, `--forget`, and nothing else"
                ));
            }
            _ => {
                return Err(format!(
                    "unexpected argument `{arg}` — the key is never passed on the command line; \
                     run `orbit-mcp register-api-key --curator <name> --safe <your Safe address>` and \
                     type it at the prompt"
                ));
            }
        }
    }

    let curator = match curator {
        Some(c) => c,
        // Exactly one configured curator is the answer, not a guess.
        None if known_curators.len() == 1 => known_curators[0].clone(),
        None if known_curators.is_empty() => {
            return Err(
                "`--curator <name>` is required — no curator is configured for Orbit yet, so \
                 there is nothing to default to. The Dialectic catalog's curator is `dialectic`."
                    .into(),
            );
        }
        None => {
            return Err(format!(
                "`--curator <name>` is required — Orbit trusts more than one curator ({}), and \
                 a credential filed against the wrong one fails as a 401 several steps later",
                known_curators.join(", ")
            ));
        }
    };
    Ok(if forget {
        RegisterRequest::Forget { curator }
    } else {
        RegisterRequest::Register { curator, safe }
    })
}

/// A feed endpoint that can answer "is this key valid", with the package id it is served under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationTarget {
    pub package_id: String,
    pub endpoint: String,
}

/// The built-in curator's credential-validation origin. A custom pin never inherits it.
pub fn builtin_validation_target(
    curator: &str,
    trusted: &std::collections::BTreeMap<String, alloy::primitives::Address>,
) -> Option<ValidationTarget> {
    let (_, pin) = crate::packages::catalog::BUILTIN_CURATOR_PINS
        .iter()
        .find(|(id, _)| *id == curator)?;
    let pin: alloy::primitives::Address = pin.parse().ok()?;
    if trusted
        .get(curator)
        .is_some_and(|configured| *configured != pin)
    {
        return None;
    }
    (curator == "dialectic").then(|| ValidationTarget {
        package_id: String::new(),
        endpoint: crate::packages::catalog::DIALECTIC_FEED_ENDPOINT.into(),
    })
}

/// Pick the endpoint to validate a curator's key against: the first feed-serving package in
/// sorted order (the key authenticates the subscriber, not the package).
pub fn validation_target(
    manifests: &[crate::packages::PackageManifest],
    curator: &str,
) -> Option<ValidationTarget> {
    let mut targets: Vec<ValidationTarget> = manifests
        .iter()
        .filter(|m| m.curator.id == curator)
        .filter_map(|m| {
            let feed = m.chains.values().find_map(|c| c.feed.as_ref())?;
            Some(ValidationTarget {
                package_id: m.package_id.clone(),
                endpoint: feed.endpoint.trim_end_matches('/').to_string(),
            })
        })
        .collect();
    targets.sort_by(|a, b| a.package_id.cmp(&b.package_id));
    targets.into_iter().next()
}

/// The outcome of asking the curator whether a key is good.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Validation {
    /// The curator answered and accepted the key.
    Accepted,
    /// The curator answered and rejected the key itself (401, `unknown_key`).
    Rejected { http: u16, detail: String },
    /// The key authenticated, but the subscription does not entitle it (402, 403). The curator's
    /// words are passed through verbatim. Not a reason to withhold storing the key.
    NotEntitled { http: u16, detail: String },
    /// Nobody answered, or the answer is not a verdict; not a rejection of the key.
    Unreachable(String),
}

/// Classify one `/v1/billing_status` response (separate from the request so it is testable).
pub fn classify_validation(http: u16, body: &serde_json::Value) -> Validation {
    let detail = |fallback: &str| -> String {
        body.get("error")
            .or_else(|| body.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or(fallback)
            .to_string()
    };
    match http {
        200..=299 => Validation::Accepted,
        // 401 is the only authentication failure the curator emits (`unknown_key`); 400 is a
        // malformed request, not a verdict on the key.
        401 => Validation::Rejected {
            http,
            detail: detail("unauthorized"),
        },
        // Past 401 the key authenticated; 402/403 concern the subscription, not the credential.
        402 | 403 => Validation::NotEntitled {
            http,
            detail: detail(match http {
                402 => "payment required — the subscription is not active",
                _ => "forbidden",
            }),
        },
        // Anything else (404, 500, a proxy's 502) says nothing about the key.
        other => Validation::Unreachable(format!(
            "the curator answered HTTP {other}, which is not a verdict on the credential"
        )),
    }
}

/// The URL a validation probe hits. `/v1/billing_status` takes no package id: it authenticates
/// and answers (401 = bad key, 200 = good key), so key validity does not depend on any package
/// being served.
pub fn validation_url(endpoint: &str) -> String {
    format!(
        "{}/v1/billing_status",
        crate::packages::catalog::feed_origin(endpoint)
    )
}

/// The curator's sentence for a key whose billing status names no Safe (a complimentary key):
/// only the curator operator can bind it.
pub const COMP_KEY_UNBOUND_NOTICE: &str = "This key is not bound to a Safe. Ask the curator operator to bind it, or register a Safe-bound key (paid registration).";

/// What the curator's billing status says about which Safe a key is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Binding {
    Bound(alloy::primitives::Address),
    /// A 200 whose `safe` is null: the key authenticates but is bound to no Safe.
    Unbound,
    Rejected {
        http: u16,
        detail: String,
    },
    Unreachable(String),
}

/// Only a 200 with `safe: null` reads as unbound; the `safe` value is compared
/// as an address, since the curator stores it as the operator typed it.
pub fn classify_binding(http: u16, body: &serde_json::Value) -> Binding {
    match http {
        200..=299 => match body.get("safe") {
            Some(serde_json::Value::String(s)) => match s.parse::<alloy::primitives::Address>() {
                Ok(a) if !a.is_zero() => Binding::Bound(a),
                _ => Binding::Unreachable(format!("the curator named an unreadable Safe `{s}`")),
            },
            Some(serde_json::Value::Null) | None => Binding::Unbound,
            Some(other) => Binding::Unreachable(format!(
                "the curator's `safe` field is not a string: {other}"
            )),
        },
        401 | 403 => Binding::Rejected {
            http,
            detail: body
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unauthorized")
                .to_string(),
        },
        other => Binding::Unreachable(format!(
            "the curator answered HTTP {other} to billing_status, which is not a verdict on the binding"
        )),
    }
}

/// `GET /v1/billing_status` with the key: which Safe the curator binds it to.
pub async fn validate_binding(target: &ValidationTarget, api_key: &str) -> Binding {
    let url = crate::feed::billing::billing_status_url(&target.endpoint);
    // The shared gate refuses cleartext and says so rather than sending the key.
    let key = crate::key_scope::ScopedKey::new(api_key, &target.endpoint);
    if crate::key_scope::bearer_for(&url, &key).is_none() {
        return Binding::Unreachable(NOT_SENT_IN_CLEARTEXT.into());
    }
    let http = crate::feed::http_client_15s();
    match crate::feed::get_with_local_retry(|| {
        crate::key_scope::authorize(http.get(&url), &url, Some(&key))
    })
    .await
    {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let body = resp.json::<serde_json::Value>().await.unwrap_or_default();
            classify_binding(code, &body)
        }
        Err(e) => Binding::Unreachable(format!("could not reach {}: {e}", target.endpoint)),
    }
}

/// Why a key was not offered to a registration endpoint.
pub const NOT_SENT_IN_CLEARTEXT: &str = "the curator's address is not a secure (https) one, so \
     the key was not sent. Nothing was stored. Check the address with the curator.";

/// Ask the curator whether a key is valid; the request carries the credential only (see
/// [`validation_url`]).
pub async fn validate(target: &ValidationTarget, api_key: &str) -> Validation {
    let url = validation_url(&target.endpoint);
    let key = crate::key_scope::ScopedKey::new(api_key, &target.endpoint);
    if crate::key_scope::bearer_for(&url, &key).is_none() {
        return Validation::Unreachable(NOT_SENT_IN_CLEARTEXT.into());
    }
    let http = crate::feed::http_client_15s();
    match crate::feed::get_with_local_retry(|| {
        crate::key_scope::authorize(http.get(&url), &url, Some(&key))
    })
    .await
    {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let body = resp.json::<serde_json::Value>().await.unwrap_or_default();
            classify_validation(code, &body)
        }
        Err(e) => Validation::Unreachable(format!("could not reach {}: {e}", target.endpoint)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `--safe` binds the file; the classifier compares the curator's `safe` as an address and
    /// only a 200 with null reads as unbound.
    #[test]
    fn register_takes_a_safe_and_binding_is_read_as_an_address() {
        let known = vec!["dialectic".to_string()];
        let argv = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let safe: alloy::primitives::Address = "0x000000000000000000000000000000000000dEaD"
            .parse()
            .unwrap();
        match parse_register_args(
            &argv("--curator dialectic --safe 0x000000000000000000000000000000000000dEaD"),
            &known,
        )
        .unwrap()
        {
            RegisterRequest::Register {
                curator,
                safe: Some(s),
            } => {
                assert_eq!(curator, "dialectic");
                assert_eq!(s, safe);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            parse_register_args(&argv("--curator dialectic"), &known).unwrap(),
            RegisterRequest::Register { safe: None, .. }
        ));
        assert!(parse_register_args(&argv("--safe nope"), &known).is_err());
        assert!(
            parse_register_args(
                &argv("--safe 0x0000000000000000000000000000000000000000"),
                &known
            )
            .is_err()
        );
        let ok = |body: serde_json::Value| classify_binding(200, &body);
        assert_eq!(
            ok(
                serde_json::json!({"safe": "0x000000000000000000000000000000000000dead", "mode": "free_beta", "indexed_as_of": null})
            ),
            Binding::Bound(safe),
            "lowercase store key"
        );
        assert_eq!(
            ok(serde_json::json!({"safe": "0x000000000000000000000000000000000000dEaD"})),
            Binding::Bound(safe),
            "checksum-cased operator entry"
        );
        assert_eq!(
            ok(serde_json::json!({"safe": null, "mode": "onchain"})),
            Binding::Unbound
        );
        assert!(matches!(
            classify_binding(401, &serde_json::json!({"error": "unknown_key"})),
            Binding::Rejected { http: 401, .. }
        ));
        assert!(matches!(
            classify_binding(429, &serde_json::json!({})),
            Binding::Unreachable(_)
        ));
        assert!(matches!(
            classify_binding(500, &serde_json::json!({"error": "keys_unreadable"})),
            Binding::Unreachable(_)
        ));
        assert!(COMP_KEY_UNBOUND_NOTICE.starts_with("This key is not bound to a Safe."));
        assert!(LEGACY_UNSCOPED_NOTICE.contains("--safe <your Safe address>"));
    }

    /// A stored credential leaves an audit line (curator, last4, validating endpoint), never the
    /// value, in both directions (stored, forgotten).
    #[cfg(feature = "write")]
    #[test]
    fn storing_and_forgetting_leave_audit_lines_without_the_value() {
        let dir = tempfile::tempdir().unwrap();
        let audit_path = dir.path().join("audit.jsonl");
        let audit = crate::safety::AuditLog::open(&audit_path).unwrap();
        let cred = StoredCredential {
            curator: "dialectic".into(),
            api_key: "dlk_secret_value_1234".into(),
            registered_at_unix: 42,
            validated_against: Some("https://feed.example".into()),
            safe: None,
        };
        audit_stored(&audit, "cli", "dialectic", &cred);
        audit_forgotten(&audit, "cli", "dialectic", true);
        let raw = std::fs::read_to_string(&audit_path).unwrap();
        let lines: Vec<serde_json::Value> = raw
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2, "{raw}");
        assert_eq!(lines[0]["tool"], "register-api-key");
        assert_eq!(lines[0]["outcome"], "credential_registered");
        let params: serde_json::Value =
            serde_json::from_str(lines[0]["params_json"].as_str().unwrap()).unwrap();
        assert_eq!(params["curator"], "dialectic");
        assert_eq!(params["key_last4"], "…1234");
        assert_eq!(params["validated_against"], "https://feed.example");
        assert_eq!(params["registered_at_unix"], 42);
        assert_eq!(lines[1]["outcome"], "credential_forgotten");
        let params: serde_json::Value =
            serde_json::from_str(lines[1]["params_json"].as_str().unwrap()).unwrap();
        assert_eq!(params["existed"], true);
        assert!(
            !raw.contains("dlk_secret_value_1234"),
            "the key VALUE must never reach the audit log: {raw}"
        );
    }

    fn store() -> (tempfile::TempDir, CredentialStore) {
        let dir = tempfile::tempdir().unwrap();
        let s = CredentialStore::new(dir.path().join("credentials"));
        (dir, s)
    }

    /// Two distinct safes; letter-bearing so a case mistake in the filename is visible.
    fn safe_a() -> alloy::primitives::Address {
        "0xAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAaAa"
            .parse()
            .unwrap()
    }
    fn safe_b() -> alloy::primitives::Address {
        "0xBbBbBbBbBbBbBbBbBbBbBbBbBbBbBbBbBbBbBbBb"
            .parse()
            .unwrap()
    }

    #[test]
    fn curator_is_the_prefix_of_a_package_id() {
        assert_eq!(curator_of("dialectic/borrow"), Some("dialectic"));
        assert_eq!(curator_of("dialectic/usd-yield"), Some("dialectic"));
        // No prefix or empty halves: there is no curator to file under.
        assert_eq!(curator_of("borrow"), None);
        assert_eq!(curator_of("/borrow"), None);
        assert_eq!(curator_of("dialectic/"), None);
    }

    #[test]
    fn a_stored_credential_round_trips_and_resolves_by_package() {
        let (_d, s) = store();
        assert!(s.key_for_safe("dialectic", safe_a()).is_none());
        s.store(
            "dialectic",
            "sk_live_abcdefgh1234",
            "https://feed.example",
            1_753_000_000,
            None,
        )
        .unwrap();
        let got = s.key_for_safe("dialectic", safe_a()).expect("resolves");
        assert_eq!(got.api_key, "sk_live_abcdefgh1234");
        assert_eq!(
            got.scope,
            KeyScope::LegacyUnscoped,
            "a credential stored without a safe must report that it is not bound to one"
        );
        assert!(
            s.key_for_safe("someone-else", safe_a()).is_none(),
            "another curator's credential must not resolve"
        );
        assert_eq!(s.curators().unwrap(), vec!["dialectic".to_string()]);
    }

    /// Minting a key for one Safe never overwrites or changes another Safe's credential.
    #[test]
    fn two_safes_registering_with_one_curator_do_not_overwrite_each_other() {
        let (_d, s) = store();
        s.store(
            "dialectic",
            "dlk_for_safe_a",
            "https://feed.example",
            1,
            Some(safe_a()),
        )
        .unwrap();
        s.store(
            "dialectic",
            "dlk_for_safe_b",
            "https://feed.example",
            2,
            Some(safe_b()),
        )
        .unwrap();

        let a = s.key_for_safe("dialectic", safe_a()).expect("A resolves");
        let b = s.key_for_safe("dialectic", safe_b()).expect("B resolves");
        assert_eq!(
            a.api_key, "dlk_for_safe_a",
            "safe A must still hold its OWN key after B registered"
        );
        assert_eq!(b.api_key, "dlk_for_safe_b");
        assert_eq!(a.scope, KeyScope::Exact);
        assert_eq!(b.scope, KeyScope::Exact);
        assert_ne!(
            a.api_key, b.api_key,
            "if these are equal the store collapsed two safes onto one credential"
        );
    }

    /// An exact match beats the unscoped file.
    #[test]
    fn a_safes_own_key_outranks_the_legacy_unscoped_one() {
        let (_d, s) = store();
        s.store(
            "dialectic",
            "legacy_pasted_key",
            "https://feed.example",
            1,
            None,
        )
        .unwrap();
        // Before A registers, the unscoped key is reported as unbound, not claimed as A's.
        let pre = s
            .key_for_safe("dialectic", safe_a())
            .expect("legacy resolves");
        assert_eq!(pre.api_key, "legacy_pasted_key");
        assert_eq!(pre.scope, KeyScope::LegacyUnscoped);

        s.store(
            "dialectic",
            "dlk_bound_to_a",
            "https://feed.example",
            2,
            Some(safe_a()),
        )
        .unwrap();
        let a = s.key_for_safe("dialectic", safe_a()).unwrap();
        assert_eq!(a.api_key, "dlk_bound_to_a", "A's own key must win");
        assert_eq!(a.scope, KeyScope::Exact);

        // The unscoped file survives A binding its own key; B still resolves it.
        let b = s.key_for_safe("dialectic", safe_b()).unwrap();
        assert_eq!(
            b.api_key, "legacy_pasted_key",
            "binding A's key must not delete a credential B was relying on"
        );
        assert_eq!(b.scope, KeyScope::LegacyUnscoped);
    }

    /// `--forget` removes the unscoped file and every safe-bound file for that curator.
    #[test]
    fn forget_removes_the_legacy_file_and_every_safe_bound_one() {
        let (_d, s) = store();
        s.store("dialectic", "legacy", "https://feed.example", 1, None)
            .unwrap();
        s.store(
            "dialectic",
            "for_a",
            "https://feed.example",
            2,
            Some(safe_a()),
        )
        .unwrap();
        s.store(
            "dialectic",
            "for_b",
            "https://feed.example",
            3,
            Some(safe_b()),
        )
        .unwrap();
        s.store(
            "other",
            "untouched",
            "https://feed.example",
            4,
            Some(safe_a()),
        )
        .unwrap();

        assert!(
            s.forget("dialectic").unwrap(),
            "there was something to remove"
        );
        assert!(s.key_for_safe("dialectic", safe_a()).is_none());
        assert!(s.key_for_safe("dialectic", safe_b()).is_none());
        assert!(s.get_legacy("dialectic").unwrap().is_none());
        assert!(
            !s.forget("dialectic").unwrap(),
            "a second forget has nothing to remove and must say so"
        );
        assert!(
            s.key_for_safe("other", safe_a()).is_some(),
            "forgetting one curator must not touch another's credentials"
        );
    }

    /// The credential file is created 0600 in a 0700 directory at creation.
    #[cfg(unix)]
    #[test]
    fn the_stored_credential_is_0600_in_a_0700_directory() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, s) = store();
        s.store(
            "dialectic",
            "sk_live_abcdefgh1234",
            "https://feed.example",
            1,
            Some(safe_a()),
        )
        .unwrap();
        let f = std::fs::metadata(s.scoped_path("dialectic", safe_a())).unwrap();
        assert_eq!(f.permissions().mode() & 0o777, 0o600, "credential file");
        let d = std::fs::metadata(s.dir()).unwrap();
        assert_eq!(d.permissions().mode() & 0o077, 0, "credential directory");
    }

    #[test]
    fn last4_never_prints_a_short_key() {
        assert_eq!(last4("sk_live_abcdefgh1234"), "…1234");
        // A key short enough that a 4-character tail is most of it reports a length instead.
        assert_eq!(last4("abcd"), "<4 characters>");
        assert_eq!(last4(""), "<0 characters>");
    }

    #[test]
    fn an_empty_value_is_refused_rather_than_stored() {
        let (_d, s) = store();
        assert!(
            s.store("dialectic", "   ", "https://feed.example", 1, None)
                .is_err()
        );
        assert!(s.key_for_safe("dialectic", safe_a()).is_none());
    }

    /// A corrupt credential reads as an error, not as "none registered".
    #[test]
    fn a_corrupt_credential_is_an_error_not_an_absence() {
        let (_d, s) = store();
        crate::perms::write_private(&s.legacy_path("dialectic"), b"{not json").unwrap();
        assert!(s.get_legacy("dialectic").is_err());
        assert!(
            s.get_for_safe("dialectic", safe_a()).is_err(),
            "a corrupt legacy file must not read as `no credential` through the safe lookup either"
        );
    }

    fn installed(
        package_id: &str,
        api_key: Option<&str>,
    ) -> crate::packages::registry::InstalledPackage {
        use crate::packages::{test_support::*, verify_manifest};
        let mut v = demo_manifest(package_id, Some("http://127.0.0.1:1"));
        sign_manifest(&mut v, VECTORS_KEY);
        crate::packages::registry::InstalledPackage {
            package_id: package_id.to_string(),
            version: "1.0.0".into(),
            installed_at_unix: 1_753_000_000,
            api_key: api_key.map(str::to_string),
            manifest: verify_manifest(&v).unwrap(),
            content_hash: None,
            signed_manifest: None,
        }
    }

    /// A package record with no key still authenticates, because the credential lives beside the curator.
    #[test]
    fn a_package_with_no_api_key_resolves_the_registered_curator_credential() {
        let (_d, s) = store();
        let pkg = installed("dialectic/borrow", None);
        assert_eq!(
            s.resolve_for(&pkg, safe_a()),
            None,
            "nothing registered yet, so nothing resolves — the honest starting point"
        );

        s.store(
            &pkg.manifest.curator.id.clone(),
            "sk_live_registered_1234",
            "https://feed.example",
            1,
            Some(safe_a()),
        )
        .unwrap();
        assert_eq!(
            s.resolve_for(&pkg, safe_a()).map(|r| r.api_key).as_deref(),
            Some("sk_live_registered_1234"),
            "a package installed with NO api_key must still authenticate — that is what makes \
             `install_package` need no secret"
        );
        assert!(
            s.resolve_for(&pkg, safe_b()).is_none(),
            "a key bound to safe A must NOT authenticate safe B's traffic — that leak is the \
             whole reason the store is keyed by (curator, safe)"
        );

        // A leftover record key must not shadow a safe-bound store credential.
        let leftover = installed("dialectic/borrow", Some("k-from-the-record"));
        let from_store = s.resolve_for(&leftover, safe_a()).expect("store wins");
        assert_eq!(from_store.api_key, "sk_live_registered_1234");
        assert_eq!(from_store.scope, KeyScope::Exact);
        // No store key for B: the leftover record still authenticates, unbound.
        assert_eq!(
            s.resolve_for(&leftover, safe_b())
                .map(|r| r.api_key)
                .as_deref(),
            Some("k-from-the-record")
        );
        // An empty record key is not a key and must not shadow the registered credential.
        let cleared = installed("dialectic/borrow", Some(""));
        assert_eq!(
            s.resolve_for(&cleared, safe_a())
                .map(|r| r.api_key)
                .as_deref(),
            Some("sk_live_registered_1234")
        );
    }

    /// A package-record upsert cannot affect a stored curator credential: it is not in what the
    /// upsert writes.
    #[test]
    fn a_package_record_upsert_cannot_affect_a_stored_curator_credential() {
        let dir = tempfile::tempdir().unwrap();
        let creds = CredentialStore::new(dir.path().join("credentials"));
        let reg = crate::packages::registry::PackageRegistry::new(dir.path().join("packages"));

        let first = installed("dialectic/borrow", None);
        let curator = first.manifest.curator.id.clone();
        creds
            .store(
                &curator,
                "sk_live_registered_1234",
                "https://feed.example",
                1,
                Some(safe_a()),
            )
            .unwrap();
        reg.install("m", first).unwrap();

        // Every shape of package-record write, including the bare upgrade and an explicit clear.
        let mut upgrade = installed("dialectic/borrow", None);
        upgrade.version = "0.9.1".into();
        reg.install("m", upgrade).unwrap();
        reg.install("m", installed("dialectic/borrow", Some("")))
            .unwrap();
        reg.install("m", installed("dialectic/borrow", Some("k-other")))
            .unwrap();
        reg.remove("m", "dialectic/borrow").unwrap();

        assert_eq!(
            creds
                .key_for_safe(&curator, safe_a())
                .map(|r| r.api_key)
                .as_deref(),
            Some("sk_live_registered_1234"),
            "no package-record write — not an upgrade, not a clear, not a REMOVE — can reach the \
             curator credential: the path is unreachable, not merely guarded"
        );
        assert!(
            reg.list("m").unwrap().is_empty(),
            "and the package really was removed, so the assertion above is not vacuous"
        );
    }

    fn argv(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    /// Every spelling of "here is the key, on the command line" is refused, and the refusal says
    /// why and to rotate the key.
    #[test]
    fn register_api_key_never_accepts_the_secret_as_an_argument_or_env_var() {
        let curators = vec!["dialectic".to_string()];
        for line in [
            vec!["--curator", "dialectic", "--api-key", "sk_live_secret"],
            vec!["--curator", "dialectic", "--api_key", "sk_live_secret"],
            vec!["--curator", "dialectic", "--apikey=sk_live_secret"],
            vec!["--curator", "dialectic", "--key", "sk_live_secret"],
            vec!["--curator", "dialectic", "--token", "sk_live_secret"],
            vec!["--curator", "dialectic", "--secret", "sk_live_secret"],
            vec!["--curator", "dialectic", "--bearer", "sk_live_secret"],
            vec!["--curator", "dialectic", "--credential", "sk_live_secret"],
            // Punctuation and case do not get around the refusal.
            vec!["--curator", "dialectic", "--API-KEY=sk_live_secret"],
            vec![
                "--curator",
                "dialectic",
                "--dialectic-key",
                "sk_live_secret",
            ],
        ] {
            let err = parse_register_args(&argv(&line), &curators)
                .expect_err(&format!("{line:?} must be refused"));
            assert!(
                err.contains("never takes the key as an argument"),
                "the refusal must name the rule: {err}"
            );
            assert!(
                err.contains("rotate"),
                "a key that reached argv is exposed — the refusal must say so: {err}"
            );
            assert!(
                !err.contains("sk_live_secret"),
                "the refusal must not echo the value it is refusing: {err}"
            );
        }

        // No environment variable path either: `parse_register_args` takes only argv and a curator list.
        unsafe {
            std::env::set_var("ORBIT_API_KEY", "sk_live_from_the_environment");
        }
        let ok = parse_register_args(&argv(&["--curator", "dialectic"]), &curators).unwrap();
        assert_eq!(
            ok,
            RegisterRequest::Register {
                safe: None,
                curator: "dialectic".into()
            },
            "an environment variable is not a source — the value still has to be typed"
        );
        unsafe {
            std::env::remove_var("ORBIT_API_KEY");
        }
    }

    #[test]
    fn register_args_resolve_the_curator_or_say_why_they_cannot() {
        let one = vec!["dialectic".to_string()];
        let two = vec!["dialectic".to_string(), "someone-else".to_string()];

        assert_eq!(
            parse_register_args(&argv(&[]), &one).unwrap(),
            RegisterRequest::Register {
                safe: None,
                curator: "dialectic".into()
            },
            "one configured curator is the answer, not a guess"
        );
        assert_eq!(
            parse_register_args(&argv(&["--curator=dialectic"]), &two).unwrap(),
            RegisterRequest::Register {
                safe: None,
                curator: "dialectic".into()
            }
        );
        assert_eq!(
            parse_register_args(&argv(&["--forget", "--curator", "dialectic"]), &two).unwrap(),
            RegisterRequest::Forget {
                curator: "dialectic".into()
            }
        );
        assert_eq!(
            parse_register_args(&argv(&["--help"]), &[]).unwrap(),
            RegisterRequest::Help
        );

        // Two curators and no `--curator`: refuse and name them.
        let err = parse_register_args(&argv(&[]), &two).unwrap_err();
        assert!(
            err.contains("dialectic") && err.contains("someone-else"),
            "{err}"
        );

        let err = parse_register_args(&argv(&["--curator"]), &one).unwrap_err();
        assert!(err.contains("needs a curator name"), "{err}");
        let err = parse_register_args(&argv(&["--wat"]), &one).unwrap_err();
        assert!(err.contains("unknown option"), "{err}");
    }

    /// An unreachable curator is neither a rejection nor a validation.
    #[test]
    fn a_non_verdict_response_is_unreachable_not_rejected() {
        let empty = serde_json::json!({});
        assert_eq!(classify_validation(200, &empty), Validation::Accepted);
        assert_eq!(
            classify_validation(401, &serde_json::json!({"error": "api_key_rejected"})),
            Validation::Rejected {
                http: 401,
                detail: "api_key_rejected".into()
            }
        );
        // 402/403 are a third category, not `Rejected`.
        for code in [402u16, 403] {
            assert!(
                matches!(
                    classify_validation(code, &empty),
                    Validation::NotEntitled { .. }
                ),
                "HTTP {code} means the key AUTHENTICATED and the subscription did not \
                 entitle it — reporting that as a rejected credential sends the user to \
                 replace a key that is fine"
            );
        }
        for code in [404u16, 500, 502, 503] {
            assert!(
                matches!(
                    classify_validation(code, &empty),
                    Validation::Unreachable(_)
                ),
                "HTTP {code} is not a verdict on the credential"
            );
        }
    }

    /// Asserted on the built URL: a credential check never depends on a content package being served.
    #[test]
    fn the_validation_request_carries_the_credential_and_nothing_else() {
        let url = validation_url("https://feed.example.com");
        assert_eq!(url, "https://feed.example.com/v1/billing_status");

        // No query string at all, not just no `package=`.
        assert!(
            !url.contains('?'),
            "the validation probe must carry NO query parameters; got {url}"
        );
        for forbidden in ["package", "machine", "safe", "starter-kit"] {
            assert!(
                !url.contains(forbidden),
                "`{forbidden}` is back in the credential check — validity would once again \
                 depend on something other than the credential: {url}"
            );
        }

        // A trailing slash on the configured endpoint must not produce `//`.
        assert_eq!(
            validation_url("https://feed.example.com/"),
            "https://feed.example.com/v1/billing_status"
        );
        assert_eq!(
            validation_url("https://feed.example.com/v1/register"),
            "https://feed.example.com/v1/billing_status"
        );

        // The builder must produce a usable absolute URL, not an empty string.
        assert!(
            url.starts_with("https://") && url.ends_with("/v1/billing_status"),
            "the probe URL is not a usable endpoint: {url}"
        );
    }

    #[test]
    fn forget_removes_and_reports_whether_there_was_one() {
        let (_d, s) = store();
        assert!(!s.forget("dialectic").unwrap());
        s.store(
            "dialectic",
            "sk_live_abcdefgh1234",
            "https://feed.example",
            1,
            None,
        )
        .unwrap();
        let cred = s.any_credential().expect("stored");
        assert_eq!(cred.api_key, "sk_live_abcdefgh1234");
        assert_eq!(s.any_api_key().as_deref(), Some("sk_live_abcdefgh1234"));
        assert_eq!(
            cred.validated_against.as_deref(),
            Some("https://feed.example")
        );
        assert!(s.forget("dialectic").unwrap());
        assert!(s.key_for_safe("dialectic", safe_a()).is_none());
        assert!(s.any_credential().is_none());
    }
}

/// Notice for a key saved without a Safe binding, which is unsupported. The one permitted tool
/// name is the user's own terminal command; there is no button alternative.
pub const LEGACY_UNSCOPED_NOTICE: &str = "A credential saved by an earlier release has no Safe binding and cannot be used. Register a scoped key for this Safe in your terminal with orbit-mcp register-api-key --curator dialectic --safe <your Safe address>, then check status; no quote is requested and nothing is paid.";

/// The sentence shown when this Safe's chain has no credential rail; `None` where issuance is
/// available. Keeps tool names out.
pub fn unavailable_on_chain_notice(chain: &str) -> Option<String> {
    let chain_id = crate::chain::chain_id_for(chain)?;
    if crate::kit_chain::x402_network_name(chain_id).is_some() {
        return None;
    }
    Some(format!(
        "Package access for this Safe needs a Dialectic credential, which is issued on Base. This Safe is on {}, and Orbit cannot yet acquire a credential for it.",
        crate::kit_chain::display_name(chain)
    ))
}

#[cfg(test)]
mod unavailable_on_chain_tests {
    #[test]
    fn only_chains_without_a_rail_get_the_notice_and_it_names_no_tool() {
        assert!(super::unavailable_on_chain_notice("base").is_none());
        for chain in ["mainnet", "hyperevm", "robinhood"] {
            let notice = super::unavailable_on_chain_notice(chain).unwrap();
            assert!(notice.contains("issued on Base"), "{notice}");
            assert!(
                !notice.contains("get_credential_quote") && !notice.contains("acquire_credential")
            );
        }
        assert!(
            super::unavailable_on_chain_notice("robinhood")
                .unwrap()
                .contains("Robinhood Chain")
        );
        assert!(super::unavailable_on_chain_notice("nowhere").is_none());
    }
}
