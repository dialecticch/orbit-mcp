//! Role-aware keystore creation — the core of the `keystore-create` wizard.
//!
//! The role is part of the artifact: it names the file, labels the printed
//! address, picks the keychain service, and selects which config snippet is
//! worth pasting.
//!
//! Interactive I/O (passphrase prompts) stays in main.rs; everything here
//! is pure enough to unit test.

use std::path::{Path, PathBuf};

use alloy::primitives::Address;
use alloy::signers::local::PrivateKeySigner;

/// A key role Orbit ecosystem knows about. Each role is a DISTINCT key by
/// design: operator moves money, guardian pauses the module, curator signs
/// feed opinions. Never reuse one as another.
#[derive(Debug)]
pub struct RoleSpec {
    pub name: &'static str,
    pub keychain_service: &'static str,
    /// Whether this role is Orbit's `[signer]` and the wizard may wire the main
    /// config for it. Only the operator: the guardian belongs to the watchdog's
    /// separate config and the curator key signs feed payloads offline, and
    /// wiring either into `[signer]` would replace the operator's signer.
    pub wires_kit_signer: bool,
}

pub const ROLES: &[RoleSpec] = &[
    RoleSpec {
        name: "operator",
        keychain_service: "orbit-operator",
        wires_kit_signer: true,
    },
    RoleSpec {
        name: "guardian",
        keychain_service: "orbit-guardian",
        wires_kit_signer: false,
    },
    RoleSpec {
        name: "curator",
        keychain_service: "orbit-curator",
        wires_kit_signer: false,
    },
];

/// DIA-3417: Orbit's own Hyperliquid key, never the operator. A Hyperliquid
/// agent can place orders on the Safe's Hyperliquid account, which the Safe
/// module does not limit, so it is kept apart from the module key. Not in
/// [`ROLES`]: no person or agent makes it by hand; Orbit creates it the first
/// time a registration names Orbit's wallet (`hl_key`).
pub const HYPERLIQUID: RoleSpec = RoleSpec {
    name: "hyperliquid",
    keychain_service: "orbit-hyperliquid",
    wires_kit_signer: false,
};

/// Resolve `--role`. Omitted means `operator`.
pub fn parse_role(arg: Option<&str>) -> Result<&'static RoleSpec, String> {
    let name = arg.unwrap_or("operator");
    ROLES.iter().find(|r| r.name == name).ok_or_else(|| {
        format!(
            "unknown role {name:?} — use one of: {}",
            ROLES.iter().map(|r| r.name).collect::<Vec<_>>().join(", ")
        )
    })
}

/// Create `<dir>/<role>.json` and return (path, address).
pub fn create(dir: &Path, role: &RoleSpec, passphrase: &str) -> eyre::Result<(PathBuf, Address)> {
    std::fs::create_dir_all(dir)?;
    let file_name = format!("{}.json", role.name);
    let path = dir.join(&file_name);
    // Never overwrite a live key: it may be the only copy of an authorized address.
    if path.exists() {
        eyre::bail!(
            "{} already exists — refusing to overwrite a keystore. Move or delete it first if you \
             really mean to replace it; if it is the key your module authorizes as `{}`, replacing \
             it means re-authorizing the new address on-chain.",
            path.display(),
            role.name
        );
    }
    let mut rng = rand::thread_rng();
    let (signer, _uuid) =
        PrivateKeySigner::new_keystore(dir, &mut rng, passphrase.as_bytes(), Some(&file_name))?;
    // Key material is 0600 regardless of the umask.
    restrict(&path)?;
    record_address(&path, signer.address())?;
    Ok((path, signer.address()))
}

