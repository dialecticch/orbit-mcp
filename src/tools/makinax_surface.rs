//! The makinaX server tools this product re-serves, and the ones it does not.
//!
//! The neutral makinaX MCP server (`makinax_mcp_server`) is linked in as a
//! library. Its tools are offered to the agent only when they are named in
//! [`ALLOW`]: reads, proofs, the owner-function list and CCTP attestation,
//! none of which signs, sends, or duplicates a tool this product already
//! has. Everything else is named in [`DENY`], with the reason beside it.
//!
//! Every server tool must be in exactly one list. A tool the server gains
//! later is in neither, and `tests/makinax_allowlist.rs` fails until someone
//! decides which list it belongs in: nothing reaches the agent by default.

use std::sync::Arc;

use makinax_mcp_server::{ConfigWording, MakinaxService};
use rmcp::{
    ErrorData as McpError,
    handler::server::{
        router::tool::{ToolRoute, ToolRouter},
        tool::ToolCallContext,
    },
    model::{CallToolRequestParams, JsonObject, Tool},
};

use super::Service;
use crate::settings::Settings;

/// Server tools offered to the agent. Each adds a read the product does not
/// already offer, and none can move funds or bypass review.
pub const ALLOW: &[&str] = &[
    // The module's live state at the latest block.
    "get_module_state",
    // The module's events over a block range, resumable.
    "get_module_events",
    // The merkle proof for one action under the loaded rootfile.
    "get_proof",
    // Whether the loaded rootfile's root is the one the module enforces.
    "check_root",
    // The fixed list of owner-restricted functions (no calldata).
    "list_owner_functions",
    // Circle's attestation status for a CCTP burn.
    "get_cctp_attestation",
];

/// Server tools never offered to the agent, and why.
pub const DENY: &[&str] = &[
    // Sends immediately, with no simulation, review, policy or send lock:
    // every send goes through execute_action.
    "execute_call",
    // Owner calldata and Safe batches are built by the product's reviewed
    // flows (generate_onboarding_batch, compose_root, the owner page).
    "encode_owner_call",
    "build_owner_batch",
    // Build, preview and simulate a raw call outside the product's pipeline;
    // preview_action and simulate_action are the reviewed equivalents.
    "build_call",
    "preview_call",
    "simulate_call",
    "simulate_owner_batch",
    // Fetchers, whose output feeds a call built outside the pipeline.
    // get_swap_quote is also a product tool (its quote_id is what
    // execute_action honours); a bridge send goes through simulate_action and
    // execute_action, which apply the product's own bridge rules.
    "get_swap_quote",
    "get_bridge_quote",
    // Duplicates of product tools: list_safes, get_balances,
    // get_oracle_price and list_actions.
    "list_modules",
    "get_balances",
    "get_oracle_price",
    "list_actions",
];

/// The words the server's config errors use here: the product's config
/// names its entries `[safes.<name>]`.
const WORDING: ConfigWording = ConfigWording {
    noun: "safe",
    section: "safes",
    unusable_config: "the makinaX tools have no usable config",
};

/// The makinaX service the allowlisted tools run on, built from the product's settings.
///
/// It is given no signer: none of the allowlisted tools signs, and a service without a key cannot
/// send even through a route added by mistake. A config the service cannot start with becomes a
/// service whose every tool answers with that problem, never a failed boot.
///
/// It loads each safe's rootfile itself, after the product has loaded the same rootfiles and
/// checked every `rootfile_pin`. A rootfile rewritten between the two loads leaves these tools on a
/// different root until the next `refresh_state` (`check_root` reports the root these tools loaded).
pub(crate) async fn build(settings: &Settings) -> Arc<MakinaxService> {
    let svc =
        match MakinaxService::with_source(config(settings, signer_address(settings)), "the config")
            .await
        {
            Ok(svc) => svc,
            Err(e) => {
                tracing::warn!(error = %e, "the makinaX read tools have no usable config");
                return unavailable(e.to_string()).await;
            }
        };
    Arc::new(svc.with_config_wording(WORDING))
}

