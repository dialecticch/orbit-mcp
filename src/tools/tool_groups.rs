//! A shorter tool list once every Safe finished its first setup.
//!
//! Tools in the groups below leave `tools/list` once setup is done, and come
//! back through `open_tools`. A hidden tool still answers when called by name,
//! but some hosts let their agent call only what is listed. So a guide that
//! names a hidden tool names `open_tools` and the group too. The read-only
//! build hides nothing.

// The read-only build keeps the lists (for `hidden_tools`) but never opens a group.
#![cfg_attr(not(feature = "write"), allow(dead_code))]

use std::collections::BTreeSet;

use super::Service;

/// One group of tools `open_tools` brings back.
pub(crate) struct Group {
    pub key: &'static str,
    pub about: &'static str,
    pub tools: &'static [&'static str],
}

pub(crate) const GROUPS: &[Group] = &[
    Group {
        key: "owner",
        about: "Owner steps: packages, signed limits, owner changes, Hyperliquid account changes and batches for the owner to sign.",
        tools: &[
            "add_owner_target",
            "add_swapper_mapping",
            "apply_hyperliquid_account_change",
            "audit_package",
            "compose_root",
            "get_reviewed_batch_status",
            "install_package",
            "list_owner_functions",
            "list_owner_targets",
            "prepare_hyperliquid_signer",
            "present_batch_for_signing",
            "present_hyperliquid_account_action",
            "present_mandate_for_signing",
            "present_proposer_registration",
            "propose_global_mandate",
            "propose_owner_change",
            "propose_reviewed_batch",
            "remove_owner_target",
            "remove_package",
            "save_erc20_allowlist",
            "save_gas_top_up_draft",
            "save_perp_markets",
            "skip_erc20_allowlist",
            "skip_gas_top_up",
            "skip_perp_markets",
            "submit_batch_signature",
            "submit_hyperliquid_account_signature",
            "submit_mandate_signature",
            "submit_proposer_signature",
        ],
    },
    Group {
        key: "plan",
        about: "Plan and checkout: quotes, checkout, plan moves and funding.",
        tools: &[
            "checkout_link",
            "close_checkout",
            "confirm_subscription",
            "execute_subscription_approval",
            "finalize_checkout",
            "get_checkout_draft",
            "get_checkout_export",
            "get_checkout_proposal",
            "get_checkout_review",
            "get_checkout_status",
            "get_plan_layout",
            "get_subscription_approval",
            "prepare_checkout",
            "prepare_subscription_approval",
            "present_funding_plan_for_signing",
            "present_plan_move_for_signing",
            "present_subscription_quote",
            "propose_checkout",
            "record_renewal_choice",
            "replace_checkout_review",
            "rereview_checkout_subscription",
            "run_funding_plan",
            "start_checkout",
            "submit_checkout",
            "submit_funding_plan_signature",
            "submit_plan_move_signature",
            "update_checkout_draft",
        ],
    },
    Group {
        key: "network",
        about: "Adding a network: setup status, quick setup and the setup batch.",
        tools: &[
            "generate_onboarding_batch",
            "get_add_chain_context",
            "get_add_network_gas_check",
            "get_quick_setup_run",
            "present_setup_approval_for_signing",
            "propose_onboarding_batch",
            "record_quick_setup_inputs",
            "run_quick_setup",
            "select_setup_packages",
            "set_aside_add_chain",
            "submit_setup_approval_signature",
        ],
    },
    Group {
        key: "settings",
        about: "Settings: Safe name, connections, history.",
        tools: &[
            "record_rpc_profile",
            "reset_index",
            "set_history_retention",
            "set_rpc_usage_mode",
            "set_safe_api_key",
            "set_safe_name",
        ],
    },
    Group {
        key: "first_setup",
        about: "First setup only: access, terms, keys, recovery and moving an older setup.",
        tools: &[
            "acknowledge_recovery_backup",
            "acquire_credential",
            "change_country",
            "check_unused_wallets",
            "complete_migration",
            "create_operator_keystore",
            "defer_recovery_backup",
            "discard_setup_batch",
            "generate_migration",
            "get_credential_quote",
            "record_access_code",
            "record_onboarding_surface",
            "record_terms_reply",
            "record_working_kit_step",
            "request_invoice",
            "simulate_reviewed_setup",
            "use_owner_export_for_setup",
            "use_safe_service_for_setup",
        ],
    },
];

/// Tools no group may ever hold: the owner or a safety check needs them at any time, and some hosts
/// offer their agent only the listed tools.
pub(crate) const NEVER_HIDDEN: &[&str] = &[
    "clear_failed_operation",
    "finalize_root_update",
    "get_onboarding_status",
    "health_check",
    "open_owner_wizard",
    "open_tools",
    "owner_signed_step",
    "portal_link",
    "portal_pairings",
    "prepare_hyperliquid_signer_removal",
    "prepare_watchdog",
    "record_review_outcome",
    "renew_subscription",
    "self_update",
    "set_execution_paused",
];