/// Write the public address into the keystore JSON, so it can be read without
/// the passphrase.
///
/// Web3 keystore v3 has an optional `address` field (geth writes it). A keystore
/// without it still loads; readers treat it as absent, never as zero.
pub fn record_address(path: &Path, address: Address) -> eyre::Result<()> {
    let raw = std::fs::read_to_string(path)?;
    let mut doc: serde_json::Value = serde_json::from_str(&raw)?;
    let Some(obj) = doc.as_object_mut() else {
        eyre::bail!("keystore {} is not a JSON object", path.display());
    };
    // Lower-case hex without `0x`, as geth writes it.
    obj.insert(
        "address".into(),
        serde_json::Value::String(format!("{address:x}")),
    );
    // The private writer keeps the file 0600.
    crate::perms::write_private(path, serde_json::to_string(&doc)?.as_bytes())?;
    Ok(())
}

/// Owner-only permissions on a file holding key material.
pub fn restrict(path: &Path) -> eyre::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}

/// The copy-paste block the wizard prints: role-labeled address, the config
/// snippet for the consumer that actually reads this key, and the keychain
/// command for the passphrase.
pub fn report(role: &RoleSpec, path: &Path, address: Address) -> String {
    let p = path.display();
    let svc = role.keychain_service;
    // The installed path: the reader has no checkout.
    let watchdog_example = crate::host_ops::shipped_docs_dir()
        .map(|d| d.join("watchdog.example.toml").display().to_string())
        .unwrap_or_else(|| "watchdog.example.toml, installed beside the binary".into());
    let snippet = match role.name {
        "guardian" => format!(
            "Add to the watchdog config (template: {watchdog_example}):\n\n\
             [guardian]\ntype = \"keystore\"\npath = \"{p}\"\nkeychain_service = \"{svc}\"   # macOS; or passphrase_env = \"...\"\n\n\
             Next: fund this address with a little gas (pause() is a transaction),\n\
             and register it from the Safe: addGuardian({address})"
        ),
        // Orbit consumes a curator feed and ships no server for it, so this
        // points at the spec; the key signs feed payloads and subscribers
        // verify against this address.
        "curator" => format!(
            "This is a FEED-SIGNING key, for whatever serves your curator feed —\n\
             the signing scheme is the data-feed spec v1 §3 (JCS canonicalization,\n\
             EIP-191 over a per-domain string), with published test vectors.\n\n\
             Keystore: {p}\nkeychain_service = \"{svc}\"   # macOS; or a passphrase env var\n\n\
             This address is the feed's trust anchor — give it to subscribers\n\
             ([safes.<name>.data_feed] pubkey in Orbit config)."
        ),
        // The resolved config path, not a literal `~` (differs under XDG_CONFIG_HOME).
        _ => format!(
            "Add to {cfg} (the one file the server reads):\n\n\
             [signer]\ntype = \"keystore\"\npath = \"{p}\"\nkeychain_service = \"{svc}\"   # macOS; or passphrase_env = \"ORBIT_KEYSTORE_PASSPHRASE\"",
            cfg = crate::settings::Settings::default_path().display(),
        ),
    };
    format!(
        "keystore created: {p}\n{role} address: {address}\n\n{snippet}\n\n\
         Store the passphrase (macOS):\n  security add-generic-password -s {svc} -a $USER -w\n",
        role = role.name,
    )
}

/// Wire Orbit's main config for a freshly created keystore, only when the role
/// is Orbit's signer. Returns whether `[signer]` was written. Any other role
/// never touches the main config.
pub fn wire_kit_config_for_role(
    role: &RoleSpec,
    cfg_path: &Path,
    keystore_path: &Path,
    pass_file: &Path,
    now_unix: i64,
) -> crate::Result<bool> {
    if !role.wires_kit_signer {
        return Ok(false);
    }
    crate::migrate::write_signer_block_in_config(cfg_path, keystore_path, pass_file, now_unix)?;
    Ok(true)
}

