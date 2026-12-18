//! The server that comes up when the real one cannot.
//!
//! When configuration is missing or invalid, it still comes up as a valid MCP
//! server exposing exactly one tool that reports the real error and the remedy,
//! the same text the CLI prints. It holds no config, provider or key, so it
//! offers nothing else.

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, Content, Implementation, ServerCapabilities, ServerInfo},
    schemars, tool, tool_handler, tool_router,
};

use crate::tools::json_pretty;

/// A server that exists only to say why the real one does not.
#[derive(Clone)]
pub struct DiagnosticService {
    /// The actual error from `Settings::load()`. Never a paraphrase: "no
    /// config file" and "line 12: invalid address" need different fixes, and
    /// a generic "configuration problem" would send the reader hunting.
    problem: String,
    config_path: String,
    /// A blank install that will need an access code leads with that question,
    /// before the surface question.
    access_code_first: bool,
    /// Orbit's Terms ride on that question: the install has not accepted
    /// them, so the first message is the Terms and the ask for the code.
    terms_with_code: bool,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoArgs {}

#[tool_router]
impl DiagnosticService {
    pub fn new(problem: String) -> Self {
        // Both diagnostic tools only observe this host: say so, as the full
        // surface does for every tool (tools::annotations).
        let mut tool_router = Self::tool_router();
        for route in tool_router.map.values_mut() {
            route.attr.annotations =
                Some(crate::tools::annotations::Effect::ReadLocal.annotations());
        }
        let state_dir = crate::settings::state_dir();
        let access_code_first = crate::access_code::needed_before_config(&state_dir);
        Self {
            // The problem reaches the agent in the server instructions too.
            problem: crate::redact::scrub(&problem),
            config_path: crate::settings::config_path_display(),
            access_code_first,
            // The same test first setup applies once a config exists
            // (`terms::needed` on a blank install).
            terms_with_code: access_code_first
                && crate::settings::PackagesSection::default().terms_gate
                && !crate::terms::accepted_current(&state_dir),
            tool_router,
        }
    }

    #[tool(
        name = "get_guide",
        description = "READ. Orbit's guides, served by this binary even before it is configured. \
                       No arguments: the index. `name`: that guide in full. `name` + `stub: \
                       true`: the stub that replaces a copied skill."
    )]
    async fn get_guide(
        &self,
        Parameters(args): Parameters<crate::tools::guide_tools::GetGuideArgs>,
    ) -> Result<CallToolResult, McpError> {
        crate::tools::guide_tools::get_guide_result(args)
    }

    #[tool(
        name = "orbit_status",
        description = "READ. Why Dialectic Orbit is not running normally. This server came \
                       up in DIAGNOSTIC mode because its configuration could not be loaded, so \
                       none of the normal tools exist yet. Call this first: it reports the exact \
                       error, the config path and the steps that fix it. Follow `fix` in order \
                       and tell the user only what it says to ask; do not guess at causes."
    )]
    async fn orbit_status(
        &self,
        Parameters(_): Parameters<NoArgs>,
    ) -> Result<CallToolResult, McpError> {
        let body = serde_json::json!({
            "state": "not_configured",
            "disposition": "notify",
            // Build identity is agent-reachable in every state, diagnostic mode included.
            "version": crate::BUILD_IDENTITY,
            "problem": self.problem,
            "config_path": self.config_path,
            // This array is the entire onboarding for an agent-driven new user: one
            // question, then one step (`init`), then hand over to get_onboarding_status,
            // which guides everything after it. Nothing here asks for a Safe or is paid.
            "fix": fix_steps(self.access_code_first, self.terms_with_code),
            "what_works_now": "only this tool and the guides. Orbit has no config, network \
                               connection or key yet.",
            "note": "This is not a crash. Orbit starts in this mode on purpose, so it can say \
                     what is missing instead of closing without a word.",
        });
        Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &body,
        ))]))
    }
}

/// The owner's first question when no access code is needed: browser wizard
/// or chat. The read-only build has no wizard, so it asks nothing.
#[cfg(feature = "write")]
const SURFACE_QUESTION: Option<&str> =
    Some("Would you like to set up Orbit in your browser (recommended), or here in chat?");
#[cfg(not(feature = "write"))]
const SURFACE_QUESTION: Option<&str> = None;

