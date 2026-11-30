//! The owner page builds Safe app links from its own table
//! (`src/owner/web/src/wizard/safeApp.ts`). It must name every network this
//! table links, with the same prefix.

#[test]
fn the_owner_page_links_every_network_with_this_tables_prefix() {
    let source = include_str!("owner/web/src/wizard/safeApp.ts");
    for network in super::network_capabilities() {
        let Some(prefix) = network["safe_app_prefix"].as_str() else {
            continue;
        };
        let chain = network["chain"].as_str().unwrap();
        let id = network["chain_id"].as_u64().unwrap();
        assert!(
            source.contains(&format!("{chain}: \"{prefix}\"")),
            "safeApp.ts must link {chain} as `{prefix}:`"
        );
        assert!(
            source.contains(&format!("{id}: \"{chain}\"")),
            "safeApp.ts must know chain id {id} as {chain}"
        );
    }
}