const FILE: &str = "tool-groups.json";

pub(crate) fn group(key: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|g| g.key == key)
}

/// The groups opened with `open_tools`, from the state directory. A file that
/// can't be read opens nothing.
pub(crate) fn opened(state_dir: &std::path::Path) -> BTreeSet<String> {
    std::fs::read(state_dir.join(FILE))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("open").cloned())
        .and_then(|v| serde_json::from_value::<BTreeSet<String>>(v).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|k| group(k).is_some())
        .collect()
}

/// Write the opened groups whole: a reader sees the old file or the new one.
pub(crate) fn save_opened(
    state_dir: &std::path::Path,
    open: &BTreeSet<String>,
) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(state_dir)?;
    std::io::Write::write_all(
        &mut tmp,
        serde_json::to_string_pretty(&serde_json::json!({ "open": open }))?.as_bytes(),
    )?;
    tmp.as_file().sync_all()?;
    tmp.persist(state_dir.join(FILE)).map_err(|e| e.error)?;
    Ok(())
}

/// The hidden names, given whether setup is done everywhere, whether a
/// network is being added, and the opened groups.
pub(crate) fn hidden(
    setup_done: bool,
    adding_network: bool,
    open: &BTreeSet<String>,
) -> BTreeSet<&'static str> {
    if !setup_done {
        return BTreeSet::new();
    }
    GROUPS
        .iter()
        .filter(|g| !open.contains(g.key))
        .filter(|g| !(adding_network && matches!(g.key, "network" | "first_setup")))
        .flat_map(|g| g.tools.iter().copied())
        .filter(|t| !NEVER_HIDDEN.contains(t))
        .collect()
}

impl Service {
    /// The tools `tools/list` leaves out now. Empty in the read-only build,
    /// with no Safe, or while any Safe is still in its first setup.
    pub(crate) fn hidden_tools(&self) -> BTreeSet<&'static str> {
        if !cfg!(feature = "write") {
            return BTreeSet::new();
        }
        let settings = self.settings();
        let setup_done = !settings.machines.is_empty()
            && settings
                .machines
                .iter()
                .all(|(name, cfg)| self.first_setup_complete(name, cfg));
        if !setup_done {
            return BTreeSet::new();
        }
        let adding_network = settings
            .machines
            .keys()
            .any(|name| !self.add_chain_in_progress(name).is_empty());
        hidden(true, adding_network, &opened(&settings.state_dir()))
    }
}

#[cfg(feature = "write")]
mod open {
    use rmcp::{
        ErrorData as McpError,
        handler::server::wrapper::Parameters,
        model::{CallToolResult, Content},
        schemars, tool, tool_router,
    };
    use serde::Deserialize;

    use super::super::{Service, json_pretty};
    use super::{GROUPS, group, opened, save_opened};

    #[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
    #[serde(deny_unknown_fields)]
    pub struct OpenToolsArgs {
        /// A group key (`owner`, `plan`, `network`, `settings`, `first_setup`)
        /// or `all`. Omit it to list the groups.
        pub group: Option<String>,
        /// true takes the group off the list again.
        pub close: Option<bool>,
    }

