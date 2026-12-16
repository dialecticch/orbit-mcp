//! Release names, version order, and who may ask for what.

use super::*;

fn v(s: &str) -> ReleaseVersion {
    ReleaseVersion::parse(s).unwrap_or_else(|| panic!("{s} should parse"))
}

#[test]
fn only_the_two_release_shapes_parse() {
    for ok in [
        "v0.1.3",
        "v0.1.3-rc.3",
        "v10.20.30",
        "v01.0.0",
        "v999999999.0.0-rc.999999999",
    ] {
        let tag = ReleaseTag::parse(ok).unwrap_or_else(|| panic!("{ok}"));
        // Rebuilt from the numbers, so a leading zero is normalised away.
        assert!(ReleaseTag::parse(&tag.to_string()).is_some());
    }
    for bad in [
        "",
        "v",
        "0.1.3",
        "V0.1.3",
        "v0.1",
        "v0.1.3.4",
        "v0.1.3-rc",
        "v0.1.3-rc.",
        "v0.1.3-rc1",
        "v0.1.3-RC.1",
        "v0.1.3-beta.1",
        "v0.1.3+build",
        "v0.1.3-rc.1-x",
        "v1234567890.0.0",
        "v+1.0.0",
        "v-1.0.0",
        " v0.1.3",
        "v0.1.3 ",
        "v0.1.3\n",
        "v0.1.3/../../x",
        "../../../../evil/repo/releases/download/v1",
        "v\u{0663}.1.3",
        "v０.1.3",
    ] {
        assert!(ReleaseTag::parse(bad).is_none(), "{bad:?} parsed");
    }
}

#[test]
fn a_stable_release_is_newer_than_its_release_candidates() {
    assert!(v("0.1.3-rc.3") < v("0.1.3"));
    assert!(v("0.1.3-rc.2") < v("0.1.3-rc.10"));
    assert!(v("0.1.2") < v("0.1.3-rc.1"));
    assert!(v("0.9.0") < v("0.10.0"));
    assert_eq!(v("01.0.0"), v("1.0.0"));
    assert_eq!(v("0.1.3-rc.3").to_string(), "0.1.3-rc.3");
}

#[test]
fn the_running_version_is_a_release_version() {
    assert_eq!(ReleaseVersion::running().to_string(), RUNNING_VERSION);
}

#[test]
fn the_agent_moves_forward_and_going_back_needs_the_owner() {
    let floor = vec!["--floor".to_string(), RUNNING_VERSION.to_string()];
    let latest = UpdateRequest::from_inputs(None, false).unwrap();
    assert!(!latest.needs_owner_yes());
    assert_eq!(latest.script_args(Caller::Agent).unwrap(), floor);
    // A release strictly newer than the running one, floored.
    let forward = UpdateRequest::from_inputs(Some("v99.0.0"), false).unwrap();
    assert!(!forward.needs_owner_yes());
    assert_eq!(
        forward.script_args(Caller::Agent).unwrap(),
        [
            vec!["--tag".to_string(), "v99.0.0".to_string()],
            floor.clone()
        ]
        .concat()
    );
    let running = format!("v{RUNNING_VERSION}");
    for request in [
        UpdateRequest::from_inputs(Some("v0.0.1"), false).unwrap(),
        UpdateRequest::from_inputs(Some(&running), false).unwrap(),
        UpdateRequest::from_inputs(None, true).unwrap(),
    ] {
        assert!(request.needs_owner_yes(), "{request:?}");
        let refusal = request.script_args(Caller::Agent).unwrap_err();
        assert_eq!(refusal.code, "owner_step_required", "{request:?}");
        assert!(
            refusal.message.contains("needs the owner's yes"),
            "{}",
            refusal.message
        );
        // What the owner is asked about names the running version.
        assert_eq!(request.owner_yes_binding()["running"], RUNNING_VERSION);
    }
}

#[test]
fn an_rc_is_older_than_its_stable_release_for_the_agent_too() {
    let r = ReleaseVersion::running();
    let stable = ReleaseTag(ReleaseVersion { rc: None, ..r });
    let request = UpdateRequest::Tag(stable);
    // Running an rc: its stable release is forward. Running a stable: equal.
    assert_eq!(request.needs_owner_yes(), r.rc.is_none());
    let earlier_rc = ReleaseTag(ReleaseVersion { rc: Some(0), ..r });
    assert!(UpdateRequest::Tag(earlier_rc).needs_owner_yes());
}

