//! The release guard must exercise the built product, not just source strings.
#[test]
fn packaged_guidance_and_binary_agree_and_stale_skill_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let skill_dir = root.path().join("share/skills/orbit-onboarding");
    std::fs::create_dir_all(&skill_dir).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_orbit-mcp"),
        root.path().join("orbit-mcp"),
    )
    .unwrap();
    let skill = skill_dir.join("SKILL.md");
    let body = include_str!("../skills/orbit-onboarding/SKILL.md");
    std::fs::write(&skill, body).unwrap();
    let run = || {
        std::process::Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/scripts/onboarding-guidance-guard.py"
            ))
            .arg(root.path())
            .output()
            .unwrap()
    };
    let good = run();
    assert!(
        good.status.success(),
        "{}",
        String::from_utf8_lossy(&good.stderr)
    );
    let stale = body.replacen(
        &format!("version: {}", env!("CARGO_PKG_VERSION")),
        "version: 0.0.0-stale",
        1,
    );
    assert_ne!(
        stale, body,
        "onboarding source skill version must track crate"
    );
    std::fs::write(&skill, stale).unwrap();
    let bad = run();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("version differs"));
}
