//! Offline candidate compatibility probe. Does not install, trust, sign or send.
//! Args: unsigned manifest, local reviewed source directory, new output directory.
use orbit_mcp::compose::{CaliberDoc, CaliberPosition, SubscriberIdentity};
use orbit_mcp::packages::PackageManifest;
use std::{collections::BTreeMap, path::PathBuf};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 3 && args.len() != 5 {
        return Err("expected manifest, source directory, new output directory, optionally Safe and module for an offline deposit packet".into());
    }
    let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&args[0])?)?;
    // Shape-only parsing of the explicitly unsigned local candidate. This
    // placeholder is never passed to install or signature verification.
    raw["verification"]["manifest_sig"] = serde_json::json!("");
    let manifest: PackageManifest = serde_json::from_value(raw)?;
    let section = manifest
        .chain_section(999)
        .ok_or("candidate has no HyperEVM section")?;
    let output = PathBuf::from(&args[2]);
    if output.exists() {
        return Err("output exists; refusing to overwrite prior evidence".into());
    }
    let mut reports = vec![];
    let safes = if args.len() == 5 {
        vec![args[3].as_str()]
    } else {
        vec![
            "0x1111111111111111111111111111111111111111",
            "0x2222222222222222222222222222222222222222",
        ]
    };
    for (index, safe) in safes.iter().enumerate() {
        let positions = section
            .positions
            .iter()
            .map(|p| CaliberPosition {
                position_id: p.position_id.clone(),
                group_id: p.group_id.clone().unwrap_or_else(|| "0".into()),
                description: p
                    .vars
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&p.instruction_key)
                    .to_string(),
                instruction_key: p.instruction_key.clone(),
                vars: p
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
                position_tokens: p.position_tokens.clone(),
                tags: p.tags.clone(),
                source: "LOCAL UNSIGNED CANDIDATE".into(),
                also_from: Vec::new(),
            })
            .collect();
        let doc = CaliberDoc {
            chain_id: 999,
            caliber_address: safe.to_string(),
            positions,
            package_config: section.config.clone(),
        };
        let yaml = orbit_mcp::compose::render_caliber_yaml(
            &doc,
            &args[1],
            &SubscriberIdentity::default(),
        )?;
        let work = output.join(format!("safe-{index}"));
        let (library, rootfile) =
            orbit_mcp::compose::transpile::transpile(&args[1], &yaml, &work).await?;
        let mut kinds = BTreeMap::new();
        for action in library.iter() {
            *kinds.entry(format!("{:?}", action.kind)).or_insert(0usize) += 1;
        }
        #[cfg(feature = "write")]
        if args.len() == 5 {
            use alloy::sol_types::SolCall;
            use orbit_mcp::chain::module::IMakinaXModule;
            use orbit_mcp::writes::build::{CallSpec, build_call};
            let cfg = serde_json::from_value(
                serde_json::json!({"chain":"hyperevm","safe":safe,"module":args[4]}),
            )?;
            let action = library
                .iter()
                .find(|a| a.action == "deposit_usdc_for_perp")
                .ok_or("deposit action absent")?;
            let spec = CallSpec::Harvest {
                action: action.qualified_name.clone(),
                params: serde_json::from_value(serde_json::json!({"usdc_amount":"10000000"}))?,
                swap_orders: vec![],
            };
            let call = build_call(&cfg, &library, &spec)?;
            let mut bad = IMakinaXModule::harvestCall::abi_decode(&call.data)?;
            bad.instruction.merkleProof = vec![alloy::primitives::B256::ZERO];
            let packet = serde_json::json!({"safe":safe,"module":call.to,"root":library.root(),"value":call.value.to_string(),"calldata":call.data,"invalid_proof_calldata":alloy::primitives::Bytes::from(bad.abi_encode()),"amount":"10000000","consumer_wrapper":"CallSpec::Harvest → build_call → module.harvest","has_real_accounting":call.has_real_accounting});
            std::fs::write(
                work.join("deposit-packet.json"),
                serde_json::to_vec_pretty(&packet)?,
            )?;
        }
        reports.push(serde_json::json!({"safe":safe,"root":library.root(),"actions":library.count(),"kinds":kinds,"rootfile":rootfile}));
    }
    let result = serde_json::json!({"local_unsigned_candidate_only":true,"network_calls":false,"installed":false,"signed":false,"trades":false,"reports":reports});
    std::fs::write(
        output.join("evidence.json"),
        serde_json::to_vec_pretty(&result)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
