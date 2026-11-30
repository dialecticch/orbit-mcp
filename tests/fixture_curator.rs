//! The fixture curator: `tests/fixtures/curator/` holds the real published Dialectic packages (paid
//! and perps included), re-signed with a test curator key, plus a signed catalog envelope and a
//! small loopback server (`tests/fixtures/curator/serve.py`) that serves them with billing states.
//!
//! The test key stays out of every release build:
//! - the key is generated fresh by `scripts/resign-fixtures.sh` and never written to disk; only its
//!   address is committed (`tests/fixtures/curator/test-curator.json`);
//! - Orbit trusts it only when a disposable config pins it under `[packages.trusted_curators]`; the
//!   guards below prove the shipped default refuses the fixture catalog and that the address appears
//!   nowhere outside `tests/`.
//!
//! The re-sign changes exactly two fields of each published manifest (`curator.pubkey`,
//! `verification.manifest_sig`); the drift test below proves that against the hashes recorded at
//! generation time. Derived Hyperliquid drafts record their delta from a published base explicitly.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use alloy::primitives::Address;
use serde_json::Value;

fn curator_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/curator")
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())),
    )
    .unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

fn test_curator() -> Address {
    read_json(&curator_dir().join("test-curator.json"))["address"]
        .as_str()
        .expect("test-curator.json names an address")
        .parse()
        .expect("a valid address")
}

/// Set (or with `None`, remove) the value at a `/`-separated path.
fn set_path(v: &mut Value, path: &str, value: Option<Value>) {
    let parts: Vec<&str> = path.split('/').collect();
    let (last, head) = parts.split_last().unwrap();
    let mut cur = v;
    for p in head {
        cur = cur
            .get_mut(*p)
            .unwrap_or_else(|| panic!("path {path}: no `{p}`"));
    }
    let obj = cur.as_object_mut().expect("an object at the parent path");
    match value {
        Some(x) => {
            obj.insert((*last).to_string(), x);
        }
        None => {
            obj.remove(*last);
        }
    }
}

fn get_path<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('/').try_fold(v, |cur, p| cur.get(p))
}

// ───────────────────────────── the generator ──────────────────────────────

#[cfg(feature = "write")]
mod generate {
    use super::*;
    use alloy::signers::{SignerSync, local::PrivateKeySigner};
    use serde_json::json;

    const CATALOG_DOMAIN: &str = "makina-package-catalog/1/catalog";

    fn pretty(v: &Value) -> String {
        let mut s = serde_json::to_string_pretty(v).unwrap();
        s.push('\n');
        s
    }

    /// The HyperEVM USDC token, the price reference the Hyperliquid draft declares
    /// (`core_quote.hyperevm`, `feed_tokens.hyperevm: [0xb883…630f]`).
    const HYPEREVM_USDC: &str = "0xb88339cb7199b77e23db6e890353e22632ba630f";

