//! Isolated local-catalog / real-remote-source acceptance; no installation or chain writes.
use alloy::signers::{SignerSync, local::PrivateKeySigner};
use orbit_mcp::{
    compose::{self, CaliberDoc, CaliberPosition, SubscriberIdentity},
    packages::{self, PackageManifest},
};
use std::{collections::BTreeMap, path::PathBuf, process::Command};
fn git(dir: &std::path::Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = Command::new("git").args(args).current_dir(dir).output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("fixture") {
        let output = PathBuf::from(&args[1]);
        if output.exists() {
            return Err("fixture directory must be new".into());
        }
        std::fs::create_dir_all(&output)?;
        let signer = PrivateKeySigner::random();
        let mut manifests = vec![];
        for file in &args[2..] {
            let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
            raw["curator"]["pubkey"] = serde_json::json!(signer.address().to_string());
            raw["verification"]["manifest_sig"] = serde_json::json!("");
            let message = format!(
                "{}\n{}",
                packages::DOMAIN_MANIFEST,
                packages::canonical_manifest(&raw).ok_or("canonicalization failed")?
            );
            raw["verification"]["manifest_sig"] = serde_json::json!(format!(
                "0x{}",
                alloy::hex::encode(signer.sign_message_sync(message.as_bytes())?.as_bytes())
            ));
            packages::verify_manifest(&raw)?;
            manifests.push(raw);
        }
        std::fs::write(
            output.join("catalog.json"),
            serde_json::to_vec_pretty(
                &serde_json::json!({"schema_version":"1","packages":manifests}),
            )?,
        )?;
        println!(
            "{}",
            serde_json::json!({"test_only":true,"pin":signer.address(),"catalog":output.join("catalog.json")})
        );
        return Ok(());
    }
    if args.len() != 3 {
        return Err(
            "expected local catalog URL, explicit fixture curator pin, new cache directory".into(),
        );
    }
    let url = reqwest::Url::parse(&args[0])?;
    if url.host_str() != Some("127.0.0.1") {
        return Err("local fixture catalog required".into());
    }
    let cache = PathBuf::from(&args[2]);
    if cache.exists() {
        return Err("fresh cache required".into());
    }
    std::fs::create_dir_all(&cache)?;
    let trust = BTreeMap::from([("dialectic".to_string(), args[1].parse()?)]);
    let catalog = packages::catalog::fetch_catalog(&args[0], &trust).await?;
    if !catalog.rejected.is_empty() || !catalog.unpinned.is_empty() {
        return Err(format!("catalog rejected/unpinned: {:?}", catalog.rejected).into());
    }
    let mut sources = BTreeMap::from([(
        compose::default_source(),
        compose::REVIEWED_INTEGRATIONS_REF.to_string(),
    )]);
    for p in &catalog.packages {
        if let Some(raw) = &p.metadata.integrations_ref {
            let r = packages::IntegrationsRef::parse(raw)?;
            if let Some(held) = sources.insert(r.source(), r.sha.clone())
                && held != r.sha
            {
                return Err("conflicting catalog pins".into());
            }
        }
    }
    let mut staged = vec![];
    let mut provenance = vec![];
    let default = compose::default_source();
    for source in std::iter::once(&default).chain(sources.keys().filter(|s| *s != &default)) {
        let sha = &sources[source];
        let dir = compose::transpile::ensure_integrations_for(&cache, source, sha)?;
        let head = git(&dir, &["rev-parse", "HEAD"])?;
        if &head != sha {
            return Err("checkout pin differs".into());
        }
        let origin = git(&dir, &["remote", "get-url", "origin"])?;
        if Some(origin.clone()) != compose::allowlisted_clone_url(source) {
            return Err("unexpected origin".into());
        }
        if !git(&dir, &["status", "--porcelain", "--untracked-files=all"])?.is_empty() {
            return Err("dirty source cache".into());
        }
        let files = git(&dir, &["ls-tree", "-r", "--name-only", "HEAD"])?;
        if source == "Meph1587/hypercore-integrations" && files.lines().count() != 6 {
            return Err("public source is not the minimal six-file tree".into());
        }
        let again = compose::transpile::ensure_integrations_for(&cache, source, sha)?;
        if git(&again, &["rev-parse", "HEAD"])? != head {
            return Err("repeat cache pin drift".into());
        }
        provenance.push(serde_json::json!({"source":source,"pin":head,"origin":origin,"tree":git(&dir,&["rev-parse","HEAD^{tree}"])?,"files":files.lines().count(),"repeat_fetch_same_head":true}));
        staged.push((dir, source.clone()));
    }
    let union = cache.join("union");
    compose::transpile::merge_instruction_union(&union, &staged)?;
    let unapproved = compose::transpile::ensure_integrations_for(
        &cache,
        "OtherOwner/hypercore-integrations",
        &"0".repeat(40),
    )
    .unwrap_err()
    .to_string();
    let missing = compose::transpile::ensure_integrations_for(
        &cache,
        "Meph1587/hypercore-integrations",
        &"0".repeat(40),
    )
    .unwrap_err()
    .to_string();
    let mut outputs = vec![];
    for (i, safe) in [
        "0x1111111111111111111111111111111111111111",
        "0x2222222222222222222222222222222222222222",
    ]
    .iter()
    .enumerate()
    {
        let mut positions = vec![];
        let mut config = BTreeMap::new();
        for p in &catalog.packages {
            if let Some(section) = p.chain_section(999) {
                config.extend(section.config.clone());
                for row in &section.positions {
                    positions.push(CaliberPosition {
                        position_id: row.position_id.clone(),
                        group_id: row.group_id.clone().unwrap_or_else(|| "0".into()),
                        description: row
                            .vars
                            .get("label")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&row.instruction_key)
                            .into(),
                        instruction_key: row.instruction_key.clone(),
                        vars: row
                            .vars
                            .iter()
                            .map(|(k, v)| {
                                (
                                    k.clone(),
                                    v.as_str()
                                        .map(str::to_string)
                                        .unwrap_or_else(|| v.to_string()),
                                )
                            })
                            .collect(),
                        position_tokens: row.position_tokens.clone(),
                        tags: row.tags.clone(),
                        source: p.package_id.clone(),
                        also_from: Vec::new(),
                    });
                }
            }
        }
        let doc = CaliberDoc {
            chain_id: 999,
            caliber_address: safe.to_string(),
            positions,
            package_config: config,
        };
        let yaml = compose::render_caliber_yaml(
            &doc,
            &union.to_string_lossy(),
            &SubscriberIdentity::default(),
        )?;
        let (lib, root) = compose::transpile::transpile(
            &union.to_string_lossy(),
            &yaml,
            &cache.join(format!("safe-{i}")),
        )
        .await?;
        let mut kinds = BTreeMap::new();
        for action in lib.iter() {
            *kinds.entry(format!("{:?}", action.kind)).or_insert(0usize) += 1;
        }
        outputs.push(serde_json::json!({"safe":safe,"rootfile":root,"root":format!("{:?}",lib.root()),"actions":kinds}));
    }
    let report = serde_json::json!({"test_only":true,"catalog_transport":"local HTTP, locally signed fixtures with independent explicit pin","publication_verified":false,"fresh_cache":true,"sources":provenance,"catalog_hashes":catalog.content_hashes,"packages":catalog.packages.iter().map(|p:&PackageManifest|serde_json::json!({"id":p.package_id,"source":p.metadata.integrations_ref,"hyperevm_positions":p.chain_section(999).map(|s|s.positions.len())})).collect::<Vec<_>>(),"unapproved_source_refusal":unapproved,"missing_pin_refusal":missing,"outputs":outputs});
    std::fs::write(
        cache.join("evidence.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
