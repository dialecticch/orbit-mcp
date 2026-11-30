//! **Nothing required at boot may be producible only by the booted product.**
//!
//! A server with nothing but a Safe address and an RPC endpoint must reach a booting state:
//! boot must not require a rootfile only the booted Orbit can compose.
//!
//! This is checked at the SETTINGS + SERVICE-CONSTRUCTION layer, not a mocked
//! unit, because the dependency lives in `Service::new`.

use std::io::Write;

fn write_config(dir: &std::path::Path, body: &str) -> std::path::PathBuf {
    let path = dir.join("config.toml");
    let mut f = std::fs::File::create(&path).unwrap();
    f.write_all(body.as_bytes()).unwrap();
    path
}

/// The minimum a new user can have: a Safe, its module, and a public RPC. No rootfile:
/// rootfiles are per-Safe and per-composition, so none can exist yet.
const DAY_ONE: &str = r#"
[mcp]
mode = "read-only"

[rpc_urls]
base = "http://127.0.0.1:59999"

[safes.my-safe]
chain = "base"
safe = "0x5aFE00000000000000000000000000000000A001"
module = "0x5AfE00000000000000000000000000000000b001"
default_context = true
"#;

#[test]
fn a_config_with_no_rootfile_loads() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(dir.path(), DAY_ONE);
    let settings = orbit_mcp::settings::Settings::load_from(&path).unwrap_or_else(|e| {
        panic!(
            "day-one config must load. A REQUIRED `rootfile` field is the first half of the \
             bootstrap deadlock — the only thing that produces a rootfile is compose_root, \
             which lives inside the server this config is trying to start: {e}"
        )
    });
    let safe = settings.machines.get("my-safe").expect("safe parsed");
    assert!(
        safe.rootfile.is_none(),
        "the day-one config declares no rootfile, and that must stay representable"
    );
}

/// Settings deserialize and `Service::new` must not die reading a file that cannot exist yet.
///
/// The RPC endpoint here is deliberately dead: boot must not depend on a
/// reachable chain either.
#[tokio::test]
async fn a_safe_with_no_rootfile_reaches_a_booting_server() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(dir.path(), DAY_ONE);
    let mut settings = orbit_mcp::settings::Settings::load_from(&path).unwrap();
    // Keep all state inside the tempdir.
    settings.mcp.position_index_db = dir.path().join("index.db");
    settings.mcp.audit_log = dir.path().join("audit.log");
    settings.packages.dir = Some(dir.path().join("packages"));

    let service = orbit_mcp::tools::Service::new(settings)
        .await
        .unwrap_or_else(|e| {
            panic!(
                "a safe with no rootfile must boot UNROOTED, not abort construction. \
             Booting is the only way to reach compose_root, which is the only thing that \
             produces the rootfile this would have demanded: {e}"
            )
        });
    drop(service);
}

/// The unrooted server must advertise the way out and the execution tools too, because
/// they refuse per Safe instead of being hidden.
///
/// Hiding is not gating: `has_any_root` is an `any()` over all libraries, a hidden tool
/// misleads the agent about what is possible, and the router is built once, so a Safe that
/// becomes rooted would stay un-actionable until a restart.
/// **Listing is still not walking.** The route is exercised by
/// `tools::tests::package_tools::the_route_out_of_unrooted_can_actually_be_walked`
/// and `no_bootstrap_tool_demands_the_library_it_exists_to_create`; the refusal
/// is proven by `an_unrooted_safe_is_refused_per_safe_with_the_way_out`.
#[tokio::test]
async fn the_unrooted_server_advertises_the_way_out_and_refuses_per_safe() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_config(dir.path(), DAY_ONE);
    let mut settings = orbit_mcp::settings::Settings::load_from(&path).unwrap();
    settings.mcp.position_index_db = dir.path().join("index.db");
    settings.mcp.audit_log = dir.path().join("audit.log");
    settings.packages.dir = Some(dir.path().join("packages"));

    let service = orbit_mcp::tools::Service::new(settings).await.unwrap();
    let offered: std::collections::BTreeSet<String> =
        service.offered_tool_names().into_iter().collect();

    // The path out must be walkable.
    for needed in [
        "verify_setup",    // tells you WHERE you are
        "list_packages",   // choose
        "install_package", // record
        "compose_root",    // produce the rootfile
        "refresh_state",   // adopt it
    ] {
        assert!(
            offered.contains(needed),
            "`{needed}` is part of the only route out of unrooted, but is not offered: {offered:?}"
        );
    }

    // Execution tools are advertised, and refuse per safe when called:
    // a refusal names the safe
    // and the remedy.
    #[cfg(feature = "write")]
    for exposed in ["simulate_action", "execute_action"] {
        assert!(
            offered.contains(exposed),
            "`{exposed}` must stay visible — the gate is now a per-call, per-safe refusal, not \
             router narrowing, because narrowing gated per SERVER and let a rooted safe unlock \
             writes against an unrooted one: {offered:?}"
        );
    }
}

/// A rootfile that IS configured but unreadable is a different situation from
/// none at all, and the difference has to survive to the operator: "you have
/// no root yet" and "your rootfile path is wrong" have different fixes.
#[tokio::test]
async fn a_broken_rootfile_boots_unrooted_carrying_the_real_error() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope.toml");
    let body = format!("{DAY_ONE}rootfile = \"local:{}\"\n", missing.display());
    let path = write_config(dir.path(), &body);
    let mut settings = orbit_mcp::settings::Settings::load_from(&path).unwrap();
    settings.mcp.position_index_db = dir.path().join("index.db");
    settings.mcp.audit_log = dir.path().join("audit.log");
    settings.packages.dir = Some(dir.path().join("packages"));

    let service = orbit_mcp::tools::Service::new(settings).await.expect(
        "an unreadable rootfile must not abort boot either — the agent has to be alive to say so",
    );
    let why = service
        .unrooted_reason("my-safe")
        .expect("the safe is unrooted, so a reason must exist");
    assert!(
        why.contains("nope.toml"),
        "the reason must name the actual path that failed, not a generic message: {why}"
    );
    assert!(
        !why.contains("no `rootfile` configured"),
        "a CONFIGURED-but-broken rootfile must not be reported as 'none configured' — that \
         sends the operator to add a line they already have: {why}"
    );
}