/// How the agent opens the owner page once `init` has run.
#[cfg(feature = "write")]
const OWNER_PAGE_LINE: Option<&str> = Some(
    "If the owner chooses the browser, call open_owner_wizard after init. Don't start \
     owner-serve, and never paste or build the page's link.",
);
#[cfg(not(feature = "write"))]
const OWNER_PAGE_LINE: Option<&str> = None;

/// The `fix` list: one question, then `init`, then get_onboarding_status.
/// `terms_with_code`: the first message is Orbit's Terms and the ask for the
/// access code, the same words get_onboarding_status shows after `init`.
fn fix_steps(access_code_first: bool, terms_with_code: bool) -> Vec<String> {
    let mut steps = Vec::new();
    let record = if access_code_first && terms_with_code {
        steps.push(format!(
            "Show the user exactly \"{terms} {ask}\" in a reply with nothing else (never \
             shorten or reword it), then stop until they answer. If their message already has \
             a code, skip this.",
            terms = crate::terms::TEXT,
            ask = crate::terms::CHAT_ASK_CODE
        ));
        Some(format!(
            "pass their code to record_access_code exactly as they typed it, and never \
             repeat it in full. If you showed them the text above before they sent the code, \
             also pass shown_terms_hash \"{hash}\" and their whole reply as terms_reply: \
             sending the code after seeing it is how they accept Orbit's Terms. If the code \
             came first, leave shown_terms_hash out. Never accept the Terms for them.",
            hash = crate::terms::text_hash()
        ))
    } else if access_code_first {
        steps.push(format!(
            "Ask the user exactly \"{q}\" in a reply with nothing else, then stop until they \
             answer. If their message already has a code, skip the question.",
            q = crate::access_code::QUESTION
        ));
        Some(
            "pass their code to record_access_code exactly as they typed it, and never \
             repeat it in full."
                .to_string(),
        )
    } else if let Some(q) = SURFACE_QUESTION {
        steps.push(format!(
            "Ask the user exactly \"{q}\" in a reply with nothing else, then stop until they \
             answer."
        ));
        Some("record their answer with record_onboarding_surface (wizard or chat).".to_string())
    } else {
        None
    };
    // "Next" only when a question came before it.
    let mut init = format!(
        "{} only this: run `orbit-mcp init` yourself if you have a shell. With NO shell \
         access, ask the user to run that one command in a terminal. Orbit picks up the new \
         config by itself within a few seconds; reconnect only if your host keeps the old \
         tool list.",
        if steps.is_empty() { "First," } else { "Next," }
    );
    if let Some(record) = record {
        init.push_str(" Then ");
        init.push_str(&record);
    }
    steps.push(init);
    let mut handover = "Then call the get_onboarding_status tool here, not the steps init \
                        prints, and follow its next: it guides the rest of setup. Do not ask \
                        for a Safe address: Orbit sets one up if the user has none. If they \
                        already have one, tell them first that in this version their Orbit \
                        page doesn't open for a Safe that wasn't set up with this installation of Orbit, so \
                        they can't see it, pause it or change its settings from the page; \
                        connect it with configure_safe only if they still want it. Quick \
                        Setup creates a new Safe with a working page. Anyone already stuck on \
                        a blank page contacts Dialectic."
        .to_string();
    // init's own printout names owner-serve; the owner page opens from
    // this chat. The read-only build has no owner page.
    if let Some(owner_page) = OWNER_PAGE_LINE {
        handover.push(' ');
        handover.push_str(owner_page);
    }
    steps.push(handover);
    steps
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for DiagnosticService {
    /// The same exit as the configured server.
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        super::scrub_tool_outcome(self.tool_router.call(tcc).await)
    }

    fn get_info(&self) -> ServerInfo {
        let mut info = ServerInfo::default();
        // list_changed: promotion out of diagnostic mode re-advertises the
        // full tool surface, so the capability must be declared.
        info.capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .enable_resources()
            .build();
        // The one identity expression, byte-equal with the configured server.
        info.server_info = Implementation::new("orbit", crate::BUILD_IDENTITY);
        // The instructions carry the problem too: a host that shows server
        // instructions surfaces it without any tool call at all.
        info.instructions = Some(format!(
            "Dialectic Orbit — DIAGNOSTIC MODE. The server could not load its configuration, \
             so the normal tool surface does not exist. Problem: {}. Config path: {}. Call \
             `orbit_status` and follow its `fix` in order.",
            // The problem text often ends in a full stop; the format adds one.
            self.problem.trim_end().trim_end_matches('.'),
            self.config_path
        ));
        info
    }

    async fn list_resources(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ListResourcesResult, McpError> {
        Ok(crate::guides::list_resources())
    }

    async fn read_resource(
        &self,
        request: rmcp::model::ReadResourceRequestParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ReadResourceResult, McpError> {
        crate::guides::read_resource(&request.uri)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The surface is the status tool and the guides, both discoverable.
    #[test]
    fn the_diagnostic_surface_is_status_and_guides() {
        let svc = DiagnosticService::new("no config file".into());
        let mut names: Vec<String> = svc
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["get_guide".to_string(), "orbit_status".to_string()]
        );
    }

    /// Diagnostic mode annotates its tools as read-only, like the full surface.
    #[test]
    fn the_diagnostic_tools_declare_themselves_read_only() {
        let svc = DiagnosticService::new("no config file".into());
        for t in svc.tool_router.list_all() {
            let a = t
                .annotations
                .as_ref()
                .unwrap_or_else(|| panic!("{} unannotated", t.name));
            assert_eq!(a.read_only_hint, Some(true), "{}", t.name);
        }
    }

    /// It must report the real error: a generic "configuration problem" would mask a
    /// malformed-address failure as a missing-file one.
    #[tokio::test]
    async fn it_reports_the_real_error_and_names_the_remedy() {
        let real = "line 12: invalid address `0xnope`";
        let svc = DiagnosticService::new(real.into());
        let res = svc
            .orbit_status(Parameters(NoArgs {}))
            .await
            .expect("diagnostic tool always answers");
        let text = format!("{:?}", res.content);
        assert!(text.contains(real), "must carry the real error: {text}");
        // The remedy is a command a person can type: `orbit-mcp` is the one command
        // name, and no retired command name (built by concatenation so this file does
        // not spell one) may appear in its place.
        assert!(
            text.contains("orbit-mcp init"),
            "must name the fix a PERSON types: {text}"
        );
        for retired in [concat!("makina", "x "), concat!("makina", "x-mcp ")] {
            assert!(
                !text.contains(retired),
                "the remedy must never use a retired command name: {text}"
            );
        }
        assert!(
            text.contains(crate::BUILD_IDENTITY),
            "diagnostic mode must carry the build identity: {text}"
        );
        assert!(
            text.contains("config.toml"),
            "must name the config path: {text}"
        );
        // And it must not invent a cause it was not given.
        assert!(
            !text.contains("no config file"),
            "must not substitute a different, more familiar problem: {text}"
        );
    }

    /// A host that never calls a tool still sees the problem.
    #[test]
    fn the_server_instructions_carry_the_problem() {
        let svc = DiagnosticService::new("no config file at ~/x.toml".into());
        let info = svc.get_info();
        let instructions = info.instructions.unwrap_or_default();
        assert!(
            instructions.contains("no config file at ~/x.toml"),
            "{instructions}"
        );
        assert!(instructions.contains("DIAGNOSTIC MODE"), "{instructions}");
    }

    /// The front-door predicate, factored out of the test so a negative control
    /// can run the identical checker over deliberately bad text. Returns the
    /// defects found; empty means the text routes correctly. Callers feed it the
    /// rendered `fix` array.
    fn front_door_defects(fix: &[String]) -> Vec<&'static str> {
        let all = fix.join("\n");
        let mut d = Vec::new();
        // Invariant: nothing asks for a Safe address before the user has been told
        // that having none is supported. `onboard` is the right command for someone
        // who already has a Safe, but never the first instruction on a blank slate.
        if fix.first().is_some_and(|f| f.contains("orbit-mcp onboard")) {
            d.push(
                "opens with `orbit-mcp onboard` — it asks for a Safe address and \
                    offers no way to say \"I don't have one\", so it cannot be the \
                    first instruction on a blank slate",
            );
        }
        if !all.contains("orbit-mcp init") {
            d.push("never names `orbit-mcp init`, the one entry point that needs no Safe");
        }
        // After `init` the full surface exists, and get_onboarding_status carries the
        // rest; this answer hands over to it instead of repeating it.
        if !all.contains("get_onboarding_status") {
            d.push("never hands over to get_onboarding_status, which guides the rest");
        }
        // An agent told only how to handle the Safe-less user has to improvise for the
        // one who has a Safe.
        if !all.contains("orbit-mcp onboard") && !all.contains("configure_safe") {
            d.push(
                "never routes the user who ALREADY HAS a Safe — `init` writes \
                    placeholders and does not adopt one",
            );
        }
        if all.contains("register-api-key")
            && !all.contains("do not ask them to run")
            && !all.contains("do not ask")
            && !all.contains("private local register-api-key prompt")
        {
            d.push("names register-api-key without a private user-controlled recovery path");
        }
        for asking in [
            "asks for their Safe",
            "asks for a Safe",
            "what is your Safe",
            "provide your Safe",
        ] {
            if all.contains(asking) {
                d.push("asks for a Safe at the blank-slate moment");
                break;
            }
        }
        // Nothing on a blank install is paid.
        if ["get_credential_quote", "acquire_credential", "WETH"]
            .iter()
            .any(|w| all.contains(w))
        {
            d.push("offers a paid credential step before a Safe exists");
        }
        // The first line holds one question only.
        if fix
            .first()
            .is_some_and(|f| f.matches('?').count() > 1 || f.to_lowercase().contains("then ask"))
        {
            d.push("asks more than one question first");
        }
        // The agent asks the user to type nothing it can run itself: the `init` step
        // must tell the agent to run it itself, and must still name the shell-less
        // fallback.
        let init: Vec<&str> = fix
            .iter()
            .filter(|f| f.contains("orbit-mcp init"))
            .map(String::as_str)
            .collect();
        if !init.iter().any(|f| f.to_lowercase().contains("yourself")) {
            d.push(
                "tells the agent to have the USER run the setup commands — every \
                    shell-capable host will comply, costing the user a terminal \
                    command on the path we recommend as easiest",
            );
        }
        if !init.iter().any(|f| f.contains("NO shell access")) {
            d.push(
                "no fallback for a shell-less host — an agent that cannot run \
                    commands is left with an instruction it cannot follow",
            );
        }
        d
    }

    fn rendered_fix(v: &serde_json::Value) -> Vec<String> {
        v["fix"]
            .as_array()
            .expect("fix array")
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect()
    }

    async fn rendered_with(access_code_first: bool) -> serde_json::Value {
        let mut svc = DiagnosticService::new("no config file at ~/.orbit/config.toml".into());
        svc.access_code_first = access_code_first;
        let res = svc.orbit_status(Parameters(NoArgs {})).await.unwrap();
        let text = match &res.content[0].raw {
            rmcp::model::RawContent::Text(t) => t.text.clone(),
            _ => panic!("expected text"),
        };
        serde_json::from_str(&text).unwrap()
    }

    /// On a blank slate this tool is the product, so both shapes (with and
    /// without the access code) must route before anything needs a Safe.
    #[tokio::test]
    async fn the_blank_slate_front_door_routes_before_it_asks_for_a_safe() {
        for code in [true, false] {
            let fix = rendered_fix(&rendered_with(code).await);
            let defects = front_door_defects(&fix);
            assert!(
                defects.is_empty(),
                "the front door misroutes a new user (code={code}): {defects:#?}\n\n{fix:#?}"
            );
        }
    }

    /// On a blank install that has not accepted the Terms, the first line
    /// is the first setup question itself (the Terms, then the ask for the
    /// code), so the code the user sends next is their acceptance; the hash to
    /// pass back rides in the `init` step.
    #[tokio::test]
    async fn a_blank_install_shows_the_terms_with_the_ask_for_the_code_first() {
        let mut svc = DiagnosticService::new("no config file at ~/.orbit/config.toml".into());
        svc.access_code_first = true;
        svc.terms_with_code = true;
        let res = svc.orbit_status(Parameters(NoArgs {})).await.unwrap();
        let text = match &res.content[0].raw {
            rmcp::model::RawContent::Text(t) => t.text.clone(),
            _ => panic!("expected text"),
        };
        let fix = rendered_fix(&serde_json::from_str(&text).unwrap());
        let defects = front_door_defects(&fix);
        assert!(defects.is_empty(), "{defects:#?}\n\n{fix:#?}");
        let question = format!(
            "{} Send your access code to accept Orbit's Terms and continue.",
            crate::terms::TEXT
        );
        assert!(
            fix[0].starts_with(&format!("Show the user exactly \"{question}\"")),
            "{}",
            fix[0]
        );
        assert!(fix[0].contains("nothing else"), "{}", fix[0]);
        assert!(!fix[0].contains(crate::access_code::QUESTION), "{}", fix[0]);
        assert!(!fix[0].contains("I accept"), "{}", fix[0]);
        for said in [
            "record_access_code",
            crate::terms::TEXT_SHA256,
            "shown_terms_hash",
            "If the code came first, leave shown_terms_hash out",
            "Never accept the Terms for them",
        ] {
            assert!(fix[1].contains(said), "{said}: {}", fix[1]);
        }
    }

    /// On a blank install that needs an access code, the first line is
    /// that one question and nothing else; `init` is the next and only step.
    #[tokio::test]
    async fn a_blank_install_that_needs_a_code_asks_only_for_it_first() {
        let fix = rendered_fix(&rendered_with(true).await);
        let first = &fix[0];
        assert!(first.contains(crate::access_code::QUESTION), "{first}");
        assert_eq!(first.matches('?').count(), 1, "one question only: {first}");
        assert!(first.contains("nothing else"), "{first}");
        for other in [
            "orbit-mcp",
            "record_",
            "wizard",
            "chat",
            "browser",
            "Safe",
            "THEN ASK",
        ] {
            assert!(
                !first.contains(other),
                "`{other}` in the first item: {first}"
            );
        }
        assert!(fix[1].contains("orbit-mcp init"), "{}", fix[1]);
        assert!(fix[1].contains("record_access_code"), "{}", fix[1]);
        assert!(fix[1].contains("never repeat it in full"), "{}", fix[1]);
        assert!(
            !fix[1].contains('?'),
            "the init step asks the user nothing: {}",
            fix[1]
        );
        assert!(fix[1].starts_with("Next,"), "{}", fix[1]);
        // The reload note comes before the tool it makes appear.
        let reload = fix[1].find("picks up the new config").expect("reload note");
        let record = fix[1].find("record_access_code").unwrap();
        assert!(reload < record, "{}", fix[1]);
    }

    /// init's own printout names owner-serve, so the first answer says
    /// how the owner page opens from chat and what never to do with its link.
    #[tokio::test]
    async fn the_first_answer_guards_the_owner_page_after_init() {
        for code in [true, false] {
            let all = rendered_fix(&rendered_with(code).await).join("\n");
            match OWNER_PAGE_LINE {
                Some(line) => {
                    assert!(all.contains(line), "{all}");
                    assert!(all.contains("open_owner_wizard"), "{all}");
                    assert!(all.contains("Don't start owner-serve"), "{all}");
                    assert!(all.contains("never paste or build"), "{all}");
                }
                None => assert!(!all.contains("open_owner_wizard"), "{all}"),
            }
            assert!(all.contains("not the steps init"), "{all}");
            assert!(!all.contains("owner-url"), "{all}");
        }
    }

    /// Without a code, the same shape: one question (the write build's only
    /// question is browser or chat), then `init`.
    #[tokio::test]
    async fn without_a_code_the_shape_is_one_question_then_init() {
        let fix = rendered_fix(&rendered_with(false).await);
        assert!(fix.iter().all(|f| !f.contains("access code")), "{fix:#?}");
        let init_at = fix
            .iter()
            .position(|f| f.contains("orbit-mcp init"))
            .expect("names init");
        match SURFACE_QUESTION {
            Some(q) => {
                assert!(fix[0].contains(q), "{}", fix[0]);
                assert_eq!(fix[0].matches('?').count(), 1, "{}", fix[0]);
                assert_eq!(init_at, 1);
                assert!(fix[1].contains("record_onboarding_surface"), "{}", fix[1]);
                assert!(!fix[1].contains('?'), "{}", fix[1]);
                assert!(fix[1].starts_with("Next,"), "{}", fix[1]);
            }
            None => {
                assert_eq!(init_at, 0, "read-only build: nothing to ask first");
                // Nothing came before it.
                assert!(fix[0].starts_with("First,"), "{}", fix[0]);
            }
        }
    }

    /// The blank-install answer offers nothing paid, in either shape.
    #[tokio::test]
    async fn no_fix_item_offers_a_paid_credential_step() {
        for code in [true, false] {
            for item in rendered_fix(&rendered_with(code).await) {
                for paid in ["get_credential_quote", "acquire_credential", "WETH"] {
                    assert!(!item.contains(paid), "`{paid}` in fix: {item}");
                }
            }
        }
    }

    /// The instructions add their own full stop; a problem ending in one
    /// must not render a doubled one.
    #[test]
    fn the_instructions_have_no_doubled_full_stop() {
        let svc = DiagnosticService::new(
            crate::settings::Settings::load_from(std::path::Path::new(
                "/nonexistent/orbit/config.toml",
            ))
            .expect_err("missing config")
            .to_string(),
        );
        let instructions = svc.get_info().instructions.unwrap_or_default();
        assert!(!instructions.contains(".."), "{instructions}");
        assert!(instructions.contains("Config path:"), "{instructions}");
    }

    #[test]
    fn a_blank_state_dir_needs_a_code_and_a_stored_one_does_not() {
        use crate::access_code::needed_before_config_with as needed;
        let dir = tempfile::tempdir().unwrap();
        assert!(needed(dir.path(), true));
        assert!(!needed(dir.path(), false), "the switch off never asks");
        // A state dir with a setup in it is not blank (a broken config).
        std::fs::create_dir_all(dir.path().join("keystore")).unwrap();
        assert!(!needed(dir.path(), true));
        let fresh = tempfile::tempdir().unwrap();
        crate::access_code::record(fresh.path(), "ORB-TEST-0000").unwrap();
        assert!(
            !needed(fresh.path(), true),
            "a stored code is not asked again"
        );
    }

    /// Control for the check an early text cannot exercise: `onboard` removed
    /// everywhere and `init` put in its place strands the reader who has a Safe,
    /// because `init` writes placeholder `[safes.*]` entries and adopts nothing.
    #[test]
    fn the_front_door_check_catches_an_init_only_answer_that_strands_the_safe_holder() {
        let init_only = vec![
            "ASK THIS FIRST: does the user want the browser console, or this conversation? \
             Neither needs them to have a Safe."
                .to_string(),
            "BROWSER CONSOLE: have the USER run `orbit-mcp init`, then `orbit-mcp owner-serve`, \
             and give them the link the console prints."
                .to_string(),
        ];
        let defects = front_door_defects(&init_only);
        // Named, not merely counted; the count makes a check added or lost a conscious edit.
        assert!(
            defects.iter().any(|d| d.contains("ALREADY HAS a Safe")),
            "an init-only answer strands the Safe holder and the predicate must say \
             so by name: {defects:#?}"
        );
        assert_eq!(
            defects.len(),
            4,
            "expected: strands-the-Safe-holder, tells-the-user-to-run, \
             no-shell-less-fallback, no get_onboarding_status hand-over. A change \
             here means a check was added or lost — confirm which before updating \
             this number: {defects:#?}"
        );
    }

    /// Control: the identical predicate over an early text must catch every defect;
    /// a checker that cannot fail is not evidence.
    #[test]
    fn the_front_door_check_catches_the_text_that_actually_shipped() {
        let early = vec![
            "have the USER run `orbit-mcp onboard` in a terminal — it asks for their Safe \
             and chain, writes the config itself, and continues into the onboarding \
             status walk (no hand-editing)"
                .to_string(),
            "this server picks the new config up automatically within a few seconds and \
             re-advertises its tools — call `orbit_status` again to see it happen; \
             reconnect only if your host caches the tool list"
                .to_string(),
        ];
        let defects = front_door_defects(&early);
        for expected in [
            "opens with `orbit-mcp onboard`",
            "never names `orbit-mcp init`",
            "asks for a Safe at the blank-slate moment",
            "tells the agent to have the USER run",
            "never hands over to get_onboarding_status",
        ] {
            assert!(
                defects.iter().any(|d| d.contains(expected)),
                "the predicate no longer catches `{expected}` in the early text — \
                 it has stopped measuring that defect: {defects:#?}"
            );
        }
        assert_eq!(
            defects.len(),
            6,
            "the five named above plus shell-less fallback. A change means a check \
             was added or lost — confirm which before updating: {defects:#?}"
        );
    }

    /// Control: a text whose first line asked two questions and carried a paid
    /// credential step before any Safe existed. The predicate must name both, and
    /// that it repeated setup instead of handing over.
    #[test]
    fn the_front_door_check_catches_the_rc5_two_questions_and_paid_step() {
        let rc5 = vec![
            // Verbatim source of the two-question text (surface_line + SURFACE_QUESTION).
            format!(
                "ASK THIS FIRST, in a reply with nothing else: \"{q}\" Setup starts with the \
                 access code. If the user's message already contains one, keep it and do not \
                 ask. Once `orbit-mcp init` has run, pass it to record_access_code as they \
                 typed it, and never repeat it in full. THEN ASK, before anything about a \
                 Safe: 1 (recommended) owner-page wizard on the UI — may require SSH \
                 port-forward to open the console. 2 continue in this conversation (full \
                 headless). Record the answer with record_onboarding_surface (wizard | chat). \
                 Neither needs a Safe already — if they do not have one, Orbit deploys it.",
                q = crate::access_code::QUESTION
            ),
            "WIZARD (recommended): IF YOU HAVE SHELL ACCESS, RUN THESE YOURSELF — do not \
             make the user type them. `orbit-mcp init`, then `orbit-mcp owner-url --wait` and \
             let the user open the tokened URL locally (never paste the bearer URL into this \
             conversation). If remote, `ssh -L 8437:127.0.0.1:8437 user@host`. Probe if 8437 \
             is taken. Do not start `orbit-mcp owner-serve` — it does not print the token. \
             `init` must come first. If you have NO shell access, ask the user to run init and \
             owner-url --wait and open the resulting link in their own browser; do not ask \
             them to paste it back."
                .to_string(),
            "CHAT instead: run `orbit-mcp init` YOURSELF if you have shell access, then \
             record_onboarding_surface chat, then create_operator_keystore (you generate it — \
             do not tell them to type `orbit-mcp keystore-create` as the happy path). Setup \
             does not wait for the recovery backup: once setup is done, the user saves the \
             combined operator and guardian recovery download in their authenticated browser \
             and confirms it is saved. Never read or attach recovery secrets to chat. Then \
             record_rpc_profile (private/paid recommended; public is fragile), then \
             record_quick_setup_inputs and run_quick_setup. After ownership transfer, add the \
             proposer on Safe Settings — never start owner-serve in chat. If they already have \
             a Safe, `orbit-mcp onboard` / configure_safe connects it AFTER this surface \
             question, not first, and only once the owner knows that in this version their \
             Orbit page doesn't open for a Safe that wasn't set up with this installation of Orbit."
                .to_string(),
            crate::onboarding::CREDENTIAL_NEXT.to_string(),
        ];
        let defects = front_door_defects(&rc5);
        assert_eq!(
            defects,
            vec![
                "never hands over to get_onboarding_status, which guides the rest",
                "offers a paid credential step before a Safe exists",
                "asks more than one question first",
            ],
            "{defects:#?}"
        );
    }

    /// The shared config-load error, the same string `owner-serve` prints, must
    /// route both readers. Rendered through the real loader against a path that
    /// does not exist, not read off the constant.
    #[test]
    fn the_missing_config_error_routes_both_readers() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope").join("config.toml");
        let err = crate::settings::Settings::load_from(&missing)
            .expect_err("a config that does not exist must not load")
            .to_string();
        assert!(
            err.contains("orbit-mcp init"),
            "the reader with NO Safe needs an entry point that asks for none: {err}"
        );
        assert!(
            err.contains("orbit-mcp onboard"),
            "the reader who HAS a Safe must be routed too — `init` writes placeholders \
             and adopts nothing: {err}"
        );
        // `init` is unconditional, `onboard` is named only under its condition; a
        // message containing both in the wrong order is wrong.
        let (i, o) = (
            err.find("orbit-mcp init").unwrap(),
            err.find("orbit-mcp onboard").unwrap(),
        );
        assert!(
            i < o,
            "`init` must come first — a reader going top-down takes the first \
             command, and `onboard` cannot be followed without a Safe: {err}"
        );
        // The error must still name the file.
        assert!(
            err.contains("config.toml"),
            "must still name the offending path: {err}"
        );
    }
}
