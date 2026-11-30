use orbit_mcp::packages::{self, catalog::BUILTIN_CURATOR_PINS};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for path in std::env::args().skip(1) {
        let value = serde_json::from_slice(&std::fs::read(&path)?)?;
        let manifest = packages::verify_manifest(&value)?;
        let pin = BUILTIN_CURATOR_PINS
            .iter()
            .find(|(id, _)| *id == manifest.curator.id)
            .ok_or("curator has no built-in pin")?
            .1;
        if manifest.curator.pubkey != pin.parse::<alloy::primitives::Address>()? {
            return Err("curator does not match built-in pin".into());
        }
        println!(
            "{}",
            serde_json::json!({
                "package_id": manifest.package_id,
                "version": manifest.version,
                "integrations_ref": manifest.metadata.integrations_ref,
                "signature": "verified against built-in pin",
                "publication": "not established by signature verification",
                "file": path,
            })
        );
    }
    Ok(())
}
