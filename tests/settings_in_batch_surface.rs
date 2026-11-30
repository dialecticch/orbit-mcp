//! The chat confirmation tools are not offered, and the settings reads need no separate
//! confirmation.

#[test]
fn the_confirm_tools_are_removed() {
    for tool in [
        "confirm_gas_top_up_values",
        "confirm_erc20_allowlist",
        "confirm_perp_markets",
    ] {
        assert!(
            orbit_mcp::tools::Service::tool_descriptor(tool).is_none(),
            "{tool} is removed in 0.1.5"
        );
    }
}

#[test]
fn the_settings_tools_no_longer_ask_for_a_chat_confirmation() {
    for tool in [
        "get_gas_top_up",
        "save_gas_top_up_draft",
        "get_erc20_allowlist",
        "save_erc20_allowlist",
        "save_perp_markets",
        "get_perp_permissions",
    ] {
        let Some(t) = orbit_mcp::tools::Service::tool_descriptor(tool) else {
            continue;
        };
        let description = t.description.as_deref().unwrap_or_default().to_lowercase();
        for stale in [
            "explicit confirm",
            "before asking for confirmation",
            "fresh confirmation",
            "wait for explicit user confirmation",
        ] {
            assert!(!description.contains(stale), "{tool}: {description}");
        }
    }
}
