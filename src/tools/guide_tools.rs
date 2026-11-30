//! `get_guide`: serves the guides through a tool, which every host supports.

use rmcp::{
    ErrorData as McpError,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, Content},
    schemars, tool, tool_router,
};
use serde::Deserialize;

use super::{Service, json_pretty};

#[derive(Debug, Deserialize, schemars::JsonSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct GetGuideArgs {
    /// A guide name from the index, for example `orbit-onboarding`. Omit it
    /// to list every guide.
    pub name: Option<String>,
    /// With `name`: return the short stub that replaces a copied skill of
    /// that name in an agent app's skills folder, instead of the guide.
    pub stub: Option<bool>,
}

pub(crate) fn get_guide_result(args: GetGuideArgs) -> Result<CallToolResult, McpError> {
    let Some(name) = args.name else {
        return Ok(CallToolResult::success(vec![Content::text(json_pretty(
            &crate::guides::index(),
        ))]));
    };
    let guide = crate::guides::find(&name).ok_or_else(|| {
        let known: Vec<&str> = crate::guides::GUIDES.iter().map(|g| g.name).collect();
        McpError::invalid_params(
            format!("unknown guide `{name}`; known guides: {}", known.join(", ")),
            None,
        )
    })?;
    let body = if args.stub.unwrap_or(false) {
        serde_json::json!({
            "name": guide.name,
            "stub": guide.stub(),
            "install": "Replace the SKILL.md of the copied skill with this name in this agent \
                        app's skills folder with the stub text, or delete the copy. Orbit never \
                        writes that folder itself.",
        })
    } else {
        serde_json::json!({
            "name": guide.name,
            "orbit_version": crate::BUILD_IDENTITY,
            "guide": guide.body(),
        })
    };
    Ok(CallToolResult::success(vec![Content::text(json_pretty(
        &body,
    ))]))
}

#[tool_router(router = guide_tool_router, vis = "pub(crate)")]
impl Service {
    #[tool(
        description = "READ. Orbit's guides (setup, portfolio, verification and knowledge), \
                       served by the running Orbit so they always match this version. No \
                       arguments: the index (name, description). `name`: that guide in full; \
                       follow it. These supersede any orbit-* skill copied into an agent app's \
                       skills folder. `name` + `stub: true`: the short stub that replaces such \
                       a copy."
    )]
    pub(crate) async fn get_guide(
        &self,
        Parameters(args): Parameters<GetGuideArgs>,
    ) -> Result<CallToolResult, McpError> {
        get_guide_result(args)
    }
}