/// The headless epilogue for roles that are not Orbit's signer (guardian,
/// curator): custody happened, `[signer]` was not touched, and the text says
/// where the key belongs instead.
pub fn report_custody(
    role: &RoleSpec,
    keystore: &Path,
    address: Address,
    pass_file: &Path,
) -> String {
    let watchdog_example = crate::host_ops::shipped_docs_dir()
        .map(|d| d.join("watchdog.example.toml").display().to_string())
        .unwrap_or_else(|| "watchdog.example.toml, installed beside the binary".into());
    let home = match role.name {
        "guardian" => format!(
            "Orbit's [signer] was NOT touched — the guardian key belongs to the WATCHDOG, \
             which shares no config with Orbit, deliberately (it must keep working when \
             Orbit or its key is the problem). Add to the watchdog config (template: \
             {watchdog_example}):\n\n\
             [guardian]\ntype = \"keystore\"\npath = \"{ks}\"\npassphrase_file = \"{pf}\"\n\n\
             Go back to your agent: it puts addGuardian({address}) into the onboarding owner \
             batch for you.\n\
             FUND GAS: a little native gas on each chain (pause() is a transaction, but only \
             occasional — far less than the operator needs).\n",
            ks = keystore.display(),
            pf = pass_file.display(),
        ),
        "hyperliquid" => "Orbit's [signer] was NOT touched. This is Orbit's own Hyperliquid \
             key, kept apart from the operator: the Safe's owners register it once in one \
             Safe approval, and Orbit uses it only for account settings and stop-loss and \
             take-profit orders.\n"
            .to_string(),
        _ => "Orbit's [signer] was NOT touched — this is a FEED-SIGNING key for whatever \
             serves your curator feed (data-feed spec v1 §3: JCS canonicalization, EIP-191 \
             over a per-domain string). This address is the feed's trust anchor — give it to \
             subscribers.\n"
            .to_string(),
    };
    format!(
        "keystore created: {ks}\n\
         {role} address: {address}\n\
         passphrase stored 0600 at: {pf}\n\n\
         {home}\n\
         The passphrase encrypts the key at rest. Losing it makes THIS keystore \
         unrecoverable. Replacing the {role} does not recover funds held at the old \
         address. Save the keystore and passphrase privately; file permissions do not replace a backup.\n",
        ks = keystore.display(),
        role = role.name,
        pf = pass_file.display(),
    )
}

/// The report a tool hands the agent. It names no file: the keystore and
/// passphrase locations stay with `report_custody`, printed in the user's own
/// terminal by the CLI.
pub fn report_for_agent(role: &str, address: Address) -> String {
    match role {
        "operator" => "Agent and guardian wallets are recorded locally. Follow the \
                       recovery_backup and next fields; do not repeat key creation."
            .to_string(),
        "guardian" => format!(
            "The guardian key {address} is saved on this computer. It belongs to the \
             watchdog, not to Orbit's signer; the user adds it to the watchdog config from \
             their own terminal. Put addGuardian({address}) into the onboarding owner batch. \
             Its passphrase is in the recovery backup; do not read it."
        ),
        _ => format!(
            "The {role} key {address} is saved on this computer. Orbit's signer was not \
             touched. It is a feed-signing key: give this address to subscribers as the \
             feed's trust anchor. The user saves the key and its passphrase privately; do \
             not read them."
        ),
    }
}

