//! Offline package action inventory through the same compiler as composition.
use super::{
    PackageManifest,
    audit_sources::{AuditSources, StagedAuditSource},
};
use crate::{compose, settings::Settings};
use serde_json::{Value, json};

pub async fn inspect(settings: &Settings, manifest: &PackageManifest) -> Value {
    let unavailable = |reason: String| {
        manifest
            .chains
            .keys()
            .map(|chain| {
                (
                    chain.clone(),
                    json!({"status":"unavailable","reason":reason,"positions":[]}),
                )
            })
            .collect::<serde_json::Map<_, _>>()
    };
    if manifest
        .chains
        .values()
        .all(|section| section.positions.is_empty())
    {
        return Value::Object(manifest.chains.keys().map(|chain|(chain.clone(),json!({"status":"complete","reason":null,"positions":[],"source":"compiled_manifest_preview","note":"No static positions; owner-bound permission templates are declared separately."}))).collect());
    }
    let source = compose::configured_source(settings);
    let revision = settings
        .compose
        .as_ref()
        .map(|c| c.integrations_ref.as_str())
        .unwrap_or(compose::REVIEWED_INTEGRATIONS_REF);
    let sources = match super::composition_sources([manifest], &source, revision) {
        Ok(sources) => sources,
        Err(error) => return Value::Object(unavailable(error)),
    };
    let staged: Vec<_> = sources
        .into_iter()
        .map(|(name, revision)| {
            let directory = if name == source {
                settings
                    .compose
                    .as_ref()
                    .map(|c| c.integrations_dir.clone())
            } else {
                None
            }
            .unwrap_or_else(|| {
                settings
                    .state_dir()
                    .join("integrations")
                    .join(&name)
                    .to_string_lossy()
                    .into_owned()
            });
            StagedAuditSource {
                source: name,
                revision,
                directory,
            }
        })
        .collect();
    let declared = manifest.metadata.integrations_ref.clone();
    let sources = match tokio::task::spawn_blocking(move || AuditSources::prepare(&staged,declared.as_deref())).await {
        Ok(Ok(sources)) => sources,
        _ => return Value::Object(unavailable("The package's pinned compiler sources are not available locally. Declared positions remain visible; action inventory is unavailable.".into())),
    };
    let mut out = serde_json::Map::new();
    for (chain, section) in &manifest.chains {
        let result = async {
            let chain_id = chain.parse::<u64>().map_err(|_|"Invalid package chain".to_string())?;
            if section.positions.is_empty() { return Ok(json!({"status":"complete","positions":[],"reason":null,"source":"compiled_manifest_preview","note":"No static positions; any owner-bound permission template is declared separately in the manifest."})); }
            let doc = compose::CaliberDoc {chain_id,package_config:section.config.clone(),caliber_address:"0x0000000000000000000000000000000000000001".into(),
                positions:section.positions.iter().map(|p|compose::CaliberPosition{position_id:p.position_id.clone(),group_id:p.group_id.clone().unwrap_or_else(||"0".into()),description:p.position_id.clone(),instruction_key:p.instruction_key.clone(),
                    vars:p.vars.iter().filter_map(|(k,v)|v.as_str().map(|s|(k.clone(),s.into()))).collect(),position_tokens:p.position_tokens.clone(),tags:p.tags.clone(),source:String::new(),also_from:Vec::new()}).collect()};
            let yaml=compose::render_caliber_yaml(&doc,&sources.directory,&compose::SubscriberIdentity::for_package_audit()).map_err(|e|e.to_string())?;
            let work=tempfile::tempdir().map_err(|e|e.to_string())?;
            let (library,_)=compose::transpile::transpile(&sources.directory,&yaml,work.path()).await.map_err(|e|e.to_string())?;
            let positions: Vec<_> = section.positions.iter().map(|p| json!({"position_id":p.position_id,"actions":library.iter()
                .filter(|a|a.instruction.position_id.to_string()==p.position_id)
                .map(|a|json!({"name":a.qualified_name,"kind":format!("{:?}",a.kind).to_lowercase(),"label":a.action,"description":a.instruction.description})).collect::<Vec<_>>()})).collect();
            Ok::<_,String>(json!({"status":"complete","reason":null,"source":"compiled_manifest_preview","positions":positions,
                "note":"Declared package actions compiled with preview identities; installation and active on-chain permissions are separate."}))
        }.await;
        out.insert(chain.clone(),result.unwrap_or_else(|_|json!({"status":"unavailable","positions":[],"reason":"The declared actions could not be compiled with preview identities."})));
    }
    Value::Object(out)
}