#[test]
fn no_owner_wording_names_the_owner_page_as_the_only_way() {
    for text in [OWNER_STEP, NEWEST_IS_OLDER, TAG_NOT_NEWER_INSTALLED] {
        assert!(!text.contains("owner page"), "{text}");
        assert!(text.contains("Nothing was changed") || text.contains("nothing was changed"));
    }
}

#[test]
fn the_owner_may_choose_any_release_or_go_back() {
    let tag = UpdateRequest::from_inputs(Some("v0.1.2"), false).unwrap();
    assert_eq!(
        tag.script_args(Caller::Owner).unwrap(),
        vec!["--tag".to_string(), "v0.1.2".to_string()]
    );
    let back = UpdateRequest::from_inputs(None, true).unwrap();
    assert_eq!(
        back.script_args(Caller::Owner).unwrap(),
        vec!["--rollback".to_string()]
    );
    let latest = UpdateRequest::from_inputs(None, false).unwrap();
    // "newest" is floored for the owner too.
    assert_eq!(
        latest.script_args(Caller::Owner).unwrap(),
        vec!["--floor".to_string(), RUNNING_VERSION.to_string()]
    );
}

#[test]
fn a_bad_name_is_refused_for_everyone_before_any_script() {
    let refusal = UpdateRequest::from_inputs(Some("v1.0.0/../../x"), false).unwrap_err();
    assert_eq!(refusal.code, "invalid_release_name");
    assert_eq!(
        UpdateRequest::from_inputs(Some("v1.0.0"), true)
            .unwrap_err()
            .code,
        "conflicting_request"
    );
}

#[test]
fn checked_script_args_rebuilds_or_refuses() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(
        checked_script_args(&s(&["--tag", "v01.2.3-rc.4"])).unwrap(),
        s(&["--tag", "v1.2.3-rc.4"])
    );
    assert_eq!(
        checked_script_args(&s(&[
            "--triple",
            "aarch64-apple-darwin",
            "--floor",
            "0.1.3"
        ]))
        .unwrap(),
        s(&["--triple", "aarch64-apple-darwin", "--floor", "0.1.3"])
    );
    assert_eq!(
        checked_script_args(&s(&["--rollback"])).unwrap(),
        s(&["--rollback"])
    );
    // The CLI's plain `self-update` is floored too; a named version or a
    // rollback is not.
    assert_eq!(
        checked_script_args(&[]).unwrap(),
        s(&["--floor", RUNNING_VERSION])
    );
    assert_eq!(
        checked_script_args(&s(&["--triple", "aarch64-apple-darwin"])).unwrap(),
        s(&[
            "--triple",
            "aarch64-apple-darwin",
            "--floor",
            RUNNING_VERSION
        ])
    );
    assert_eq!(
        checked_script_args(&s(&["--tag", "v0.0.1"])).unwrap(),
        s(&["--tag", "v0.0.1"])
    );
    for bad in [
        s(&["--tag"]),
        s(&["--tag", "../../../../evil/repo/releases/download/v1"]),
        s(&["--tag", "v1.0.0", "--rollback"]),
        s(&["--triple", "../../x"]),
        s(&["--floor", "latest"]),
        s(&["--print-url"]),
        s(&["v1.0.0"]),
    ] {
        assert!(checked_script_args(&bad).is_err(), "{bad:?} accepted");
    }
}

#[test]
fn run_self_update_refuses_a_bad_name_without_running_the_script() {
    let err = crate::host_ops::run_self_update(&[
        "--tag".to_string(),
        "../../../../evil/repo/releases/download/v1".to_string(),
    ])
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(
        err.to_string().contains("not an Orbit release name"),
        "{err}"
    );
}