/// The makinaX service when it cannot start: every config-reading tool answers
/// `the makinaX tools have no usable config: <problem>`.
///
/// The product's own providers reject the same RPC URLs first, so `Service::new` fails before
/// [`build`] can reach this; it stays so that a makinaX-only refusal never fails the product's boot.
async fn unavailable(problem: String) -> Arc<MakinaxService> {
    match MakinaxService::unavailable(problem).await {
        Ok(svc) => Arc::new(svc.with_config_wording(WORDING)),
        // `unavailable` builds from an empty config, which has no RPC URL to
        // reject.
        Err(e) => unreachable!("an empty makinaX config was refused: {e}"),
    }
}

/// The address of the configured signer (the agent's operator key), if it can be known without
/// opening the key. Only a keystore file is read, and only its public `address` field: the
/// passphrase source and the key decryption are never touched. Any other signer kind, or an
/// unreadable file, gives None (the operator list then names only a configured `operator_address`).
/// The address is a candidate only: the module's `isOperator` decides.
fn signer_address(settings: &Settings) -> Option<alloy::primitives::Address> {
    match &settings.signer {
        crate::settings::SignerConfig::Keystore(k) => keystore_file_address(&k.path),
        _ => None,
    }
}

fn keystore_file_address(path: &std::path::Path) -> Option<alloy::primitives::Address> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let hex = v.get("address")?.as_str()?;
    format!("0x{}", hex.trim_start_matches("0x")).parse().ok()
}

/// The product's settings as a makinaX config, with the signer removed.
///
/// A Safe set up without an explicit `operator_address` is operated by the signer, so the
/// module's operator list names the signer's address (`isOperator` is still checked on chain).
fn config(
    settings: &Settings,
    operator: Option<alloy::primitives::Address>,
) -> makinax::ext::MakinaxConfig {
    let mut cfg = makinax::ext::MakinaxConfig {
        signer: makinax::ext::SignerConfig::Unsigned,
        ..settings.makinax_config()
    };
    for m in cfg.modules.values_mut() {
        if m.operator_address.is_none() {
            m.operator_address = operator;
        }
    }
    cfg
}

/// The server's name for the argument that picks a configured entry.
const SERVER_ARG: &str = "module";
/// The product's name for it.
const PRODUCT_ARG: &str = "safe";
/// What the product's schema says about it.
const PRODUCT_ARG_DOC: &str =
    "The Safe's name in the config ([safes.<name>]); list_safes shows them.";

/// A server tool as the product lists it: the `module` argument is `safe`,
/// and the server's config paths read as the product's in every description
/// ([`to_product_words`]). Returns the tool and whether it takes `safe`.
///
/// The tool description gains one sentence naming `safe`, because the server's text speaks of
/// the module and never names the argument.
fn to_product_tool(mut tool: Tool) -> (Tool, bool) {
    let mut schema = (*tool.input_schema).clone();
    let renamed = match schema.get_mut("properties").and_then(|p| p.as_object_mut()) {
        Some(props) => match props.remove(SERVER_ARG) {
            Some(mut arg) => {
                if let Some(arg) = arg.as_object_mut() {
                    arg.insert("description".into(), PRODUCT_ARG_DOC.into());
                }
                props.insert(PRODUCT_ARG.into(), arg);
                true
            }
            None => false,
        },
        None => false,
    };
    if let Some(required) = schema.get_mut("required").and_then(|r| r.as_array_mut()) {
        for r in required.iter_mut() {
            if r == SERVER_ARG {
                *r = PRODUCT_ARG.into();
            }
        }
    }
    let mut schema = serde_json::Value::Object(schema);
    to_product_section(&mut schema);
    if let serde_json::Value::Object(schema) = schema {
        tool.input_schema = Arc::new(schema);
    }
    if let Some(d) = tool.description.take() {
        let mut d = to_product_words(&d);
        if renamed {
            d.push_str(" `safe` is the Safe's name in the config; list_safes shows them.");
        }
        tool.description = Some(d.into());
    }
    (tool, renamed)
}