    #[tool_router(router = open_tools_tool_router, vis = "pub(crate)")]
    impl Service {
        #[tool(
            description = "LOCAL FILES. Once every Safe finished its first setup, Orbit lists fewer tools. Pass group (owner, plan, network, settings, first_setup, or all) to list that group's tools again; close=true hides it again; omit group to see the groups. Use it when a tool Orbit or a guide names isn't in your list or isn't found."
        )]
        pub(crate) async fn open_tools(
            &self,
            peer: rmcp::Peer<rmcp::RoleServer>,
            Parameters(args): Parameters<OpenToolsArgs>,
        ) -> Result<CallToolResult, McpError> {
            let state = self.state_dir();
            let mut open = opened(&state);
            let mut list_change_sent = None;
            if let Some(key) = args.group.as_deref() {
                let keys: Vec<&str> = if key == "all" {
                    GROUPS.iter().map(|g| g.key).collect()
                } else if group(key).is_some() {
                    vec![key]
                } else {
                    let known: Vec<&str> = GROUPS.iter().map(|g| g.key).collect();
                    return Err(McpError::invalid_params(
                        format!("unknown group `{key}`; groups: {}, all", known.join(", ")),
                        None,
                    ));
                };
                for k in keys {
                    if args.close.unwrap_or(false) {
                        open.remove(k);
                    } else {
                        open.insert(k.to_string());
                    }
                }
                save_opened(&state, &open).map_err(|e| {
                    McpError::internal_error(crate::redact::scrub(&e.to_string()), None)
                })?;
                list_change_sent = Some(peer.notify_tool_list_changed().await.is_ok());
            }
            let hidden = self.hidden_tools();
            let groups: Vec<serde_json::Value> = GROUPS
                .iter()
                .map(|g| {
                    serde_json::json!({
                        "group": g.key,
                        "about": g.about,
                        "tools": g.tools,
                        "listed": !g.tools.iter().any(|t| hidden.contains(t)),
                    })
                })
                .collect();
            Ok(CallToolResult::success(vec![Content::text(json_pretty(
                &serde_json::json!({
                    "groups": groups,
                    "list_change_sent": list_change_sent,
                    "note": "Orbit still answers a hidden tool called by name; some agent apps only call listed ones. If the tools you opened don't show up, the agent app kept its old list: start a new chat.",
                }),
            ))]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_hidden_before_setup_is_done() {
        assert!(hidden(false, false, &BTreeSet::new()).is_empty());
    }

    #[test]
    fn every_group_is_hidden_after_setup_until_opened() {
        let all = hidden(true, false, &BTreeSet::new());
        let count: usize = GROUPS.iter().map(|g| g.tools.len()).sum();
        assert_eq!(all.len(), count);
        let open: BTreeSet<String> = ["plan".to_string()].into();
        let some = hidden(true, false, &open);
        assert!(!some.contains("start_checkout"));
        assert!(some.contains("install_package"));
    }

    #[test]
    fn adding_a_network_keeps_its_tools_listed() {
        let h = hidden(true, true, &BTreeSet::new());
        assert!(!h.contains("run_quick_setup"));
        assert!(!h.contains("record_terms_reply"));
        assert!(h.contains("start_checkout"));
    }

    #[test]
    fn no_group_holds_a_tool_that_is_never_hidden_or_holds_one_twice() {
        let mut seen = BTreeSet::new();
        for g in GROUPS {
            for t in g.tools {
                assert!(!NEVER_HIDDEN.contains(t), "{t} must stay listed");
                assert!(seen.insert(*t), "{t} is in two groups");
            }
        }
    }

    #[cfg(feature = "write")]
    #[test]
    fn every_grouped_or_kept_name_is_a_tool() {
        let names: BTreeSet<String> = Service::combined_router()
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        for t in GROUPS
            .iter()
            .flat_map(|g| g.tools.iter())
            .chain(NEVER_HIDDEN)
        {
            assert!(names.contains(*t), "{t} is not a tool");
        }
    }

    /// Wanted at any time after setup, also on a host that calls only listed tools: the paired page,
    /// the owner's signature on a waiting action, the owner page, the status that names the next
    /// step, and taking Orbit's Hyperliquid key off after an alert, to its last step.
    #[test]
    fn what_the_owner_may_need_at_any_time_stays_listed_after_setup() {
        let h = hidden(true, false, &BTreeSet::new());
        for t in [
            "portal_link",
            "portal_pairings",
            "owner_signed_step",
            "open_owner_wizard",
            "prepare_hyperliquid_signer_removal",
            "finalize_root_update",
            "get_onboarding_status",
            "self_update",
        ] {
            assert!(!h.contains(t), "{t}");
            assert!(NEVER_HIDDEN.contains(&t), "{t}");
        }
    }

    /// A guide that names a tool of a group says how to list it again.
    #[test]
    fn every_guide_names_the_groups_of_the_tools_it_names() {
        let skills = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
        let mut named = 0;
        for dir in std::fs::read_dir(skills).unwrap() {
            let file = dir.unwrap().path().join("SKILL.md");
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            for g in GROUPS {
                let Some(tool) = g.tools.iter().find(|t| text.contains(&format!("`{t}`"))) else {
                    continue;
                };
                named += 1;
                assert!(
                    text.contains("`open_tools`") && text.contains(&format!("\"{}\"", g.key)),
                    "{} names `{tool}`, but not `open_tools` with \"{}\"",
                    file.display(),
                    g.key
                );
            }
        }
        assert!(
            named > 10,
            "only {named} found: are the guides still there?"
        );
    }

    #[test]
    fn opened_groups_survive_a_round_trip_and_unknown_keys_drop() {
        let dir = tempfile::tempdir().unwrap();
        assert!(opened(dir.path()).is_empty());
        let open: BTreeSet<String> = ["owner".to_string(), "nope".to_string()].into();
        save_opened(dir.path(), &open).unwrap();
        assert_eq!(opened(dir.path()), ["owner".to_string()].into());
    }
}