#[test]
fn the_audit_row_names_who_what_and_how_it_ended() {
    assert_eq!(requested_label(None, false), "latest");
    assert_eq!(requested_label(None, true), "rollback");
    assert_eq!(requested_label(Some("v01.2.3"), false), "v1.2.3");
    // The raw input of a bad name is never written.
    assert_eq!(
        requested_label(Some("../../evil/repo/releases/download/v1"), false),
        "not a release name"
    );
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(
        requested_label_from_args(&s(&["--tag", "v0.1.2"])),
        "v0.1.2"
    );
    assert_eq!(requested_label_from_args(&s(&["--rollback"])), "rollback");
    assert_eq!(
        requested_label_from_args(&s(&["--tag"])),
        "not a release name"
    );
    assert_eq!(requested_label_from_args(&[]), "latest");

    let p = audit_params(Initiator::AgentMcp, "latest", &AttemptOutcome::Installed);
    assert_eq!(p["by"], "agent");
    assert_eq!(p["surface"], "mcp");
    assert_eq!(p["requested"], "latest");
    assert_eq!(p["outcome"], "installed");
    assert!(p["code"].is_null());
    let p = audit_params(
        Initiator::OwnerPage,
        "v0.1.2",
        &AttemptOutcome::Refused("invalid_release_name"),
    );
    assert_eq!(p["by"], "owner_page");
    assert_eq!(p["outcome"], "refused");
    assert_eq!(p["code"], "invalid_release_name");
    assert_eq!(
        audit_params(Initiator::AgentCli, "x", &AttemptOutcome::Failed)["outcome"],
        "failed"
    );
    assert_eq!(
        audit_params(Initiator::AgentCli, "x", &AttemptOutcome::Failed)["by"],
        "agent"
    );
    assert_eq!(
        audit_params(Initiator::OwnerPage, "x", &AttemptOutcome::Started)["outcome"],
        "started"
    );
}

#[cfg(unix)]
#[test]
fn the_run_maps_to_an_attempt_outcome() {
    use std::os::unix::process::ExitStatusExt;
    let st = |code: i32| Ok(std::process::ExitStatus::from_raw(code << 8));
    assert_eq!(AttemptOutcome::of_run(&st(0)), AttemptOutcome::Installed);
    assert_eq!(
        AttemptOutcome::of_run(&st(DOWNGRADE_EXIT)),
        AttemptOutcome::Refused("owner_step_required")
    );
    assert_eq!(
        AttemptOutcome::of_run(&st(LOCKED_EXIT)),
        AttemptOutcome::Refused("update_running")
    );
    assert_eq!(AttemptOutcome::of_run(&st(1)), AttemptOutcome::Failed);
    let err = |k| Err(std::io::Error::new(k, "x"));
    assert_eq!(
        AttemptOutcome::of_run(&err(std::io::ErrorKind::WouldBlock)),
        AttemptOutcome::Refused("update_running")
    );
    assert_eq!(
        AttemptOutcome::of_run(&err(std::io::ErrorKind::InvalidInput)),
        AttemptOutcome::Refused("invalid_release_name")
    );
    assert_eq!(
        AttemptOutcome::of_run(&err(std::io::ErrorKind::NotFound)),
        AttemptOutcome::Failed
    );
}

#[cfg(feature = "write")]
#[test]
fn every_attempt_is_one_row_in_the_audit_log() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audit.jsonl");
    let audit = crate::safety::AuditLog::open(&path).unwrap();
    audit_attempt(
        &audit,
        Initiator::AgentCli,
        "v0.1.2",
        &AttemptOutcome::Started,
    );
    audit_attempt(
        &audit,
        Initiator::AgentCli,
        "v0.1.2",
        &AttemptOutcome::Installed,
    );
    audit_attempt(
        &audit,
        Initiator::OwnerPage,
        "rollback",
        &AttemptOutcome::Refused("owner_origin_required"),
    );
    let rows: Vec<serde_json::Value> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    // The started row comes first, before anything can end the process.
    assert_eq!(rows[0]["outcome"], "update_started");
    let rows = &rows[1..];
    assert_eq!(rows[0]["tool"], "self_update");
    assert_eq!(rows[0]["outcome"], "executed");
    let p: serde_json::Value =
        serde_json::from_str(rows[0]["params_json"].as_str().unwrap()).unwrap();
    assert_eq!(
        (p["by"].as_str(), p["surface"].as_str()),
        (Some("agent"), Some("cli"))
    );
    assert_eq!(p["requested"], "v0.1.2");
    assert_eq!(rows[1]["outcome"], "refused");
    assert_eq!(rows[1]["error"], "owner_origin_required");
}