/// The server's config paths (`[modules.<name>]`, `modules.<name>.key`)
/// as the product's (`[safes.<name>]`, `safes.<name>.key`). Prose that
/// merely says "modules" is left alone.
fn to_product_words(text: &str) -> String {
    text.replace("[modules.", "[safes.")
        .replace("modules.<", "safes.<")
}

/// Every description string in a schema, in the product's words.
fn to_product_section(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(o) => {
            for (k, v) in o.iter_mut() {
                match v {
                    serde_json::Value::String(s) if k == "description" => {
                        *s = to_product_words(s);
                    }
                    _ => to_product_section(v),
                }
            }
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(to_product_section),
        _ => {}
    }
}

/// A product call's arguments as the server takes them: `safe` becomes
/// `module`. Only for a tool whose `module` was renamed, which every server
/// tool requires.
///
/// Both refusals happen here, in the product's words, before the server's
/// argument parsing could name `module`: the server's own spelling is
/// refused rather than passed through (one spelling for the argument), and a
/// missing `safe` is named as `safe`.
fn to_server_args(args: Option<JsonObject>) -> Result<JsonObject, McpError> {
    let mut args = args.unwrap_or_default();
    if args.contains_key(SERVER_ARG) {
        return Err(McpError::invalid_params(
            format!("unknown argument `{SERVER_ARG}`: this tool takes `{PRODUCT_ARG}`"),
            None,
        ));
    }
    let Some(v) = args.remove(PRODUCT_ARG) else {
        return Err(McpError::invalid_params(
            format!("missing argument `{PRODUCT_ARG}`: {PRODUCT_ARG_DOC}"),
            None,
        ));
    };
    args.insert(SERVER_ARG.into(), v);
    Ok(args)
}

/// `get_cctp_attestation` without `source_domain` takes the domain from the signed route Orbit
/// recorded with the burn in `tx_hash`. An explicit `source_domain` is kept as given; a burn Orbit
/// has no record of is passed on unchanged.
fn with_recorded_source_domain(svc: &Service, mut args: JsonObject) -> JsonObject {
    if args.get("source_domain").is_some_and(|v| !v.is_null()) {
        return args;
    }
    let Some(tx_hash) = args.get("tx_hash").and_then(|v| v.as_str()).map(str::trim) else {
        return args;
    };
    let rows = svc
        .inner
        .indexer
        .lock()
        .ok()
        .and_then(|s| s.operations_by_tx_hash(tx_hash).ok())
        .unwrap_or_default();
    if let Some(domain) = recorded_source_domain(&rows) {
        args.insert("source_domain".into(), serde_json::json!(domain));
    }
    args
}

/// The source domain of the signed CCTP route recorded with a burn.
pub(crate) fn recorded_source_domain(rows: &[crate::indexer::store::OperationRow]) -> Option<u32> {
    use crate::bridges::recovery::{BridgeRow, classify};
    rows.iter().find_map(|op| match classify(op) {
        BridgeRow::Canonical(p) => p.cctp_route.map(|r| r.source.domain),
        BridgeRow::Probe(p) => p.cctp_route.map(|r| r.source.domain),
        BridgeRow::Unreadable(_) => None,
    })
}

