use orbit_mcp::compose::{self, CaliberDoc, CaliberPosition, SubscriberIdentity};
use std::path::{Path, PathBuf};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 2 && !(args.len() == 3 && args[2] == "--with-venues") {
        return Err(
            "usage: check_integration_candidate <production-tree> <candidate-tree> [--with-venues]"
                .into(),
        );
    }
    let production = Path::new(&args[0]).canonicalize()?;
    let candidate = Path::new(&args[1]).canonicalize()?;
    let raw = serde_json::from_str(include_str!(
        "../tests/fixtures/rc18-real-packages/basic-ops-subscribe-0.2.1.json"
    ))?;
    let manifest = orbit_mcp::packages::verify_manifest(&raw)?;
    let pin = orbit_mcp::packages::catalog::BUILTIN_CURATOR_PINS
        .iter()
        .find(|(id, _)| *id == manifest.curator.id)
        .ok_or("unknown curator")?
        .1;
    if manifest.curator.pubkey != pin.parse::<alloy::primitives::Address>()? {
        return Err("signed package curator does not match built-in pin".into());
    }
    let section = manifest.chain_section(8453).ok_or("Base section missing")?;
    let mut doc = CaliberDoc {
        chain_id: 8453,
        caliber_address: "0x9000000000000000000000000000000000000006".into(),
        package_config: section.config.clone(),
        positions: section
            .positions
            .iter()
            .map(|p| CaliberPosition {
                position_id: p.position_id.clone(),
                group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
                description: p.position_id.clone(),
                instruction_key: p.instruction_key.clone(),
                vars: p
                    .vars
                    .iter()
                    .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.into())))
                    .collect(),
                position_tokens: p.position_tokens.clone(),
                tags: p.tags.clone(),
                source: format!("package:{}", manifest.package_id),
                also_from: Vec::new(),
            })
            .collect(),
    };
    if args.len() == 3 {
        for raw in [
            include_str!("../tests/fixtures/rc18-real-packages/borrow-0.11.7.json"),
            include_str!("../tests/fixtures/rc18-real-packages/btc-yield-0.10.1.json"),
            include_str!("../tests/fixtures/rc18-real-packages/usd-yield-0.12.1.json"),
        ] {
            let venue = orbit_mcp::packages::verify_manifest(&serde_json::from_str(raw)?)?;
            if venue.curator.pubkey != manifest.curator.pubkey {
                return Err("venue curator does not match verified built-in pin".into());
            }
            let section = venue
                .chain_section(8453)
                .ok_or("venue Base section missing")?;
            for (key, value) in &section.config {
                if let Some(previous) = doc.package_config.insert(key.clone(), value.clone())
                    && previous != *value
                {
                    return Err(format!("conflicting package config: {key}").into());
                }
            }
            let positions = section
                .positions
                .iter()
                .map(|p| CaliberPosition {
                    position_id: p.position_id.clone(),
                    group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
                    description: p.position_id.clone(),
                    instruction_key: p.instruction_key.clone(),
                    vars: p
                        .vars
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.into())))
                        .collect(),
                    position_tokens: p.position_tokens.clone(),
                    tags: p.tags.clone(),
                    source: format!("package:{}", venue.package_id),
                    also_from: Vec::new(),
                })
                .collect();
            doc = compose::merge(&doc, positions, &Default::default(), true)?.0;
        }
    }
    let work = tempfile::tempdir()?;
    let mut results = Vec::new();
    for (name, sources) in [
        (
            "candidate-alone",
            vec![(candidate.clone(), "candidate".into())],
        ),
        (
            "production-first",
            vec![
                (production.clone(), "production".into()),
                (candidate.clone(), "candidate".into()),
            ],
        ),
        (
            "candidate-first",
            vec![
                (candidate, "candidate".into()),
                (production, "production".into()),
            ],
        ),
    ] {
        let merged = work.path().join(name);
        compose::transpile::merge_instruction_union(&merged, &sources)?;
        let yaml = compose::render_caliber_yaml(
            &doc,
            merged.to_str().ok_or("non-UTF8 path")?,
            &SubscriberIdentity::default(),
        )?;
        let (library, rootfile) = compose::transpile::transpile(
            merged.to_str().ok_or("non-UTF8 path")?,
            &yaml,
            &work.path().join(format!("{name}-output")),
        )
        .await?;
        let value: toml::Value = toml::from_str(&std::fs::read_to_string(rootfile)?)?;
        results.push(serde_json::json!({"case": name, "root": format!("{:?}", library.root()), "rootfile": value}));
    }
    for result in &results[1..] {
        assert_eq!(result["root"], results[0]["root"]);
        assert_eq!(result["rootfile"], results[0]["rootfile"]);
    }
    let output = serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "scope": "published signed Basic Ops rendering and transpilation; no RPC, installation or payment",
        "package_version": manifest.version,
        "integrations_ref": manifest.metadata.integrations_ref,
        "package_id": manifest.package_id,
        "positions": doc.positions.len(),
        "includes_venues": args.len() == 3,
        "cases": results,
    });
    let destination = PathBuf::from(if args.len() == 3 {
        "/tmp/makinax-rc18-basic021-all-venues-result.json"
    } else {
        "/tmp/makinax-rc18-basic021-result.json"
    });
    std::fs::write(&destination, serde_json::to_vec_pretty(&output)?)?;
    println!(
        "PASS: {} cases, {} positions, root {}; receipt {}",
        results.len(),
        doc.positions.len(),
        results[0]["root"],
        destination.display()
    );
    Ok(())
}