/// The updater runs with the allowlist only. The test runner's own environment
/// (CARGO_*, RUST_*, …) stands in for anything an MCP host might pass.
#[cfg(unix)]
#[test]
fn the_updater_runs_with_a_cleared_environment() {
    let dir = tempfile::tempdir().unwrap();
    let probe = dir.path().join("probe.sh");
    std::fs::write(&probe, "env\n").unwrap();
    let installed = crate::host_ops::InstalledOrbit {
        dir: dir.path().to_path_buf(),
        name: "orbit-mcp-readonly".into(),
    };
    let out = crate::host_ops::updater_command(&probe, &[], &installed)
        .output()
        .unwrap();
    assert!(out.status.success());
    let names: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, _)| k.to_string()))
        .collect();
    assert!(names.iter().any(|n| n == "PATH"), "PATH is kept: {names:?}");
    // The install to update and its variant come from this process.
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    for line in [
        format!("ORBIT_BIN_DIR={}", dir.path().display()),
        "ORBIT_BIN_NAME=orbit-mcp-readonly".into(),
        format!("ORBIT_VARIANT={}", crate::host_ops::VARIANT),
    ] {
        assert!(said.lines().any(|l| l == line), "{line}");
    }
    assert_eq!(
        crate::host_ops::VARIANT == "read-write",
        cfg!(feature = "write")
    );
    // Proxies pass; nothing that replaces the trust store.
    for proxy in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "NO_PROXY",
    ] {
        assert!(crate::host_ops::UPDATER_ENV.contains(&proxy), "{proxy}");
    }
    for trust in [
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_CA_BUNDLE",
        "BASH_ENV",
    ] {
        assert!(!crate::host_ops::UPDATER_ENV.contains(&trust), "{trust}");
    }
    // Non-vacuity: the runner has variables that must not pass.
    assert!(std::env::vars().any(|(k, _)| k.starts_with("CARGO")));
    for name in &names {
        // bash sets a few of its own (PWD, SHLVL, _).
        assert!(
            crate::host_ops::UPDATER_ENV.contains(&name.as_str())
                || ["PWD", "SHLVL", "_", "OLDPWD"].contains(&name.as_str())
                || ["ORBIT_BIN_DIR", "ORBIT_BIN_NAME", "ORBIT_VARIANT"].contains(&name.as_str()),
            "{name} reached the updater"
        );
    }
}

/// The update goes to the folder the running Orbit is in, under the name it has there.
#[cfg(unix)]
#[test]
fn the_running_orbit_is_the_one_that_is_updated() {
    use crate::host_ops::installed_orbit;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let unpacked = root.join("orbit 0.1.16");
    std::fs::create_dir_all(&unpacked).unwrap();
    for name in ["orbit-mcp", "orbit-mcp-readonly", "my-orbit"] {
        std::fs::write(unpacked.join(name), "x").unwrap();
    }
    for name in ["orbit-mcp", "orbit-mcp-readonly"] {
        let found = installed_orbit(&unpacked.join(name)).unwrap();
        assert_eq!(
            (found.dir.as_path(), found.name.as_str()),
            (unpacked.as_path(), name)
        );
    }
    // Started through a link: the real folder.
    let link = root.join("orbit-mcp");
    std::os::unix::fs::symlink(unpacked.join("orbit-mcp"), &link).unwrap();
    assert_eq!(installed_orbit(&link).unwrap().dir, unpacked);
    // Replaced by an earlier update while it runs.
    let replaced = unpacked.join("orbit-mcp (deleted)");
    let found = installed_orbit(&replaced).unwrap();
    assert_eq!(
        (found.dir, found.name.as_str()),
        (unpacked.clone(), "orbit-mcp")
    );
    // A file Orbit doesn't name, and a build from source, are left alone.
    assert!(installed_orbit(&unpacked.join("my-orbit")).is_err());
    let target = root.join("target/debug");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(root.join("target/CACHEDIR.TAG"), "").unwrap();
    std::fs::write(target.join("orbit-mcp"), "x").unwrap();
    // A cache tag alone (any cache folder above the install) is not a build.
    assert!(installed_orbit(&target.join("orbit-mcp")).is_ok());
    std::fs::write(root.join("target/.rustc_info.json"), "{}").unwrap();
    assert!(installed_orbit(&target.join("orbit-mcp")).is_err());
    // Gone back in this same process: the running file was renamed aside.
    let found = installed_orbit(&unpacked.join("orbit-mcp.rolledback")).unwrap();
    assert_eq!(
        (found.dir, found.name.as_str()),
        (unpacked.clone(), "orbit-mcp")
    );
}