/// The allowlisted server tools, served on [`Service`] in the product's
/// words ([`to_product_tool`]).
///
/// Each call runs on the makinaX service current at the time of the call,
/// so `refresh_state` reaches these tools too.
pub fn router() -> ToolRouter<Service> {
    let mut out = ToolRouter::<Service>::new();
    for route in MakinaxService::router() {
        if !ALLOW.contains(&route.attr.name.as_ref()) {
            continue;
        }
        let call = route.call.clone();
        let (attr, renamed) = to_product_tool(route.attr.clone());
        out.add_route(ToolRoute::new_dyn(
            attr,
            move |ctx: ToolCallContext<'_, Service>| {
                let svc = ctx.service.makinax();
                let attestation = ctx.name == "get_cctp_attestation";
                let mut params = CallToolRequestParams::new(ctx.name);
                let arguments = match ctx.arguments {
                    a if renamed => match to_server_args(a) {
                        Ok(a) => Some(a),
                        Err(e) => return Box::pin(async move { Err(e) }),
                    },
                    a => a,
                };
                // The burn's source domain comes from the signed route Orbit recorded with
                // that send, so the caller does not need Circle's domain numbers.
                let arguments = if attestation {
                    arguments.map(|a| with_recorded_source_domain(ctx.service, a))
                } else {
                    arguments
                };
                if let Some(arguments) = arguments {
                    params = params.with_arguments(arguments);
                }
                if let Some(task) = ctx.task {
                    params = params.with_task(task);
                }
                let request_context = ctx.request_context;
                let call = call.clone();
                Box::pin(async move {
                    (call)(ToolCallContext::new(&*svc, params, request_context)).await
                })
            },
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::*;

    /// The burn's source domain is the one in the signed route recorded with the send;
    /// nothing recorded, nothing added.
    #[test]
    fn the_recorded_route_names_the_source_domain() {
        let route = r#"{"from_chain":8453,"to_chain":999,"source":{"domain":6,"usdc":"0x833589fcd6edb6e08f4c7c32d4f71b54bda02913","token_messenger":"0x28b5a0e9c621a5badaa536219b3a228c8168cf5d","message_transmitter":"0x81d40f21f12a8f0e3252bccb954d722d4c464b64","registry":"0xd91567af9d2792cb5760a73a7fc526c7c634876a","encoder":"0x97430094da8c0e37830834cf77e5d29babb2347f","bridge_id":3,"capabilities":{"standard":true,"fast":true}},"destination":{"domain":19,"usdc":"0xb88339cb7199b77e23db6e890353e22632ba630f","token_messenger":"0x28b5a0e9c621a5badaa536219b3a228c8168cf5d","message_transmitter":"0x81d40f21f12a8f0e3252bccb954d722d4c464b64","registry":"0xd91567af9d2792cb5760a73a7fc526c7c634876a","encoder":"0x97430094da8c0e37830834cf77e5d29babb2347f","bridge_id":3,"capabilities":{"standard":true,"fast":true}},"finality":"standard","message_sender":"0x4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d4d"}"#;
        let detail = format!(
            r#"{{"cctp_route":{route},"bridge":"cctp_v2","bridge_id":3,"source_chain":"base","dest_chain":"hyperevm","dest_chain_id":999,"input_token":"0x833589fCD6eDb6E08f4c7C32D4f71b54bdA02913","output_token":"0xb88339cb7199b77e23db6e890353e22632ba630f","input_amount":"2000000","min_output_amount":"2000000","output_amount":"2000000","recipient":"0x2222222222222222222222222222222222222222","sent_unix":1,"state":"sent"}}"#
        );
        let row = |detail_json: String| crate::indexer::store::OperationRow {
            id: "chaos-bridge-b2h-1".into(),
            machine: "base-safe".into(),
            kind: "bridge".into(),
            status: "pending".into(),
            reason_code: None,
            reason: None,
            remediation: None,
            tx_hash: Some("0xabc".into()),
            detail_json,
            created_unix: 1,
            updated_unix: 1,
        };
        assert_eq!(recorded_source_domain(&[row(detail)]), Some(6));
        assert_eq!(recorded_source_domain(&[row("{}".into())]), None);
        assert_eq!(recorded_source_domain(&[]), None);
    }
    use crate::tools::tests::offline_service;

    /// One `tools/call` against `svc` over an in-memory MCP pipe: the
    /// response frame, as an MCP host would receive it.
    async fn call(svc: &Service, tool: &str, args: serde_json::Value) -> serde_json::Value {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (srv_rx, srv_tx) = tokio::io::split(server);
        let svc = svc.clone();
        tokio::spawn(async move {
            if let Ok(running) = rmcp::ServiceExt::serve(svc, (srv_rx, srv_tx)).await {
                let _ = running.waiting().await;
            }
        });
        let (rx, mut tx) = tokio::io::split(client);
        for frame in [
            serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2024-11-05", "capabilities": {},
                "clientInfo": {"name": "t", "version": "0"}}}),
            serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": tool, "arguments": args}}),
        ] {
            tx.write_all(format!("{frame}\n").as_bytes()).await.unwrap();
        }
        tx.flush().await.unwrap();
        let mut lines = BufReader::new(rx).lines();
        while let Some(line) = lines.next_line().await.unwrap() {
            let msg: serde_json::Value = serde_json::from_str(&line).unwrap();
            if msg["id"] == 2 {
                return msg;
            }
        }
        panic!("no response to the {tool} call");
    }

    fn text(msg: &serde_json::Value) -> String {
        msg.pointer("/result/content/0/text")
            .or_else(|| msg.pointer("/error/message"))
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .to_string()
    }

    fn config_file(dir: &std::path::Path, extra: &str) -> String {
        format!(
            r#"
[mcp]
position_index_db = "{db}"
audit_log = "{audit}"

[rpc_urls]
mainnet = "http://127.0.0.1:1"

[safes.demo]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000001"
module = "0x0000000000000000000000000000000000000002"
rootfile = "local:{rootfile}"
default_context = true
{extra}"#,
            db = dir.join("t.db").display(),
            audit = dir.join("audit.jsonl").display(),
            rootfile = super::super::tests::ROOTFILE_FIXTURE,
        )
    }

    /// An allowed tool runs on the product's own safes, and a safe added by
    /// `refresh_state` reaches it without a restart.
    #[tokio::test]
    async fn an_allowed_tool_runs_on_the_product_config_and_follows_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;

        let known = call(
            &svc,
            "get_proof",
            serde_json::json!({"safe": "demo", "action": "no.such.action"}),
        )
        .await;
        assert_eq!(known["result"]["isError"], true, "{known}");
        assert!(
            text(&known).contains("unknown action: no.such.action"),
            "the product's safe `demo` must be the makinaX module `demo`: {known}"
        );

        let args = serde_json::json!({"safe": "later", "action": "no.such.action"});
        let before = call(&svc, "get_proof", args.clone()).await;
        assert!(
            text(&before).contains("safe 'later' is not configured (configured: demo)"),
            "{before}"
        );

        let later = r#"
