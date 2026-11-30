#![cfg(unix)]

use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn wait_for(check: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !check() {
        assert!(Instant::now() < deadline, "lock-test barrier timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn lock_race_child() {
    let Ok(root) = std::env::var("ORBIT_LOCK_TEST_DIR") else {
        return;
    };
    let root = Path::new(&root);
    let pid = std::process::id();
    std::fs::write(root.join(format!("ready-{pid}")), "").unwrap();
    wait_for(|| root.join("start").exists());
    let role = orbit_mcp::single_instance::acquire(root);
    std::fs::write(
        root.join(format!("result-{pid}")),
        if role.is_acting() {
            "acting"
        } else {
            "observing"
        },
    )
    .unwrap();
    wait_for(|| root.join("stop").exists());
    orbit_mcp::single_instance::release(&role);
}

#[test]
fn simultaneous_startup_has_exactly_one_acting_process() {
    let dir = tempfile::tempdir().unwrap();
    let mut children = Vec::new();
    for _ in 0..12 {
        children.push(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "lock_race_child", "--nocapture"])
                .env("ORBIT_LOCK_TEST_DIR", dir.path())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
    }
    let count = |prefix: &str| {
        std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
            .count()
    };
    wait_for(|| count("ready-") == children.len());
    std::fs::write(dir.path().join("start"), "").unwrap();
    wait_for(|| count("result-") == children.len());
    let actors = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("result-"))
        .filter(|entry| std::fs::read_to_string(entry.path()).unwrap() == "acting")
        .count();
    std::fs::write(dir.path().join("stop"), "").unwrap();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    assert_eq!(
        actors, 1,
        "concurrent startup must not seat multiple pollers/signers"
    );
}