/// The epilogue for the headless self-contained flow. Leads with what just
/// happened (key created, passphrase stored 0600, `[signer]` wired); the macOS
/// keychain is an optional desktop hardening note, unavailable over SSH.
pub fn report_wired(
    role: &RoleSpec,
    keystore: &Path,
    address: Address,
    pass_file: &Path,
    config: &Path,
) -> String {
    // Gas need per role: the operator broadcasts every execution, so it needs
    // gas on every chain it acts on; the guardian only pays for the occasional pause.
    let extra = match role.name {
        // The operator epilogue names the guardian and its create command.
        "operator" => format!(
            "The server can now sign as this operator — no further setup for signing.\n\
             Go back to your agent: it puts addOperator({address}) into the onboarding owner \
             batch for you.\n\
             FUND GAS: the operator broadcasts EVERY execution, so give it native \
             gas on EACH chain it will act on (mainnet, base, …) and keep it topped \
             up — an operator with no gas cannot execute anything.\n\
             THE OTHER KEY: the guardian is the key that PAUSES, and it is a \
             SEPARATE keystore — `orbit-mcp keystore-create --role guardian`. It \
             rides the SAME owner batch as this operator, so creating it now costs \
             one command; skipping it leaves the watchdog with no signer, and \
             nothing later will tell you so.\n"
        ),
        "guardian" => format!(
            "The server can now sign as this guardian — no further setup for signing.\n\
             Go back to your agent: it puts addGuardian({address}) into the onboarding owner \
             batch for you.\n\
             FUND GAS: a little native gas on each chain (pause() is a transaction, \
             but only occasional — far less than the operator needs).\n"
        ),
        _ => String::new(),
    };
    format!(
        "keystore created: {ks}\n\
         {role} address: {address}\n\
         passphrase stored 0600 at: {pf}\n\
         [signer] wired in: {cfg}\n\n\
         {extra}\
         The passphrase encrypts the key at rest. Losing it makes THIS keystore \
         unrecoverable, but the {role} is re-registerable (create a fresh keystore \
         + add{cap}), so it is not a fund-loss secret; the 0600/0700 file perms are \
         the boundary.\n\n\
         Optional hardening (interactive macOS desktop only — requires an UNLOCKED \
         login keychain, NOT available over SSH): move the passphrase into the \
         keychain with `security add-generic-password -s {svc} -a $USER -w`, then set \
         [signer].keychain_service = \"{svc}\" and delete the file.\n",
        ks = keystore.display(),
        role = role.name,
        pf = pass_file.display(),
        cfg = config.display(),
        cap = if role.name == "guardian" {
            "Guardian"
        } else {
            "Operator"
        },
        svc = role.keychain_service,
    )
}

/// What the headless custody flow produced. Never the passphrase: it is
/// written 0600 beside the keystore and does not come back out of
/// [`provision`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Provisioned {
    pub role: &'static str,
    pub keystore: PathBuf,
    pub address: Address,
    pub passphrase_file: PathBuf,
    /// Orbit config `[signer]` was written into — `Some` only for the
    /// role that IS Orbit's signer (operator).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<PathBuf>,
    /// The epilogue text (`report_wired` / `report_custody`): what just
    /// happened and what to do next. Names paths and the address; never the
    /// passphrase.
    pub report: String,
}

/// A strong random passphrase for a machine-managed key: 24 random bytes,
/// hex — 192 bits, behind 0600 perms.
///
/// Never logged, and never returned by this module: [`Provisioned`] carries the
/// passphrase file, not the passphrase. The only path that hands it to the user
/// is the `create_operator_keystore` tool reading it back from disk.
pub fn generate_passphrase() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    alloy::primitives::hex::encode(bytes)
}