    fn sign_manifest(v: &mut Value, signer: &PrivateKeySigner) {
        v["curator"]["pubkey"] = json!(format!("{:#x}", signer.address()));
        v["verification"]["manifest_sig"] = json!("");
        let jcs = orbit_mcp::packages::canonical_manifest(v).expect("canonical manifest");
        let msg = format!("{}\n{jcs}", orbit_mcp::packages::DOMAIN_MANIFEST);
        let sig = signer.sign_message_sync(msg.as_bytes()).expect("sign");
        v["verification"]["manifest_sig"] =
            json!(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
    }

    fn sign_catalog(v: &mut Value, signer: &PrivateKeySigner) {
        v["curator"]["pubkey"] = json!(format!("{:#x}", signer.address()));
        v.as_object_mut().unwrap().remove("signature");
        let msg = format!("{CATALOG_DOMAIN}\n{}", serde_jcs::to_string(v).unwrap());
        let sig = signer.sign_message_sync(msg.as_bytes()).expect("sign");
        v["signature"] = json!(sig.to_string());
    }

    /// The published catalog's own signer must sign its own bytes: we copy
    /// what the curator published, not whatever sits in a checkout.
    fn source_catalog_signer(catalog: &Value) -> Address {
        let mut payload = catalog.clone();
        let sig: alloy::primitives::Signature = payload
            .as_object_mut()
            .unwrap()
            .remove("signature")
            .and_then(|s| s.as_str().map(str::to_string))
            .expect("source catalog is signed")
            .parse()
            .expect("source catalog signature parses");
        let msg = format!(
            "{CATALOG_DOMAIN}\n{}",
            serde_jcs::to_string(&payload).unwrap()
        );
        let got = sig.recover_address_from_msg(msg.as_bytes()).unwrap();
        let named: Address = catalog["curator"]["pubkey"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            got, named,
            "the source catalog does not verify under its own curator key"
        );
        got
    }

    struct Out {
        dir: PathBuf,
        provenance: Vec<Value>,
    }

    impl Out {
        fn write(&self, rel: &str, body: &str) {
            let p = self.dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
        }
    }

    /// Read one published manifest, check it against the published catalog's
    /// pinned hash and its own signature, and return it with its hashes.
    fn published(src: &Path, rel: &str, pinned_sha: Option<&str>, key: Address) -> (Value, String) {
        let bytes = std::fs::read(src.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        let sha = sha256_hex(&bytes);
        if let Some(pinned) = pinned_sha {
            assert_eq!(
                sha, pinned,
                "{rel} does not match the published catalog's hash"
            );
        }
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        let m = orbit_mcp::packages::verify_manifest(&v)
            .unwrap_or_else(|e| panic!("{rel} does not verify: {e}"));
        // Retired-key versions (the legacy 0.6.1 pair) carry the key they
        // were published under; the current fleet carries the catalog's key.
        if pinned_sha.is_some() {
            assert_eq!(
                m.curator.pubkey, key,
                "{rel} is not signed by the catalog's curator"
            );
        }
        (v, sha)
    }

    fn resign(
        out: &mut Out,
        signer: &PrivateKeySigner,
        mut v: Value,
        dest: &str,
        provenance: Value,
    ) -> String {
        sign_manifest(&mut v, signer);
        // The negative 0.1.6 draft exists to be refused (reduce_only false);
        // every other file must verify under the test key.
        if provenance["variant"] == "negative-reduce-only-false" {
            let err = orbit_mcp::packages::verify_manifest(&v)
                .expect_err("the negative draft must be refused")
                .to_string();
            assert!(err.contains("reduce_only"), "{dest}: {err}");
        } else {
            orbit_mcp::packages::verify_manifest(&v)
                .unwrap_or_else(|e| panic!("re-signed {dest} does not verify: {e}"));
        }
        let body = pretty(&v);
        out.write(dest, &body);
        let mut p = provenance;
        p["file"] = json!(dest);
        p["sha256"] = json!(sha256_hex(body.as_bytes()));
        out.provenance.push(p);
        sha256_hex(body.as_bytes())
    }

    fn entry(package_id: &str, latest: &str, versions: &[(String, String, String)]) -> Value {
        json!({
            "package_id": package_id,
            "latest": latest,
            "versions": versions.iter().map(|(ver, url, sha)| json!({
                "version": ver, "manifest_url": url, "manifest_sha256": sha, "status": "active",
            })).collect::<Vec<_>>(),
        })
    }

    /// Run by `scripts/resign-fixtures.sh`, which sets the source checkout.
    #[test]
    #[ignore = "regenerates tests/fixtures/curator; run scripts/resign-fixtures.sh"]
    fn regenerate_the_fixture_curator() {
        let src = PathBuf::from(
            std::env::var("QF_CATALOG_SRC")
                .expect("QF_CATALOG_SRC: a checkout of the catalog source"),
        );
        let src_commit = std::env::var("QF_CATALOG_COMMIT").unwrap_or_else(|_| "unknown".into());
        let out_dir = std::env::var("QF_CURATOR_OUT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| curator_dir());

        let source = read_json(&src.join("catalog.json"));
        let source_key = source_catalog_signer(&source);
        // A fresh key every run, held only in memory.
        let signer = PrivateKeySigner::random();
        let addr = signer.address();
        assert_ne!(
            Some(addr),
            orbit_mcp::packages::catalog::BUILTIN_CURATOR_PINS
                .iter()
                .find_map(|(_, a)| a.parse::<Address>().ok())
        );

        // Replace the generated tree wholesale; serve.py, README.md and the
        // billing templates are hand-written and kept.
        for generated in ["packages", "variants", "legacy", "catalogs"] {
            let _ = std::fs::remove_dir_all(out_dir.join(generated));
        }
        let mut out = Out {
            dir: out_dir.clone(),
            provenance: Vec::new(),
        };

        let mut entries: Vec<Value> = Vec::new();
        let mut hl: Option<(Value, String, String)> = None; // (latest manifest, version, dest)
        let mut hl_versions: Vec<(String, String, String)> = Vec::new();
        let mut usdc_route: Option<Value> = None;

        // QF_PIN="id=version,…" takes exactly those packages at those
        // published versions and leaves out every other package, so a refresh
        // can move one package without moving the rest of the suite. A pinned
        // version may be deprecated upstream; this test catalog serves it as
        // active. Without QF_PIN: every package at its published latest.
        let pins: BTreeMap<String, String> = std::env::var("QF_PIN")
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                let (id, v) = s
                    .trim()
                    .split_once('=')
                    .expect("QF_PIN entries are id=version");
                (id.to_string(), v.to_string())
            })
            .collect();
        for id in pins.keys() {
            assert!(
                source["packages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|e| e["package_id"].as_str() == Some(id)),
                "QF_PIN names {id}, which the published catalog does not list"
            );
        }

        for e in source["packages"].as_array().unwrap() {
            let id = e["package_id"].as_str().unwrap();
            let latest = match pins.get(id) {
                Some(v) => v.as_str(),
                None if !pins.is_empty() => continue,
                None => e["latest"].as_str().unwrap(),
            };
            let ver = e["versions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["version"].as_str() == Some(latest))
                .unwrap_or_else(|| panic!("the published catalog has no {id} {latest}"));
            if !pins.contains_key(id) {
                assert_eq!(ver["status"].as_str(), Some("active"), "{id} {latest}");
            }
            let rel = ver["manifest_url"].as_str().unwrap();
            let (v, sha) = published(&src, rel, ver["manifest_sha256"].as_str(), source_key);
            // The published route that prices HyperEVM USDC, to derive the
            // 0.1.5 draft's requirement from signed bytes, not invent it.
            if let Some(reqs) =
                get_path(&v, "chains/999/runtime_requirements").and_then(Value::as_array)
            {
                for r in reqs {
                    if r["type"] == "feed_route" && r["set"]["args"][0] == json!(HYPEREVM_USDC) {
                        usdc_route.get_or_insert_with(|| r.clone());
                    }
                }
            }
            let dest = format!("packages/{id}/{latest}/manifest.json");
            let content_hash = orbit_mcp::packages::raw_manifest_content_hash(&v).unwrap();
            let out_sha = resign(
                &mut out,
                &signer,
                v.clone(),
                &dest,
                json!({
                    "kind": "published",
                    "package_id": id, "version": latest,
                    "source": rel, "source_sha256": sha,
                    "source_content_hash": content_hash,
                    "source_curator_pubkey": format!("{source_key:#x}"),
                }),
            );
            if id == "dialectic/hyperliquid-perps" {
                hl_versions.push((latest.to_string(), dest.clone(), out_sha));
                hl = Some((v, latest.to_string(), dest));
                continue; // the entry is written after the drafts are known
            }
            entries.push(entry(id, latest, &[(latest.to_string(), dest, out_sha)]));
        }

        // Hyperliquid 0.1.5: published if the catalog has it, else the held
        // Studio draft rebuilt from 0.1.4 plus its recorded delta.
        let (hl_base, hl_ver, hl_dest) = hl.expect("the published catalog lists hyperliquid-perps");
        let semver =
            |s: &str| -> Vec<u64> { s.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
        let (v015, dest015) = if semver(&hl_ver) >= semver("0.1.5") {
            (hl_base.clone(), hl_dest.clone())
        } else {
            let route = usdc_route.expect("a published HyperEVM USDC feed route to copy");
            let delta = json!([
                {"path": "version", "value": "0.1.5", "base": hl_ver},
                {"path": "chains/999/core_quote",
                 "value": {"core_token": 0, "price_reference": HYPEREVM_USDC, "evm_decimals": 6},
                 "base": null},
                {"path": "chains/999/runtime_requirements", "value": [route], "base":
                    get_path(&hl_base, "chains/999/runtime_requirements").cloned().unwrap_or(json!([]))},
            ]);
            let mut v = hl_base.clone();
            for d in delta.as_array().unwrap() {
                set_path(
                    &mut v,
                    d["path"].as_str().unwrap(),
                    Some(d["value"].clone()),
                );
            }
            let dest = "packages/dialectic/hyperliquid-perps/0.1.5/manifest.json".to_string();
            let sha = resign(
                &mut out,
                &signer,
                v.clone(),
                &dest,
                json!({
                    "kind": "derived_draft",
                    "package_id": "dialectic/hyperliquid-perps", "version": "0.1.5",
                    "base_file": hl_dest, "delta": delta,
                    "why": "0.1.5 is held in Studio until after the v0.1.1 tag (012-decisions Q10). \
                            Delta per the 0.1.5 readiness review; the feed route \
                            is copied from the published starter-kit's HyperEVM USDC route.",
                }),
            );
            hl_versions.push(("0.1.5".into(), dest.clone(), sha));
            (v, dest)
        };
        let latest015 = hl_versions.last().unwrap().0.clone();
        entries.push(entry(
            "dialectic/hyperliquid-perps",
            &latest015,
            &hl_versions,
        ));

        // Hyperliquid 0.1.6 drafts.
        let block = json!({"kinds": ["tp", "sl"], "reduce_only": true,
                           "grouping": "positionTpsl", "market_slippage_bps": 500});
        let mut limit = block.clone();
        limit.as_object_mut().unwrap().remove("market_slippage_bps");
        let mut negative = block.clone();
        negative["reduce_only"] = json!(false);
        let mut variant_catalogs: Vec<(String, (String, String, String))> = Vec::new();
        for (name, po) in [
            ("market", block),
            ("limit", limit),
            ("negative-reduce-only-false", negative),
        ] {
            let delta = json!([
                {"path": "version", "value": "0.1.6", "base": v015["version"]},
                {"path": "chains/999/protective_orders", "value": po, "base": null},
            ]);
            let mut v = v015.clone();
            for d in delta.as_array().unwrap() {
                set_path(
                    &mut v,
                    d["path"].as_str().unwrap(),
                    Some(d["value"].clone()),
                );
            }
            let dest = format!("variants/hyperliquid-perps/0.1.6-{name}/manifest.json");
            let sha = resign(
                &mut out,
                &signer,
                v,
                &dest,
                json!({
                    "kind": "derived_draft",
                    "package_id": "dialectic/hyperliquid-perps", "version": "0.1.6",
                    "variant": name, "base_file": dest015, "delta": delta,
                    "why": "The 0.1.6 schema draft; \
                            market_slippage_bps 500 is the schema's fixture placeholder, \
                            not a curator number.",
                }),
            );
            variant_catalogs.push((format!("hl016-{name}"), ("0.1.6".into(), dest, sha)));
        }

        // The pair the two-chain onboarding e2e composes (published 0.6.1,
        // under the retired key; vendored copies in tests/fixtures/vendored).
        for p in ["eth-yield", "usd-yield"] {
            let rel = format!("packages/dialectic/{p}/0.6.1/manifest.json");
            let (v, sha) = published(&src, &rel, None, source_key);
            let content_hash = orbit_mcp::packages::raw_manifest_content_hash(&v).unwrap();
            let old_key = v["curator"]["pubkey"].clone();
            resign(
                &mut out,
                &signer,
                v,
                &format!("legacy/dialectic-{p}-0.6.1.manifest.json"),
                json!({
                    "kind": "published",
                    "package_id": format!("dialectic/{p}"), "version": "0.6.1",
                    "source": rel, "source_sha256": sha,
                    "source_content_hash": content_hash,
                    "source_curator_pubkey": old_key,
                }),
            );
        }

        // Signed catalogs: the default (Hyperliquid latest 0.1.5) and one per
        // 0.1.6 draft. Tiers and the facts contract are the published ones.
        let mut catalogs = vec![("default".to_string(), entries.clone())];
        for (name, v016) in &variant_catalogs {
            let mut es = entries.clone();
            let hl_entry = es
                .iter_mut()
                .find(|e| e["package_id"] == "dialectic/hyperliquid-perps")
                .unwrap();
            let mut vs = hl_versions.clone();
            vs.push(v016.clone());
            *hl_entry = entry("dialectic/hyperliquid-perps", "0.1.6", &vs);
            catalogs.push((name.clone(), es));
        }
        for (name, es) in catalogs {
            let mut c = source.clone();
            c["packages"] = json!(es);
            sign_catalog(&mut c, &signer);
            out.write(&format!("catalogs/{name}.json"), &pretty(&c));
        }

        out.write(
            "test-curator.json",
            &pretty(&json!({
                "curator_id": "dialectic",
                "address": format!("{addr:#x}"),
                "use": "TEST ONLY. Pin under [packages.trusted_curators] in a disposable config. \
                        The private key was never written down; re-run scripts/resign-fixtures.sh \
                        to re-sign.",
            })),
        );
        out.write(
            "PROVENANCE.json",
            &pretty(&json!({
                "source_repo": "Dialectic's catalog source",
                "source_commit": src_commit,
                "source_catalog_generated_at": source["generated_at"],
                "source_curator_pubkey": format!("{source_key:#x}"),
                "test_curator": format!("{addr:#x}"),
                "changed_in_published_files": ["curator/pubkey", "verification/manifest_sig"],
                "files": out.provenance,
            })),
        );
        println!(
            "fixture curator regenerated under {} as {addr:#x}",
            out_dir.display()
        );
    }

    // ─────────── per-run acceptance catalog ───────────

    /// What the per-run catalog's error-declaring package says, on every chain it serves: the
    /// standard ERC-4626 / ERC-20 errors the package's vaults and tokens revert with, in the fixture
    /// curator's words.
    const DECLARED_BY: &str = "dialectic/usd-yield";
    fn declared_errors() -> Value {
        json!([
            {"signature": "ERC4626ExceededMaxRedeem(address,uint256,uint256)",
             "description": "you asked to take out more shares than this vault holds for you"},
            {"signature": "ERC4626ExceededMaxWithdraw(address,uint256,uint256)",
             "description": "you asked to take out more than this vault lets you withdraw now"},
            {"signature": "ERC4626ExceededMaxDeposit(address,uint256,uint256)",
             "description": "this vault is not taking that much right now"},
            {"signature": "ERC20InsufficientBalance(address,uint256,uint256)",
             "description": "the Safe does not hold enough of this token"},
        ])
    }

    /// The scratch dir's key directory. A distinctive name so .gitignore can
    /// name it (with `*.key`) even if a scratch dir lands in a checkout.
    const KEY_DIR: &str = "acceptance-fixture-keys";
    /// Written on the first run; a non-empty dir without it is refused, so the
    /// mint step never deletes or writes into a folder that is not its own.
    const RUN_MARKER: &str = ".orbit-acceptance-fixtures";

    /// The key for `name` in the scratch dir: read when a previous run left
    /// one (so the config pin survives a refresh of the feed rows), else
    /// minted and written owner-only. Never anywhere else. Unix only: the
    /// owner-only modes are the protection.
    #[cfg(unix)]
    fn scratch_key(keys: &Path, name: &str) -> PrivateKeySigner {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let path = keys.join(format!("{name}.key"));
        let mode = |p: &Path| {
            std::fs::symlink_metadata(p)
                .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
                .permissions()
                .mode()
        };
        if path.exists() {
            // A reused key must still be owner-only, file and directory, and
            // a real file (not a link to somewhere else).
            assert!(
                std::fs::symlink_metadata(&path)
                    .unwrap()
                    .file_type()
                    .is_file(),
                "{} is not a regular file; refusing to reuse it",
                path.display()
            );
            let (f, d) = (mode(&path) & 0o777, mode(keys) & 0o777);
            assert!(
                f & 0o077 == 0 && d & 0o077 == 0,
                "refusing to reuse {}: file mode {f:o} (want 600), dir mode {d:o} (want 700). \
                 Delete the scratch dir and mint again.",
                path.display()
            );
            let hex = std::fs::read_to_string(&path).unwrap();
            return hex
                .trim()
                .parse()
                .expect("a scratch key from an earlier run");
        }
        let signer = PrivateKeySigner::random();
        std::fs::create_dir_all(keys).unwrap();
        std::fs::set_permissions(keys, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(
            &mut f,
            format!("0x{}\n", alloy::hex::encode(signer.to_bytes())).as_bytes(),
        )
        .unwrap();
        signer
    }

    #[cfg(not(unix))]
    fn scratch_key(_keys: &Path, _name: &str) -> PrivateKeySigner {
        panic!("the acceptance catalog keeps its keys owner-only; run it on unix");
    }

    /// `p` with symlinks resolved, also when it does not exist yet: the
    /// nearest existing ancestor canonicalised, plus the rest.
    fn resolved(p: &Path) -> PathBuf {
        let mut existing = p.to_path_buf();
        let mut rest = Vec::new();
        while !existing.exists() {
            rest.push(existing.file_name().expect("an absolute path").to_owned());
            existing = existing.parent().expect("an absolute path").to_path_buf();
        }
        let mut real = std::fs::canonicalize(&existing).unwrap();
        for c in rest.into_iter().rev() {
            assert!(c != ".." && c != ".", "QF_ACCEPT_OUT must be a plain path");
            real.push(c);
        }
        real
    }

    /// The scratch dir must be a throwaway, checked before anything is
    /// created: absolute; not in any git checkout (so the keys can never be
    /// committed); not $HOME or one of its ancestors; not inside a real Orbit
    /// or Claude home (`~/.orbit`, `~/.config/orbit`, `$XDG_CONFIG_HOME/orbit`,
    /// `~/.claude*`); and either new, empty, or a previous run's own dir.
    fn checked_scratch(out: &Path) {
        assert!(out.is_absolute(), "QF_ACCEPT_OUT must be absolute");
        let real = resolved(out);
        let mut probe = real.clone();
        while !probe.exists() {
            probe = probe.parent().unwrap().to_path_buf();
        }
        let git = std::process::Command::new("git")
            .arg("-C")
            .arg(&probe)
            .args(["rev-parse", "--show-toplevel"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()
            .expect("git runs (needed to prove the scratch dir is in no checkout)");
        assert!(
            !git.status.success(),
            "QF_ACCEPT_OUT is inside the git checkout {}; the scratch keys would be committable",
            String::from_utf8_lossy(&git.stdout).trim()
        );
        let home = std::env::var_os("HOME").map(|h| resolved(Path::new(&h)));
        let mut private: Vec<PathBuf> = Vec::new();
        if let Some(home) = &home {
            assert!(
                !home.starts_with(&real),
                "QF_ACCEPT_OUT is $HOME or one of its ancestors"
            );
            for p in [".orbit", ".config/orbit", ".claude", ".claude.json"] {
                private.push(resolved(&home.join(p)));
            }
        }
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
            private.push(resolved(&Path::new(&xdg).join("orbit")));
        }
        for p in &private {
            assert!(
                !real.starts_with(p),
                "QF_ACCEPT_OUT is inside {}",
                p.display()
            );
        }
        if real.exists() {
            let empty = std::fs::read_dir(&real).unwrap().next().is_none();
            assert!(
                empty || real.join(RUN_MARKER).is_file(),
                "QF_ACCEPT_OUT {} is not empty and is not an earlier acceptance-fixtures \
                 run's dir; refusing to write (or delete curator/) there",
                real.display()
            );
        }
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(
            real.join(RUN_MARKER),
            "orbit acceptance-fixtures scratch dir (TEST ONLY; delete after the run)\n",
        )
        .unwrap();
    }

    fn sign_feed_row(v: &mut Value, domain: &str, signer: &PrivateKeySigner) {
        let jcs = orbit_mcp::feed::canonical(v).expect("canonical feed row");
        let sig = signer
            .sign_message_sync(format!("{domain}\n{jcs}").as_bytes())
            .expect("sign");
        v["signature"] = json!(format!("0x{}", alloy::hex::encode(sig.as_bytes())));
    }

    /// Run by `scripts/acceptance-fixtures.sh`, once per run. Reads the committed fixture tree, never
    /// the published catalog, and writes a servable copy under `$QF_ACCEPT_OUT/curator` in which:
    /// - every manifest and catalog names the loopback fixture as its curator (`curator.url`) and feed
    ///   (`feed.endpoint`), and is re-signed by an ephemeral curator key minted in
    ///   `$QF_ACCEPT_OUT/acceptance-fixture-keys`;
    /// - `feed.signer_pubkey` is an ephemeral feed key, and `feed/` holds the rows it signed (risk
    ///   normal) for every position of every feed-bearing package, which serve.py serves at /v1/feed
    ///   and /v1/status;
    /// - USD Yield declares the errors in [`declared_errors`];
    /// - Hyperliquid perps 0.1.5 (default) and the 0.1.6 drafts (`hl016-*`) are kept, and serve.py's
    ///   billing states are served.
    ///
    /// `$QF_ACCEPT_OUT/config-snippet.toml` is the scratch config's pin. The keys never leave
    /// `$QF_ACCEPT_OUT`; nothing is written to the repo.
    #[test]
    #[ignore = "per-run acceptance catalog; run scripts/acceptance-fixtures.sh"]
    fn mint_acceptance_catalog() {
        let out =
            PathBuf::from(std::env::var("QF_ACCEPT_OUT").expect("QF_ACCEPT_OUT: a scratch dir"));
        checked_scratch(&out);
        let port: u16 = std::env::var("QF_ACCEPT_PORT")
            .unwrap_or_else(|_| "18481".into())
            .parse()
            .expect("QF_ACCEPT_PORT is a port");
        let base = format!("http://127.0.0.1:{port}");
        let ttl_s: u64 = std::env::var("QF_ACCEPT_FEED_TTL_S")
            .unwrap_or_else(|_| "86400".into())
            .parse()
            .unwrap();

        let curator = scratch_key(&out.join(KEY_DIR), "curator");
        let feed = scratch_key(&out.join(KEY_DIR), "feed");
        let builtin: Vec<Address> = orbit_mcp::packages::catalog::BUILTIN_CURATOR_PINS
            .iter()
            .filter_map(|(_, a)| a.parse().ok())
            .collect();
        assert!(!builtin.contains(&curator.address()) && !builtin.contains(&feed.address()));

        let tree = out.join("curator");
        let _ = std::fs::remove_dir_all(&tree);
        let src = curator_dir();
        let now = chrono::Utc::now();
        let as_of = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

        // Manifests: every file the committed fixture lists.
        let mut sha_by_url: BTreeMap<String, String> = BTreeMap::new();
        let mut feeds: BTreeMap<String, (Vec<Value>, Vec<Value>)> = BTreeMap::new();
        let mut declared_in = Vec::new();
        for f in provenance()["files"].as_array().unwrap() {
            let rel = f["file"].as_str().unwrap();
            let mut v = read_json(&src.join(rel));
            v["curator"]["url"] = json!(base);
            let pkg = v["package_id"].as_str().unwrap().to_string();
            let chains: Vec<String> = v["chains"].as_object().unwrap().keys().cloned().collect();
            for chain in chains {
                let sec = &mut v["chains"][&chain];
                if sec.get("feed").is_some_and(|f| !f.is_null()) {
                    sec["feed"]["endpoint"] = json!(base);
                    sec["feed"]["signer_pubkey"] = json!(format!("{:#x}", feed.address()));
                }
                if pkg == DECLARED_BY && !rel.starts_with("legacy/") {
                    sec["errors"] = declared_errors();
                    let ver = v["version"].as_str().unwrap_or("?").to_string();
                    declared_in.push(format!("{pkg} {ver} chain {chain}"));
                }
            }
            sign_manifest(&mut v, &curator);
            if !rel.contains("negative") {
                orbit_mcp::packages::verify_manifest(&v)
                    .unwrap_or_else(|e| panic!("{rel} does not verify after the re-sign: {e}"));
            }
            let body = pretty(&v);
            let p = tree.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, &body).unwrap();
            sha_by_url.insert(rel.to_string(), sha256_hex(body.as_bytes()));
            // Feed rows for the current (non-legacy, non-draft) packages.
            if rel.starts_with("packages/") {
                for (chain, sec) in v["chains"].as_object().unwrap() {
                    if sec.get("feed").is_none_or(Value::is_null) {
                        continue;
                    }
                    let chain_id: u64 = chain.parse().unwrap();
                    let (rows, states) = feeds.entry(pkg.clone()).or_default();
                    for pos in sec["positions"].as_array().into_iter().flatten() {
                        let Some(pid) = pos["positionId"].as_str() else {
                            continue;
                        };
                        let mut row = json!({
                            "schema_version": "1", "position_id": pid, "chain_id": chain_id,
                            "as_of": as_of, "fresh": true, "ttl_s": ttl_s, "risk_status": "normal",
                        });
                        sign_feed_row(&mut row, orbit_mcp::feed::DOMAIN_POSITION, &feed);
                        rows.push(row);
                        let mut st = json!({
                            "schema_version": "1", "position_id": pid, "chain_id": chain_id,
                            "risk_status": "normal",
                        });
                        sign_feed_row(&mut st, orbit_mcp::feed::DOMAIN_STATUS, &feed);
                        states.push(st);
                    }
                }
            }
        }
        assert!(
            !declared_in.is_empty(),
            "{DECLARED_BY} is not in the fixture"
        );
        assert!(
            feeds.contains_key("dialectic/usd-yield"),
            "no feed rows for USD Yield"
        );

        // Catalogs: same entries, the re-signed bytes' hashes, the loopback
        // curator, the ephemeral key.
        let mut catalogs = Vec::new();
        for entry in std::fs::read_dir(src.join("catalogs")).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let mut c = read_json(&entry.path());
            c["curator"]["url"] = json!(base);
            for p in c["packages"].as_array_mut().unwrap() {
                for ver in p["versions"].as_array_mut().unwrap() {
                    let url = ver["manifest_url"].as_str().unwrap().to_string();
                    ver["manifest_sha256"] = json!(
                        sha_by_url
                            .get(&url)
                            .unwrap_or_else(|| panic!("{name}: {url} was not re-signed"))
                    );
                }
            }
            sign_catalog(&mut c, &curator);
            let p = tree.join("catalogs").join(&name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, pretty(&c)).unwrap();
            catalogs.push(name);
        }
        catalogs.sort();

        // Feed rows, one file per package, read by serve.py.
        for (pkg, (rows, states)) in &feeds {
            let p = tree
                .join("feed")
                .join(format!("{}.json", pkg.replace('/', "__")));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(
                &p,
                pretty(&json!({"positions": rows, "status_states": states})),
            )
            .unwrap();
        }

        std::fs::write(
            tree.join("test-curator.json"),
            pretty(&json!({
                "curator_id": "dialectic",
                "address": format!("{:#x}", curator.address()),
                "feed_signer": format!("{:#x}", feed.address()),
                "url": base,
                "use": "TEST ONLY, this acceptance run only. Pin in the scratch HOME's config.",
            })),
        )
        .unwrap();
        std::fs::write(
            out.join("config-snippet.toml"),
            format!(
                "# acceptance-fixtures run: pin in the SCRATCH config only.\n\
                 [packages]\ncatalog_url = \"{base}/v1/catalog\"\n\n\
                 [packages.trusted_curators]\ndialectic = \"{:#x}\"\n",
                curator.address()
            ),
        )
        .unwrap();
        println!("acceptance catalog under {}", tree.display());
        println!("  curator  {:#x} at {base}", curator.address());
        println!(
            "  feed     {:#x}, {} package(s), as_of {as_of}, ttl {ttl_s}s",
            feed.address(),
            feeds.len()
        );
        println!("  catalogs {}", catalogs.join(", "));
        println!("  errors   {}", declared_in.join("; "));
    }
}

// ───────────────────── checks on the committed fixtures ───────────────────

fn provenance() -> Value {
    read_json(&curator_dir().join("PROVENANCE.json"))
}

fn fixture(rel: &str) -> Value {
    read_json(&curator_dir().join(rel))
}

/// Every fixture manifest verifies through the product's own check, under the
/// test key and only the test key.
#[test]
fn every_fixture_manifest_verifies_under_the_test_curator() {
    let key = test_curator();
    let files = provenance()["files"].as_array().unwrap().clone();
    assert!(files.len() >= 10, "the fixture curator lost packages");
    for f in &files {
        let rel = f["file"].as_str().unwrap();
        let bytes = std::fs::read(curator_dir().join(rel)).unwrap();
        assert_eq!(
            sha256_hex(&bytes),
            f["sha256"].as_str().unwrap(),
            "{rel} changed by hand"
        );
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        // The 0.1.6 drafts are judged by the field-aware check below.
        if rel.starts_with("variants/") {
            continue;
        }
        let m = orbit_mcp::packages::verify_manifest(&v).unwrap_or_else(|e| panic!("{rel}: {e}"));
        assert_eq!(m.curator.pubkey, key, "{rel}");
    }
}

/// Drift: a published fixture differs from the bytes the curator published
/// in exactly the two re-signed fields; a derived draft differs from its
/// published base in exactly its recorded delta.
#[test]
fn fixtures_differ_from_the_published_bytes_only_where_recorded() {
    let prov = provenance();
    let files = prov["files"].as_array().unwrap();
    let by_file: BTreeMap<&str, &Value> = files
        .iter()
        .map(|f| (f["file"].as_str().unwrap(), f))
        .collect();
    let mut checked = 0;
    for f in files {
        let rel = f["file"].as_str().unwrap();
        let mut v = fixture(rel);
        let mut base: &Value = f;
        // Walk derived drafts back to their published base.
        while base["kind"] == "derived_draft" {
            for d in base["delta"].as_array().unwrap() {
                let path = d["path"].as_str().unwrap();
                assert_eq!(get_path(&v, path), Some(&d["value"]), "{rel}: {path}");
                let back = (!d["base"].is_null()).then(|| d["base"].clone());
                set_path(&mut v, path, back);
            }
            base = by_file[base["base_file"].as_str().unwrap()];
        }
        assert_eq!(base["kind"], "published", "{rel}");
        v["curator"]["pubkey"] = base["source_curator_pubkey"].clone();
        assert_eq!(
            orbit_mcp::packages::raw_manifest_content_hash(&v).as_deref(),
            base["source_content_hash"].as_str(),
            "{rel} drifted from {} beyond the recorded changes",
            base["source"]
        );
        checked += 1;
    }
    assert_eq!(checked, files.len());
}

/// `verify_manifest` on the signed 0.1.6 drafts; the negative draft's refusal is unconditional.
#[test]
fn the_hyperliquid_016_drafts_against_todays_verify_manifest() {
    let market = fixture("variants/hyperliquid-perps/0.1.6-market/manifest.json");
    let limit = fixture("variants/hyperliquid-perps/0.1.6-limit/manifest.json");
    let negative =
        fixture("variants/hyperliquid-perps/0.1.6-negative-reduce-only-false/manifest.json");
    for (name, v) in [("market", &market), ("limit", &limit)] {
        let m = orbit_mcp::packages::verify_manifest(v).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(m.curator.pubkey, test_curator());
        assert_eq!(m.version, "0.1.6");
    }
    let err = orbit_mcp::packages::verify_manifest(&negative)
        .expect_err("reduce_only false must refuse the manifest")
        .to_string();
    assert!(err.contains("reduce_only"), "{err}");
}

/// What protect_position reads from the 0.1.6 drafts, through the same functions it calls: the
/// declaration over the Safe's packages (`declared_protective_orders`), the covered markets, and the
/// order it builds (`ProtectiveOrder::guarding`). Market: a stop at market within the curator's 500
/// bps. Limit: a limit at the trigger, no invented slippage. Negative: refused at verification, and
/// refused again by the declaration even if a caller skipped verification.
#[test]
fn lane_s_reads_the_016_drafts_as_intended() {
    use orbit_mcp::hl_exchange::{PositionToGuard, ProtectiveOrder, WireDecimal};
    use orbit_mcp::packages::{ProtectiveKind, declared_protective_orders, protective_markets};
    let read = |rel: &str| orbit_mcp::packages::verify_manifest(&fixture(rel)).unwrap();
    let market = read("variants/hyperliquid-perps/0.1.6-market/manifest.json");
    let limit = read("variants/hyperliquid-perps/0.1.6-limit/manifest.json");
    // A HYPE long (asset 159 in the package's prototypes).
    let position = PositionToGuard::from_signed_size(159, "2.5", 2).unwrap();
    let trigger = WireDecimal::parse("38").unwrap();
    for (name, m, slippage) in [("market", &market, Some(500)), ("limit", &limit, None)] {
        assert_eq!(protective_markets(m, 999), vec![0, 1, 159], "{name}");
        let declared = declared_protective_orders([m], 999)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .unwrap_or_else(|| panic!("{name}: no declaration"));
        assert!(declared.reduce_only, "{name}");
        assert_eq!(declared.market_slippage_bps, slippage, "{name}");
        assert!(declared.allows(ProtectiveKind::StopLoss), "{name}");
        assert!(declared.allows(ProtectiveKind::TakeProfit), "{name}");
        let order = ProtectiveOrder::guarding(
            &position,
            ProtectiveKind::StopLoss,
            trigger.clone(),
            declared.market_slippage_bps,
        )
        .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(!order.is_buy(), "{name}: a long's stop sells");
        assert_eq!(order.trigger_price().as_str(), "38", "{name}");
        match slippage {
            Some(_) => {
                let worst = order
                    .worst_price()
                    .expect("a market stop has a worst price");
                assert!(
                    worst.as_str().parse::<f64>().unwrap() < 38.0,
                    "{name}: {worst:?}"
                );
            }
            None => assert!(
                order.worst_price().is_none(),
                "{name}: a limit stop at the trigger"
            ),
        }
    }
    // The negative draft, parsed without verification: the declaration
    // still refuses it, so no order can be built from it.
    let unverified: orbit_mcp::packages::PackageManifest = serde_json::from_value(fixture(
        "variants/hyperliquid-perps/0.1.6-negative-reduce-only-false/manifest.json",
    ))
    .unwrap();
    assert_eq!(
        declared_protective_orders([&unverified], 999),
        Err("protective_orders_invalid")
    );
}

// ───────────── the test key never reaches a release build (guards) ─────────

/// The shipped pins are exactly the committed list: the test curator is not
/// one of them, and no release build trusts it by default.
#[test]
fn the_release_trust_set_is_the_committed_pin_and_not_the_test_curator() {
    let pins = orbit_mcp::packages::catalog::BUILTIN_CURATOR_PINS;
    assert_eq!(
        pins,
        &[("dialectic", "0xb9ff46b9f0060fb8d6f8d1eae15cdc4560f35175")],
        "the shipped curator pins changed; update this guard in the same commit as the rotation"
    );
    let test = format!("{:#x}", test_curator());
    assert!(pins.iter().all(|(_, a)| !a.eq_ignore_ascii_case(&test)));
}

/// The test address lives only under `tests/`. A copy in src/, skills/,
/// docs/, packaging/ or a shipped template would be a path to trusting it.
#[test]
fn the_test_curator_address_appears_nowhere_outside_tests() {
    let needle = format!("{:#x}", test_curator()).to_lowercase();
    let short = needle.trim_start_matches("0x").to_string();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut hits = Vec::new();
    fn walk(dir: &Path, needle: &str, hits: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name();
            if name == "node_modules" || name == "target" || name == ".git" {
                continue;
            }
            if p.is_dir() {
                walk(&p, needle, hits);
            } else if let Ok(s) = std::fs::read_to_string(&p)
                && s.to_lowercase().contains(needle)
            {
                hits.push(p);
            }
        }
    }
    for top in [
        "src",
        ".github",
        "examples",
        "skills",
        "docs",
        "packaging",
        "scripts",
        "build.rs",
        "example.config.toml",
        "Cargo.toml",
    ] {
        let p = root.join(top);
        if p.is_file() {
            if std::fs::read_to_string(&p)
                .unwrap()
                .to_lowercase()
                .contains(&short)
            {
                hits.push(p);
            }
        } else {
            walk(&p, &short, &mut hits);
        }
    }
    assert!(
        hits.is_empty(),
        "the test curator address leaked outside tests/: {hits:?}"
    );
}

// ─────────────── serve.py, read through the product's own code ──────────────

struct Served {
    child: std::process::Child,
    url: String,
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn serve(args: &[&str]) -> Served {
    use std::io::BufRead;
    let mut child = std::process::Command::new("python3")
        .arg(curator_dir().join("serve.py"))
        .args(["--port", "0"])
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .expect("python3 runs the fixture curator");
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    // First line: "fixture curator listening on http://127.0.0.1:PORT"
    let url = line
        .split_whitespace()
        .last()
        .expect("serve.py prints its URL")
        .to_string();
    assert!(url.starts_with("http://127.0.0.1:"), "{line}");
    Served { child, url }
}

fn trusted(addr: Address) -> BTreeMap<String, Address> {
    BTreeMap::from([("dialectic".to_string(), addr)])
}

#[tokio::test]
async fn the_served_catalog_verifies_with_the_test_pin_and_only_with_it() {
    let s = serve(&[]);
    let url = format!("{}/v1/catalog", s.url);
    let cat = orbit_mcp::packages::catalog::fetch_catalog(&url, &trusted(test_curator()))
        .await
        .expect("the fixture catalog verifies under the test pin");
    assert!(cat.rejected.is_empty(), "{:?}", cat.rejected);
    assert!(cat.unpinned.is_empty(), "{:?}", cat.unpinned);
    let ids: Vec<&str> = cat.packages.iter().map(|m| m.package_id.as_str()).collect();
    for want in [
        "dialectic/borrow",
        "dialectic/usd-yield",
        "dialectic/eth-yield",
        "dialectic/tokenized-stocks",
        "dialectic/hyperliquid-perps",
        "dialectic/gas-top-up",
        "dialectic/basic-ops-subscribe",
    ] {
        assert!(ids.contains(&want), "{want} missing from {ids:?}");
    }
    let hl = cat
        .packages
        .iter()
        .find(|m| m.package_id == "dialectic/hyperliquid-perps")
        .unwrap();
    assert_eq!(hl.version, "0.1.5");
    // The shipped default (no config pin) must refuse the whole catalog.
    let refused = orbit_mcp::packages::catalog::fetch_catalog(&url, &BTreeMap::new()).await;
    // Refused for the trust reason, not for any error.
    assert!(
        matches!(
            refused,
            Err(orbit_mcp::Error::CatalogUnverified { .. }
                | orbit_mcp::Error::CatalogUnpinned { .. })
        ),
        "a release default did not refuse the fixture curator on trust: {:?}",
        refused.as_ref().err()
    );
}

#[tokio::test]
async fn the_016_catalog_serves_the_draft_as_latest() {
    let s = serve(&["--catalog", "hl016-market"]);
    let url = format!("{}/v1/catalog", s.url);
    let cat = orbit_mcp::packages::catalog::fetch_catalog(&url, &trusted(test_curator()))
        .await
        .unwrap();
    assert!(cat.rejected.is_empty(), "{:?}", cat.rejected);
    let hl = cat
        .packages
        .iter()
        .find(|m| m.package_id == "dialectic/hyperliquid-perps")
        .unwrap();
    assert_eq!(hl.version, "0.1.6");
}

/// Each billing state reads through the product's billing client and access
/// predicate the way a real curator answer would.
#[cfg(feature = "write")]
#[tokio::test]
async fn billing_states_read_through_the_product_predicate() {
    use serde_json::json;
    let safe: Address = "0x00000000000000000000000000000000000000a1"
        .parse()
        .unwrap();
    let s = serve(&["--safe", &format!("{safe:#x}")]);
    let http = reqwest::Client::new();
    let key = orbit_mcp::key_scope::ScopedKey::new("local-entitlement-test-only", &s.url);
    let set = |state: &'static str| {
        let http = http.clone();
        let url = format!("{}/__fixture/state", s.url);
        let body = json!({"state": state});
        async move {
            let r = http.post(url).json(&body).send().await.unwrap();
            assert!(r.status().is_success(), "{state}");
        }
    };
    use orbit_mcp::feed::billing::{BillingRead, fetch, paid_package_entitled};
    for (state, pro_access) in [
        ("current", true),
        ("renewal_due", true),
        ("grace", true),
        ("granted", true),
        ("lapsed", false),
        ("activating", false),
        ("basic_current", false),
        ("free", false),
    ] {
        set(state).await;
        match fetch(&http, &s.url, &key).await {
            BillingRead::Reported(picture) => assert_eq!(
                paid_package_entitled(&picture, safe, Some("pro")),
                pro_access,
                "{state}: {picture}"
            ),
            other => panic!("{state}: {other:?}"),
        }
    }
    // A wrong key is refused the way the real curator refuses it.
    let wrong = orbit_mcp::key_scope::ScopedKey::new("not-the-key", &s.url);
    assert!(matches!(
        fetch(&http, &s.url, &wrong).await,
        BillingRead::Refused { status: 401, .. }
    ));
}