[safes.later]
chain = "mainnet"
safe = "0x0000000000000000000000000000000000000003"
module = "0x0000000000000000000000000000000000000004"
"#;
        std::fs::write(
            dir.path().join("config.toml"),
            config_file(dir.path(), later),
        )
        .unwrap();
        let v = svc.apply_refresh().await;
        assert_eq!(v["config"], "reloaded", "{v}");

        let after = call(&svc, "get_proof", args).await;
        assert!(
            text(&after).contains("safe 'later' has no rootfile: set safes.later.rootfile"),
            "refresh_state must reach the makinaX tools: {after}"
        );
    }

    /// A denied server tool is not callable through the product, not merely
    /// unlisted.
    #[tokio::test]
    async fn a_denied_tool_cannot_be_called() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let product = Service::product_tool_names();
        for tool in DENY {
            if product.iter().any(|p| p == tool) {
                // A product tool of the same name; the product's own serves.
                continue;
            }
            let r = call(&svc, tool, serde_json::json!({"module": "demo"})).await;
            assert!(
                r.get("error").is_some(),
                "{tool} must be unknown to the product: {r}"
            );
        }
    }

    /// Every allowed tool is listed in the product's words: `safe`, never
    /// `module`, and no `modules.` config path anywhere in it.
    #[test]
    fn allowed_tools_are_listed_with_safe_not_module() {
        let routes = router();
        let mut renamed = 0;
        for name in ALLOW {
            let tool = routes
                .map
                .get(*name)
                .expect("allowed tool routed")
                .attr
                .clone();
            let props = tool.input_schema["properties"].as_object().unwrap();
            assert!(!props.contains_key(SERVER_ARG), "{name}: {props:?}");
            let text = serde_json::to_string(&tool).unwrap();
            assert!(!text.contains("modules."), "{name}: {text}");
            if props.contains_key(PRODUCT_ARG) {
                renamed += 1;
                assert_eq!(props[PRODUCT_ARG]["description"], PRODUCT_ARG_DOC);
                let required = tool.input_schema["required"].as_array().unwrap();
                assert!(required.iter().any(|r| r == PRODUCT_ARG), "{name}");
                assert!(!required.iter().any(|r| r == SERVER_ARG), "{name}");
                assert!(
                    tool.description.as_deref().unwrap().contains("`safe`"),
                    "{name}: the description must name the argument"
                );
            }
        }
        // get_module_state, get_module_events, get_proof, check_root.
        assert_eq!(renamed, 4, "the transform stopped finding `module`");
    }

    #[test]
    fn product_words_rewrite_config_paths_only() {
        assert_eq!(
            to_product_words("in the config (`[modules.<name>]`), or modules.<name>.rootfile"),
            "in the config (`[safes.<name>]`), or safes.<name>.rootfile"
        );
        let prose = "List the modules. Modules are named in the config.";
        assert_eq!(to_product_words(prose), prose);
    }

    #[test]
    fn arguments_are_renamed_back_and_the_server_spelling_is_refused() {
        let args = serde_json::json!({"safe": "demo", "action": "a.b.c"});
        let out = to_server_args(args.as_object().cloned()).unwrap();
        assert_eq!(
            serde_json::Value::Object(out),
            serde_json::json!({"module": "demo", "action": "a.b.c"})
        );
        let stale = serde_json::json!({"module": "demo"});
        let e = to_server_args(stale.as_object().cloned()).unwrap_err();
        assert!(e.message.contains("takes `safe`"), "{e:?}");
        for missing in [
            None,
            serde_json::json!({"action": "a.b.c"}).as_object().cloned(),
        ] {
            let e = to_server_args(missing).unwrap_err();
            assert_eq!(
                e.message,
                "missing argument `safe`: The Safe's name in the config ([safes.<name>]); \
                 list_safes shows them."
            );
        }
    }

    /// The server's spelling is refused over the wire too, not silently
    /// passed through.
    #[tokio::test]
    async fn a_call_with_module_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        let r = call(
            &svc,
            "get_proof",
            serde_json::json!({"module": "demo", "action": "a.b.c"}),
        )
        .await;
        assert!(text(&r).contains("unknown argument `module`"), "{r}");
    }

    /// An omitted `safe` is named as `safe` over the wire, never as the
    /// server's `module`.
    #[tokio::test]
    async fn a_call_without_safe_names_safe() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        for args in [
            serde_json::json!({"action": "a.b.c"}),
            serde_json::json!({}),
        ] {
            let r = call(&svc, "get_proof", args).await;
            let t = text(&r);
            // A refusal is an `isError` tool result.
            assert_eq!(
                r.pointer("/result/isError"),
                Some(&serde_json::json!(true)),
                "{r}"
            );
            assert!(t.starts_with("missing argument `safe`: "), "{r}");
            assert!(t.contains("[safes.<name>]"), "{r}");
            assert!(!t.contains("module"), "{r}");
        }
    }

    /// The unavailable fallback speaks as the makinaX tools, end to end
    /// through the product's route.
    ///
    /// No product config reaches it through `Service::new` (the product's own
    /// providers reject the same RPC URLs first), so the service is swapped
    /// in the way `refresh_state` swaps it.
    #[tokio::test]
    async fn an_unavailable_service_says_the_makinax_tools_have_no_usable_config() {
        let dir = tempfile::tempdir().unwrap();
        let svc = offline_service(dir.path()).await;
        *svc.inner.makinax.write().unwrap() =
            unavailable("rpc_urls.base is not a URL".to_string()).await;
        let r = call(
            &svc,
            "get_proof",
            serde_json::json!({"safe": "demo", "action": "a.b.c"}),
        )
        .await;
        assert_eq!(r["result"]["isError"], true, "{r}");
        assert_eq!(
            text(&r),
            "the makinaX tools have no usable config: rpc_urls.base is not a URL"
        );
    }

    /// The embedded makinaX service is built without a signer, whatever the
    /// product's config says.
    #[test]
    fn the_makinax_config_carries_no_signer() {
        let src = r#"
[signer]
type = "private_key"
env = "TEST_PK_ENV"

[rpc_urls]
base = "http://127.0.0.1:1"
"#;
        let settings: Settings = toml::from_str(src).unwrap();
        assert!(
            !matches!(
                settings.makinax_config().signer,
                makinax::ext::SignerConfig::Unsigned
            ),
            "the fixture must configure a signer, or this test proves nothing"
        );
        let cfg = config(&settings, None);
        assert!(matches!(cfg.signer, makinax::ext::SignerConfig::Unsigned));
        assert_eq!(cfg.rpc_urls.len(), 1, "everything else is carried over");
    }

    /// The operator candidate comes from the keystore file's public address field. No passphrase
    /// is resolved and nothing is decrypted: the file has no ciphertext or passphrase source, so
    /// any call to either path would fail this test.
    #[test]
    fn the_operator_candidate_is_read_without_decrypting_anything() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("operator.json");
        std::fs::write(
            &path,
            r#"{"address":"1111111111111111111111111111111111111111","crypto":"not decryptable"}"#,
        )
        .unwrap();
        let src = format!(
            "[signer]\ntype = \"keystore\"\npath = {:?}\npassphrase_env = \"PS_D_NEVER_SET_PASSPHRASE\"\n",
            path.display().to_string()
        );
        let settings: Settings = toml::from_str(&src).unwrap();
        assert_eq!(
            signer_address(&settings),
            Some(alloy::primitives::address!(
                "1111111111111111111111111111111111111111"
            ))
        );
        assert!(std::env::var("PS_D_NEVER_SET_PASSPHRASE").is_err());
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(signer_address(&settings), None);
        let none: Settings = toml::from_str("").unwrap();
        assert_eq!(signer_address(&none), None);
    }

    /// A Safe with no `operator_address` names the signer as the operator candidate; an explicit
    /// one is never overridden.
    #[test]
    fn the_signer_is_the_operator_candidate_unless_the_config_names_one() {
        let src = r#"
[rpc_urls]
base = "http://127.0.0.1:1"

[safes.quick]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"

[safes.named]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
operator_address = "0x0000000000000000000000000000000000000004"
"#;
        let settings: Settings = toml::from_str(src).unwrap();
        let signer = alloy::primitives::address!("1111111111111111111111111111111111111111");
        let cfg = config(&settings, Some(signer));
        assert_eq!(cfg.modules["quick"].operator_address, Some(signer));
        assert_eq!(
            cfg.modules["named"].operator_address,
            Some(alloy::primitives::address!(
                "0000000000000000000000000000000000000004"
            ))
        );
        assert_eq!(
            config(&settings, None).modules["quick"].operator_address,
            None
        );
    }
}