/// The headless custody flow every surface runs: create `<dir>/<role>.json`
/// (refusing to overwrite a live key), persist the passphrase 0600 at
/// `<dir>/<role>.pass`, wire `[signer]` in `cfg_path` only for Orbit's signer
/// role, and return what happened, without the passphrase.
///
/// `passphrase`: `Some` when a surface already holds one; `None` generates one.
/// Either way it is written to the pass file and nowhere else. A `[signer]`
/// change is picked up by `refresh_state` without a restart.
pub fn provision(
    dir: &Path,
    role: &RoleSpec,
    passphrase: Option<&str>,
    cfg_path: &Path,
    now_unix: i64,
) -> eyre::Result<Provisioned> {
    let generated;
    let pass: &str = match passphrase {
        Some(p) => p,
        None => {
            generated = generate_passphrase();
            &generated
        }
    };
    if pass.len() < 8 {
        eyre::bail!("passphrase must be at least 8 characters");
    }
    let (keystore, address) = create(dir, role, pass)?;
    // Persist the passphrase 0600 in the state dir and wire [signer], so the
    // long-running server can sign with no further input.
    let pass_file = dir.join(format!("{}.pass", role.name));
    crate::perms::write_private(&pass_file, pass.as_bytes()).map_err(|e| {
        eyre::eyre!(
            "{}",
            crate::redact::scrub(&format!(
                "writing passphrase file {}: {e}",
                pass_file.display()
            ))
        )
    })?;
    // Only Orbit's signer role (operator) wires `[signer]`; the guardian and
    // curator keys never replace the operator's signer.
    let wired = wire_kit_config_for_role(role, cfg_path, &keystore, &pass_file, now_unix)
        .map_err(|e| eyre::eyre!("{}", crate::redact::scrub(&format!("wiring [signer]: {e}"))))?;
    let report = if wired {
        report_wired(role, &keystore, address, &pass_file, cfg_path)
    } else {
        report_custody(role, &keystore, address, &pass_file)
    };
    Ok(Provisioned {
        role: role.name,
        keystore,
        address,
        passphrase_file: pass_file,
        config: wired.then(|| cfg_path.to_path_buf()),
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The headless flow end to end: keystore and pass file 0600 in the given
    /// dir, `[signer]` written into the given config, and the passphrase
    /// appears nowhere but the pass file. A second call refuses to overwrite.
    #[test]
    fn provision_is_headless_and_the_passphrase_never_comes_back_out() {
        let dir = tempfile::tempdir().unwrap();
        let ks_dir = dir.path().join("keystore");
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n").unwrap();
        let role = parse_role(Some("operator")).unwrap();
        let p = provision(&ks_dir, role, None, &cfg, 1_700_000_000).unwrap();
        assert_eq!(p.role, "operator");
        assert_eq!(p.keystore, ks_dir.join("operator.json"));
        assert_eq!(p.passphrase_file, ks_dir.join("operator.pass"));
        assert_eq!(p.config.as_deref(), Some(cfg.as_path()));
        let pass = std::fs::read_to_string(&p.passphrase_file).unwrap();
        assert_eq!(pass.len(), 48, "24 random bytes, hex");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [&p.keystore, &p.passphrase_file] {
                assert_eq!(
                    std::fs::metadata(f).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
        }
        // The passphrase is in the pass file and nowhere else this module
        // produces: the struct, the report and the config stay clean.
        let as_json = serde_json::to_string(&p).unwrap();
        assert!(
            !as_json.contains(&pass),
            "the returned struct carries the passphrase"
        );
        assert!(
            !p.report.contains(&pass),
            "the report carries the passphrase"
        );
        let cfg_text = std::fs::read_to_string(&cfg).unwrap();
        assert!(
            !cfg_text.contains(&pass),
            "the config carries the passphrase"
        );
        assert!(cfg_text.contains("[signer]"));
        assert!(cfg_text.contains(&format!("path = \"{}\"", p.keystore.display())));
        assert!(cfg_text.contains(&format!(
            "passphrase_file = \"{}\"",
            p.passphrase_file.display()
        )));
        // The keystore itself is encrypted under it (decrypts) and records
        // the public address.
        let signer =
            alloy::signers::local::PrivateKeySigner::decrypt_keystore(&p.keystore, pass.trim())
                .expect("decrypts with the stored passphrase");
        assert_eq!(signer.address(), p.address);
        assert!(p.report.contains(&p.address.to_string()));
        assert!(p.report.contains("[signer] wired in"));
        // Second call: refuses to clobber.
        let e = provision(&ks_dir, role, None, &cfg, 1_700_000_001).unwrap_err();
        assert!(e.to_string().contains("refusing to overwrite"), "{e}");
    }

    /// A non-signer role (guardian) is provisioned the same way but Orbit's
    /// `[signer]` is NOT touched — and the report says where the key belongs.
    #[test]
    fn provision_never_wires_a_non_signer_role_into_the_kit_config() {
        let dir = tempfile::tempdir().unwrap();
        let ks_dir = dir.path().join("keystore");
        let cfg = dir.path().join("config.toml");
        let before = "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n";
        std::fs::write(&cfg, before).unwrap();
        let role = parse_role(Some("guardian")).unwrap();
        let p = provision(&ks_dir, role, Some("a-supplied-passphrase"), &cfg, 1).unwrap();
        assert!(p.config.is_none());
        assert_eq!(
            std::fs::read_to_string(&cfg).unwrap(),
            before,
            "config untouched"
        );
        assert!(p.report.contains("[signer] was NOT touched"));
        assert_eq!(
            std::fs::read_to_string(&p.passphrase_file).unwrap(),
            "a-supplied-passphrase"
        );
    }

    /// The passphrase is absent from full tracing: a TRACE-level subscriber
    /// captures everything emitted while `provision` runs.
    #[test]
    fn provision_emits_no_trace_that_carries_the_passphrase() {
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buf {
            type Writer = Buf;
            fn make_writer(&'a self) -> Buf {
                self.clone()
            }
        }
        let buf = Buf(Arc::new(Mutex::new(Vec::new())));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(buf.clone())
            .with_ansi(false)
            .finish();
        let dir = tempfile::tempdir().unwrap();
        let ks_dir = dir.path().join("keystore");
        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "[rpc_urls]\nbase = \"http://127.0.0.1:1\"\n").unwrap();
        let role = parse_role(Some("operator")).unwrap();
        let p = {
            let _guard = tracing::subscriber::set_default(subscriber);
            // A control event proves the capture is live.
            tracing::trace!("provision-capture-control");
            provision(&ks_dir, role, None, &cfg, 1_700_000_000).unwrap()
        };
        let pass = std::fs::read_to_string(&p.passphrase_file).unwrap();
        let captured = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(
            captured.contains("provision-capture-control"),
            "the subscriber captured nothing — the test would be vacuous: {captured:?}"
        );
        assert!(
            !captured.contains(pass.trim()),
            "a trace event carried the passphrase:\n{captured}"
        );
    }

    /// A keystore records its public address, so it can be read without the
    /// passphrase.
    #[test]
    fn a_keystore_records_its_public_address() {
        for role_name in ["operator", "guardian", "curator"] {
            let dir = tempfile::tempdir().unwrap();
            let role = parse_role(Some(role_name)).unwrap();
            let (path, address) = create(dir.path(), role, "hunter2-test").unwrap();

            assert_eq!(
                crate::settings::keystore_recorded_address(&path),
                Some(address),
                "{role_name}: the keystore must record the address `create` returned — recovering \
                 it otherwise costs a decryption over protected recovery material, which a \
                 careful agent will (correctly) refuse to do"
            );
            // v3 convention: lower-case hex, no `0x`, asserted on the raw bytes.
            let raw = std::fs::read_to_string(&path).unwrap();
            let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let field = doc["address"].as_str().expect("an address field");
            assert_eq!(field, format!("{address:x}"), "{role_name}");
            assert!(!field.starts_with("0x"), "{role_name}: v3 stores bare hex");

            // The file is still a loadable keystore and still 0600.
            assert!(doc.get("crypto").is_some(), "{role_name}: still a keystore");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "{role_name}");
            }
        }
    }

    /// A keystore without an address field reports "cannot tell", never a zero
    /// address.
    #[test]
    fn a_keystore_without_an_address_field_reads_as_unknown_not_zero() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.json");
        std::fs::write(&path, r#"{"crypto":{"ciphertext":"ab"},"version":3}"#).unwrap();
        assert_eq!(crate::settings::keystore_recorded_address(&path), None);
        assert_eq!(
            crate::settings::keystore_recorded_address(&dir.path().join("absent.json")),
            None
        );
    }

    #[test]
    fn each_role_writes_role_named_file_and_role_labeled_report() {
        for role_name in ["operator", "guardian", "curator"] {
            let dir = tempfile::tempdir().unwrap();
            let role = parse_role(Some(role_name)).unwrap();
            let (path, address) = create(dir.path(), role, "hunter2-test").unwrap();

            assert_eq!(
                path.file_name().unwrap().to_str().unwrap(),
                format!("{role_name}.json"),
                "keystore file must be named by role"
            );
            assert!(path.is_file(), "keystore file must exist on disk");

            let out = report(role, &path, address);
            assert!(
                out.contains(&format!("{role_name} address: {address}")),
                "report must label the address by role; got:\n{out}"
            );
            assert!(
                out.contains(&format!("orbit-{role_name}")),
                "report must name the role's keychain service; got:\n{out}"
            );
        }
    }

    #[test]
    fn role_defaults_to_operator_and_rejects_unknown() {
        assert_eq!(parse_role(None).unwrap().name, "operator");
        let err = parse_role(Some("validator")).unwrap_err();
        assert!(
            err.contains("operator, guardian, curator"),
            "error must list valid roles: {err}"
        );
    }

    /// No keystore-creation path may instruct the user to perform an on-chain
    /// registration the onboarding batch performs. Asserted over every role and
    /// both epilogues.
    #[test]
    fn no_keystore_epilogue_tells_the_user_to_register_on_chain() {
        let ks = Path::new("/s/keystore/k.json");
        let pf = Path::new("/s/keystore/k.pass");
        let cfg = Path::new("/s/config.toml");

        let mut checked = 0usize;
        for role_name in ["operator", "guardian", "curator"] {
            let role = parse_role(Some(role_name)).unwrap();
            // Both epilogues for every role: `report_wired` (the role wires
            // Orbit's signer) and `report_custody` (it does not).
            for out in [
                report_wired(role, ks, Address::ZERO, pf, cfg),
                report_custody(role, ks, Address::ZERO, pf),
            ] {
                checked += 1;
                let lower = out.to_ascii_lowercase();
                assert!(
                    !lower.contains("register it from the safe"),
                    "{role_name}: tells the user to do what the batch does:\n{out}"
                );
                assert!(
                    !lower.contains("register the address from the safe"),
                    "{role_name}: same instruction, other phrasing:\n{out}"
                );
            }
        }
        assert!(
            checked >= 6,
            "non-vacuity: every role must be rendered through both epilogues, got {checked}"
        );
    }

    /// The epilogue still names the address and hands off to the agent.
    #[test]
    fn the_epilogue_still_names_the_address_and_hands_off_to_the_agent() {
        for role_name in ["operator", "guardian"] {
            let role = parse_role(Some(role_name)).unwrap();
            let out = report_wired(
                role,
                Path::new("/s/keystore/k.json"),
                Address::ZERO,
                Path::new("/s/keystore/k.pass"),
                Path::new("/s/config.toml"),
            );
            assert!(
                out.contains("owner batch"),
                "{role_name}: must say the batch carries it:\n{out}"
            );
            assert!(
                out.to_ascii_lowercase().contains("agent"),
                "{role_name}: must say who acts next:\n{out}"
            );
            assert!(
                out.contains(&Address::ZERO.to_string()),
                "{role_name}: the address must still reach the user:\n{out}"
            );
            assert!(
                out.contains("FUND GAS"),
                "{role_name}: gas is a REAL user action and survives:\n{out}"
            );
        }
    }

    /// The operator epilogue names the guardian, with the create command a
    /// reader would have to type.
    #[test]
    fn operator_epilogue_points_at_the_guardian_key() {
        let op = parse_role(Some("operator")).unwrap();
        let out = report_wired(
            op,
            Path::new("/s/keystore/operator.json"),
            Address::ZERO,
            Path::new("/s/keystore/operator.pass"),
            Path::new("/s/config.toml"),
        );
        assert!(
            out.contains("orbit-mcp keystore-create --role guardian"),
            "the operator epilogue must name the command that creates the OTHER key:\n{out}"
        );
        assert!(
            out.contains("watchdog"),
            "it must say what the guardian is FOR, or skipping it reads as optional:\n{out}"
        );
        // The closure claim is scoped to signing.
        assert!(
            !out.contains("no further setup.\n"),
            "an unscoped closure claim is how the missing guardian went unnoticed:\n{out}"
        );
    }

    /// The operator epilogue names gas funding per chain and why (it broadcasts
    /// every execution); the guardian's gas note is distinct (occasional pause).
    #[test]
    fn operator_epilogue_names_per_chain_gas_funding() {
        let op = parse_role(Some("operator")).unwrap();
        let out = report_wired(
            op,
            Path::new("/s/keystore/operator.json"),
            Address::ZERO,
            Path::new("/s/keystore/operator.pass"),
            Path::new("/s/config.toml"),
        );
        assert!(out.contains("FUND GAS"), "{out}");
        assert!(
            out.contains("every execution") || out.contains("EVERY execution"),
            "{out}"
        );
        assert!(
            out.contains("each chain") || out.contains("EACH chain"),
            "{out}"
        );
        assert!(out.contains("addOperator"), "{out}");

        // The guardian's gas note is in the custody epilogue, since it never
        // wires Orbit's `[signer]`.
        let gd = parse_role(Some("guardian")).unwrap();
        let g = report_custody(
            gd,
            Path::new("/s/keystore/guardian.json"),
            Address::ZERO,
            Path::new("/s/keystore/guardian.pass"),
        );
        assert!(g.contains("FUND GAS") && g.contains("pause"), "{g}");
        assert!(g.contains("addGuardian"), "{g}");
        assert!(g.contains("[signer] was NOT touched"), "{g}");
    }

    /// Creating a guardian key after an operator key leaves `[signer]` pointing
    /// at the operator keystore: only the operator may touch `[signer]`.
    #[test]
    fn a_guardian_create_never_touches_the_kits_signer() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        let now = 1_700_000_000i64;

        // Operator first: wires [signer].
        let op = parse_role(Some("operator")).unwrap();
        let wired = wire_kit_config_for_role(
            op,
            &cfg,
            Path::new("/s/keystore/operator.json"),
            Path::new("/s/keystore/operator.pass"),
            now,
        )
        .unwrap();
        assert!(wired, "the operator IS Orbit's signer");
        let after_op = std::fs::read_to_string(&cfg).unwrap();
        assert!(after_op.contains("operator.json"), "{after_op}");

        // Guardian second: [signer] must be untouched.
        let gd = parse_role(Some("guardian")).unwrap();
        let wired = wire_kit_config_for_role(
            gd,
            &cfg,
            Path::new("/s/keystore/guardian.json"),
            Path::new("/s/keystore/guardian.pass"),
            now + 60,
        )
        .unwrap();
        assert!(!wired, "the guardian must never wire Orbit's [signer]");
        let after_gd = std::fs::read_to_string(&cfg).unwrap();
        assert_eq!(
            after_op, after_gd,
            "[signer] must still point at the OPERATOR keystore after a guardian create"
        );
        assert!(!after_gd.contains("guardian.json"), "{after_gd}");

        // Curator: also not Orbit's signer.
        let cu = parse_role(Some("curator")).unwrap();
        assert!(
            !wire_kit_config_for_role(
                cu,
                &cfg,
                Path::new("/s/keystore/curator.json"),
                Path::new("/s/keystore/curator.pass"),
                now + 120,
            )
            .unwrap()
        );
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), after_op);
    }
}
