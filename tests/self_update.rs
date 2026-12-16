//! Self-update happy path, checksum abort, missing artifact, rollback and idempotence against a
//! local artifact source. The fake binaries are scripts printing the real version format; cargo is
//! never invoked.

use std::path::Path;
use std::process::Command;

fn write_fake_bin(dir: &Path, name: &str, version_line: &str) {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\necho \"{version_line}\"\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// The BUILD-INFO a release puts in its tarball, derived from the fixture's version line
/// `… <version> (<commit>) [<variant>]`; the updater identifies a verified download by it.
pub fn build_info(version_line: &str) -> String {
    let variant = version_line
        .rsplit_once('[')
        .and_then(|(_, v)| v.strip_suffix(']'))
        .unwrap_or("read-write");
    let (head, commit) = version_line
        .rsplit_once(" (")
        .map(|(h, c)| (h, c.split(')').next().unwrap_or("")))
        .unwrap_or((version_line, ""));
    let version = head.rsplit(' ').next().unwrap_or("");
    format!(
        "tag=v{version}\nversion={version}\ncommit={commit}\nvariant={variant}\ntriple=aarch64-apple-darwin\n"
    )
}

/// Build a release-dir fixture: artifact tar.xz + SHA256SUMS.
fn make_release(dir: &Path, version_line: &str) {
    let stage = dir.join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::write(stage.join("BUILD-INFO"), build_info(version_line)).unwrap();
    write_fake_bin(&stage, "orbit-mcp", version_line);
    write_fake_bin(&stage, "orbit-watchdog", version_line);
    std::fs::create_dir_all(stage.join("share/skills/orbit-onboarding")).unwrap();
    std::fs::write(
        stage.join("share/skills/orbit-onboarding/SKILL.md"),
        version_line,
    )
    .unwrap();
    let mut archive = Command::new("tar");
    archive
        .args(["-cJf", "orbit-mcp-aarch64-apple-darwin.tar.xz", "-C"])
        .arg(&stage)
        .args(["orbit-mcp", "orbit-watchdog", "share", "BUILD-INFO"]);
    let ok = archive.current_dir(dir).status().unwrap();
    assert!(ok.success());
    let sums = Command::new("sh")
        .arg("-c")
        .arg("(command -v sha256sum >/dev/null && sha256sum orbit-mcp-aarch64-apple-darwin.tar.xz) || shasum -a 256 orbit-mcp-aarch64-apple-darwin.tar.xz")
        .current_dir(dir)
        .output()
        .unwrap();
    std::fs::write(dir.join("SHA256SUMS"), sums.stdout).unwrap();
}

fn make_base_release(dir: &Path, kit: &str, commit: &str) {
    use sha2::{Digest, Sha256};
    let stage = dir.join("stage");
    std::fs::create_dir_all(stage.join("share/base-anvil")).unwrap();
    write_fake_bin(
        &stage.join("share/base-anvil"),
        "orbit-base-anvil",
        &format!("anvil Version: fixture\nCommit SHA: {commit}"),
    );
    let hash = hex::encode(Sha256::digest(
        std::fs::read(stage.join("share/base-anvil/orbit-base-anvil")).unwrap(),
    ));
    std::fs::write(stage.join("share/base-anvil/BUILD-INFO"), format!("version=fixture\nsource_commit={commit}\ntriple=aarch64-apple-darwin\nbinary_sha256={hash}\n")).unwrap();
    make_release(dir, kit);
}

#[test]
fn bundled_base_clean_upgrade_repair_rollback_preserves_stock_anvil() {
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("first");
    let second = tmp.path().join("second");
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_fake_bin(&bin, "anvil", "stock untouched");
    let stock = std::fs::read(bin.join("anvil")).unwrap();
    let old = "11".repeat(20);
    let new = "22".repeat(20);
    make_base_release(&first, "orbit-mcp 0.6.0 (abc123def456) [read-write]", &old);
    let (ok, text) = run_update(&first, &bin, &["--tag", "v0.6.0"], "abc123def456");
    assert!(ok, "{text}");
    let old_bytes = std::fs::read(bin.join("orbit-base-anvil")).unwrap();
    make_base_release(&second, "orbit-mcp 0.6.1 (def123abc456) [read-write]", &new);
    let (ok, text) = run_update(&second, &bin, &["--tag", "v0.6.1"], "def123abc456");
    assert!(ok, "{text}");
    assert_eq!(
        std::fs::read(bin.join("../share/orbit-mcp.prev/base-anvil/orbit-base-anvil")).unwrap(),
        old_bytes
    );
    let new_bytes = std::fs::read(bin.join("orbit-base-anvil")).unwrap();
    assert_ne!(old_bytes, new_bytes);
    // Same Orbit version still repairs a missing dependency, preserving rollback.
    std::fs::remove_file(bin.join("orbit-base-anvil")).unwrap();
    let (ok, text) = run_update(&second, &bin, &["--tag", "v0.6.1"], "def123abc456");
    assert!(ok && text.contains("Base backend ready"), "{text}");
    assert_eq!(
        std::fs::read(bin.join("orbit-base-anvil")).unwrap(),
        new_bytes
    );
    assert_eq!(
        std::fs::read(bin.join("../share/orbit-mcp.prev/base-anvil/orbit-base-anvil")).unwrap(),
        old_bytes
    );
    let (ok, text) = run_update(&second, &bin, &["--rollback"], "def123abc456");
    assert!(ok, "{text}");
    assert_eq!(
        std::fs::read(bin.join("orbit-base-anvil")).unwrap(),
        old_bytes
    );
    assert_eq!(std::fs::read(bin.join("anvil")).unwrap(), stock);
}

#[test]
fn bundled_base_resolves_a_relative_custom_share_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    let bin = tmp.path().join("bin");
    make_base_release(
        &release,
        "orbit-mcp 0.6.0 (abc123def456) [read-write]",
        &"11".repeat(20),
    );
    let result = Command::new("bash")
        .arg(format!(
            "{}/scripts/self-update.sh",
            env!("CARGO_MANIFEST_DIR")
        ))
        .args(["--triple", "aarch64-apple-darwin", "--tag", "v0.6.0"])
        .current_dir(tmp.path())
        .env("ORBIT_UPDATE_SOURCE", &release)
        .env("ORBIT_BIN_DIR", &bin)
        .env("ORBIT_SHARE_DIR", "custom-share")
        .env("ORBIT_SKIP_SERVICES", "1")
        .env("ORBIT_EXPECT_SHA", "abc123def456")
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let runtime = bin.join("orbit-base-anvil");
    assert!(runtime.is_file(), "installed backend link must resolve");
    assert_eq!(
        runtime.canonicalize().unwrap(),
        tmp.path()
            .join("custom-share/base-anvil/orbit-base-anvil")
            .canonicalize()
            .unwrap()
    );
}

#[test]
fn invalid_base_receipt_refuses_before_any_installed_binary_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_fake_bin(&bin, "orbit-mcp", "orbit-mcp 0.5.0 (old) [read-write]");
    write_fake_bin(&bin, "orbit-base-anvil", "old dependency");
    let old = std::fs::read(bin.join("orbit-mcp")).unwrap();
    let kit = "orbit-mcp 0.6.0 (abc123def456) [read-write]";
    make_base_release(&release, kit, &"11".repeat(20));
    let info = release.join("stage/share/base-anvil/BUILD-INFO");
    std::fs::write(
        &info,
        format!(
            "source_commit={}\ntriple=aarch64-apple-darwin\nbinary_sha256={}\n",
            "11".repeat(20),
            "00".repeat(32)
        ),
    )
    .unwrap();
    make_release(&release, kit); // Outer archive checksum remains valid.
    let (ok, text) = run_update(&release, &bin, &["--tag", "v0.6.0"], "abc123def456");
    assert!(
        !ok && text.contains("Base backend checksum mismatch"),
        "{text}"
    );
    assert_eq!(std::fs::read(bin.join("orbit-mcp")).unwrap(), old);
    assert!(!bin.join("orbit-mcp.prev").exists());
    std::fs::remove_file(info).unwrap();
    make_release(&release, kit);
    let (ok, text) = run_update(&release, &bin, &["--tag", "v0.6.0"], "abc123def456");
    assert!(!ok && text.contains("incomplete bundled Base"), "{text}");
    assert_eq!(std::fs::read(bin.join("orbit-mcp")).unwrap(), old);
}

fn run_update(source: &Path, bin: &Path, extra: &[&str], expect_sha: &str) -> (bool, String) {
    let script = format!("{}/scripts/self-update.sh", env!("CARGO_MANIFEST_DIR"));
    let out = Command::new("bash")
        .arg(script)
        // The fixture fabricates the darwin artifact regardless of host; pin the triple so every
        // runner exercises the same artifact.
        .args(["--triple", "aarch64-apple-darwin"])
        .args(extra)
        .env("ORBIT_UPDATE_SOURCE", source)
        .env("ORBIT_BIN_DIR", bin)
        .env("ORBIT_SKIP_SERVICES", "1")
        .env("ORBIT_EXPECT_SHA", expect_sha)
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

/// Build a read-only release fixture whose tarball carries `bin_name` (`orbit-mcp-readonly` or
/// `orbit-mcp`).
fn make_readonly_release(dir: &Path, bin_name: &str, version_line: &str) {
    let stage = dir.join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    write_fake_bin(&stage, bin_name, version_line);
    std::fs::write(stage.join("BUILD-INFO"), build_info(version_line)).unwrap();
    let ok = Command::new("tar")
        .args([
            "-cJf",
            "orbit-mcp-readonly-aarch64-apple-darwin.tar.xz",
            "-C",
        ])
        .arg(&stage)
        .args([bin_name, "BUILD-INFO"])
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(ok.success());
    let sums = Command::new("sh")
        .arg("-c")
        .arg("(command -v sha256sum >/dev/null && sha256sum orbit-mcp-readonly-aarch64-apple-darwin.tar.xz) || shasum -a 256 orbit-mcp-readonly-aarch64-apple-darwin.tar.xz")
        .current_dir(dir)
        .output()
        .unwrap();
    std::fs::write(dir.join("SHA256SUMS"), sums.stdout).unwrap();
}

/// The read-only artifact's binary is extracted by name under either layout; the installed command
/// is `orbit-mcp` either way.
#[test]
fn a_readonly_update_works_with_either_artifact_layout() {
    for (label, bin_name) in [
        ("post-AM2 (distinct name)", "orbit-mcp-readonly"),
        ("pre-AM2 (canonical name)", "orbit-mcp"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let release = tmp.path().join("release");
        std::fs::create_dir_all(&release).unwrap();
        let bin = tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();

        let version_line = "orbit-mcp (Dialectic Orbit) 0.6.0 (abc123def456) [read-only]";
        make_readonly_release(&release, bin_name, version_line);

        let script = format!("{}/scripts/self-update.sh", env!("CARGO_MANIFEST_DIR"));
        let out = Command::new("bash")
            .arg(script)
            .args(["--triple", "aarch64-apple-darwin"])
            .args(["--tag", "v0.6.0"])
            .env("ORBIT_UPDATE_SOURCE", &release)
            .env("ORBIT_BIN_DIR", &bin)
            .env("ORBIT_SKIP_SERVICES", "1")
            .env("ORBIT_EXPECT_SHA", "abc123def456")
            // Without an installed binary the script defaults to read-write and would select the
            // wrong artifact.
            .env("ORBIT_VARIANT", "read-only")
            .output()
            .unwrap();
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success(),
            "{label}: read-only self-update FAILED — this is the silent, delayed defect \
             AM2 could have shipped:\n{text}"
        );

        // The installed command is canonical whichever name the artifact used.
        let installed = bin.join("orbit-mcp");
        assert!(
            installed.is_file(),
            "{label}: nothing was installed as `orbit-mcp`; bin dir holds {:?}",
            std::fs::read_dir(&bin)
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.file_name()))
                .collect::<Vec<_>>()
        );
        let reported = Command::new(&installed).output().unwrap();
        assert!(
            String::from_utf8_lossy(&reported.stdout).contains("[read-only]"),
            "{label}: the installed binary must still be the read-only variant"
        );
        // The artifact-named binary is not left in the bin dir; the command surface is `orbit-mcp`.
        assert!(
            !bin.join("orbit-mcp-readonly").exists(),
            "{label}: the artifact name leaked into the install dir"
        );
    }
}

/// A read-write binary arriving under the read-only artifact name aborts before the swap; the
/// bracket assertion, not the filename, decides the variant.
#[test]
fn a_readonly_appliance_still_refuses_a_read_write_payload() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    std::fs::create_dir_all(&release).unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();

    // Correct artifact name, correct file name, WRONG variant inside.
    make_readonly_release(
        &release,
        "orbit-mcp-readonly",
        "orbit-mcp (Dialectic Orbit) 0.6.0 (abc123def456) [read-write]",
    );

    let script = format!("{}/scripts/self-update.sh", env!("CARGO_MANIFEST_DIR"));
    let out = Command::new("bash")
        .arg(script)
        .args(["--triple", "aarch64-apple-darwin"])
        .args(["--tag", "v0.6.0"])
        .env("ORBIT_UPDATE_SOURCE", &release)
        .env("ORBIT_BIN_DIR", &bin)
        .env("ORBIT_SKIP_SERVICES", "1")
        .env("ORBIT_EXPECT_SHA", "abc123def456")
        .env("ORBIT_VARIANT", "read-only")
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "a read-only appliance must never be promoted to a signing build by its updater:\n{text}"
    );
    assert!(
        text.contains("cross-variant update REFUSED"),
        "and it must say why:\n{text}"
    );
    assert!(
        !bin.join("orbit-mcp").exists(),
        "nothing may be swapped in when the variant check fails"
    );
}

#[test]
fn self_update_happy_checksum_missing_rollback_idempotent() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    std::fs::create_dir_all(&release).unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // The fixture reports the tag's full version, suffix included, as a real build of `v9.9.9-rc.1`
    // does.
    let v99 = "orbit-mcp (Dialectic Orbit) 9.9.9-rc.1 (deadbeef12345) [read-write]";
    make_release(&release, v99);
    // Pre-existing "old" binary to be superseded (and rolled back to).
    write_fake_bin(
        &bin,
        "orbit-mcp",
        "orbit-mcp (Dialectic Orbit) 9.9.8 (oldsha) [read-write]",
    );
    write_fake_bin(&bin, "orbit-watchdog", "old");
    let old_skill = tmp
        .path()
        .join("share/orbit-mcp/skills/orbit-onboarding/SKILL.md");
    std::fs::create_dir_all(old_skill.parent().unwrap()).unwrap();
    std::fs::write(&old_skill, "9.9.8 guidance").unwrap();

    // Happy path: swap + prev kept + running version printed.
    let (ok, out) = run_update(&release, &bin, &["--tag", "v9.9.9-rc.1"], "deadbeef1234");
    assert!(ok, "{out}");
    assert!(
        out.contains("running: orbit-mcp (Dialectic Orbit) 9.9.9"),
        "{out}"
    );
    assert!(
        bin.join("orbit-mcp.prev").exists(),
        "previous kept for rollback"
    );
    assert!(
        !out.contains("cargo"),
        "no compile anywhere in the flow: {out}"
    );

    let skill = tmp
        .path()
        .join("share/orbit-mcp/skills/orbit-onboarding/SKILL.md");
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), v99);
    // Repair a stale host bundle even when the binary is already current.
    std::fs::write(&skill, "stale rc.16 instructions").unwrap();
    // Idempotent binary update also refreshes bundled guidance.
    let (ok, out) = run_update(&release, &bin, &["--tag", "v9.9.9-rc.1"], "deadbeef1234");
    assert!(ok, "{out}");
    assert!(out.contains("up to date"), "{out}");
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), v99);

    // Rollback: one command restores *.prev.
    let (ok, out) = run_update(&release, &bin, &["--rollback"], "");
    assert!(ok, "{out}");
    assert!(out.contains("9.9.8"), "version reverted: {out}");
    assert_eq!(
        std::fs::read_to_string(&skill).unwrap(),
        "9.9.8 guidance",
        "same-version repair must preserve the previous version's bundle for rollback"
    );

    // Checksum mismatch: hard abort, original binary intact.
    let current = std::fs::read(bin.join("orbit-mcp")).unwrap();
    std::fs::write(
        release.join("SHA256SUMS"),
        "0000000000000000000000000000000000000000000000000000000000000000  orbit-mcp-aarch64-apple-darwin.tar.xz\n",
    )
    .unwrap();
    let (ok, out) = run_update(&release, &bin, &["--tag", "v9.9.9-rc.1"], "deadbeef1234");
    assert!(!ok);
    assert!(out.contains("checksum mismatch"), "{out}");
    assert!(out.contains("ABORTING"), "{out}");
    assert_eq!(
        std::fs::read(bin.join("orbit-mcp")).unwrap(),
        current,
        "nothing swapped"
    );

    // Artifact missing: clear retry message, NEVER a source-build fallback.
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let (ok, out) = run_update(&empty, &bin, &["--tag", "v9.9.9-rc.1"], "");
    assert!(!ok);
    assert!(out.contains("no prebuilt artifact"), "{out}");
    assert!(out.contains("never compile"), "{out}");

    // Version-mismatch guard: artifact claiming the wrong version → abort
    // before the swap.
    let wrong = tmp.path().join("wrong");
    std::fs::create_dir_all(&wrong).unwrap();
    make_release(
        &wrong,
        "orbit-mcp (Dialectic Orbit) 1.0.0 (whatever) [read-write]",
    );
    let (ok, out) = run_update(&wrong, &bin, &["--tag", "v9.9.9-rc.1"], "");
    assert!(!ok);
    assert!(out.contains("expected version 9.9.9-rc.1"), "{out}");
}

/// `self-update --tag` with a prerelease tag installs: the expected version keeps the suffix
/// (`9.9.9-rc.1`), matching what the build reports.
#[test]
fn an_rc_tag_installs_when_explicitly_opted_into() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    std::fs::create_dir_all(&release).unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    make_release(
        &release,
        "orbit-mcp (Dialectic Orbit) 0.7.0-rc.1 (deadbeef12345) [read-write]",
    );
    write_fake_bin(
        &bin,
        "orbit-mcp",
        "orbit-mcp (Dialectic Orbit) 0.6.3 (oldsha) [read-write]",
    );
    write_fake_bin(&bin, "orbit-watchdog", "old");

    let (ok, out) = run_update(&release, &bin, &["--tag", "v0.7.0-rc.1"], "deadbeef1234");
    assert!(
        ok,
        "opting into a prerelease with an explicit --tag must install it — it is how a \
         non-Homebrew install picks a specific prerelease:\n{out}"
    );
    assert!(
        out.contains("running: orbit-mcp (Dialectic Orbit) 0.7.0-rc.1"),
        "the swapped binary must be the RC that was asked for:\n{out}"
    );

    // Non-vacuity: a binary reporting the base version is not the RC and is refused.
    let wrong = tmp.path().join("wrong");
    std::fs::create_dir_all(&wrong).unwrap();
    make_release(
        &wrong,
        "orbit-mcp (Dialectic Orbit) 0.7.0 (deadbeef12345) [read-write]",
    );
    let (ok, out) = run_update(&wrong, &bin, &["--tag", "v0.7.0-rc.1"], "");
    assert!(
        !ok,
        "a binary reporting 0.7.0 is not the artifact for v0.7.0-rc.1 and must abort:\n{out}"
    );
    assert!(out.contains("expected version 0.7.0-rc.1"), "{out}");
}

/// A read-only install's update path never selects or swaps in the write artifact: selection asks
/// for the readonly artifact, and a cross-variant stage aborts at the swap-time bracket check.
#[test]
fn a_read_only_install_never_receives_the_write_artifact() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    std::fs::create_dir_all(&release).unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // The release fixture publishes ONLY the write artifact.
    make_release(
        &release,
        "orbit-mcp (Dialectic Orbit) 9.9.9 (deadbeef12345) [read-write]",
    );
    // The installed binary is READ-ONLY.
    write_fake_bin(
        &bin,
        "orbit-mcp",
        "orbit-mcp (Dialectic Orbit) 9.9.8 (oldsha) [read-only]",
    );

    // Selection: the read-only install asks for orbit-mcp-readonly-*.tar.xz,
    // which this release does not carry — refused, nothing swapped.
    let (ok, text) = run_update(&release, &bin, &["--tag", "v9.9.9"], "deadbeef12345");
    assert!(
        !ok,
        "a read-only install must not accept a write-only release:\n{text}"
    );
    assert!(
        text.contains("orbit-mcp-readonly-"),
        "the readonly artifact name must be the one requested:\n{text}"
    );
    let still = std::fs::read_to_string(bin.join("orbit-mcp")).unwrap();
    assert!(still.contains("[read-only]"), "binary must be untouched");

    // Forcing ORBIT_VARIANT=read-only against the same release still refuses: no readonly
    // artifact exists to serve a mislabeled swap.
    let script = format!("{}/scripts/self-update.sh", env!("CARGO_MANIFEST_DIR"));
    let out = Command::new("bash")
        .arg(&script)
        .args(["--triple", "aarch64-apple-darwin", "--tag", "v9.9.9"])
        .env("ORBIT_UPDATE_SOURCE", &release)
        .env("ORBIT_BIN_DIR", &bin)
        .env("ORBIT_SKIP_SERVICES", "1")
        .env("ORBIT_EXPECT_SHA", "deadbeef12345")
        .env("ORBIT_VARIANT", "read-only")
        .output()
        .unwrap();
    assert!(!out.status.success());
}

/// A release whose "readonly" artifact contains a read-write binary is refused by the variant its
/// BUILD-INFO names, never by running the staged binary; the old binary stays untouched.
#[test]
fn a_mislabeled_cross_variant_artifact_aborts_before_the_swap() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    std::fs::create_dir_all(&release).unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // Fabricate a "readonly" artifact whose binary reports [read-write].
    let stage = release.join("stage-ro");
    std::fs::create_dir_all(&stage).unwrap();
    let mislabeled = "orbit-mcp (Dialectic Orbit) 9.9.9 (deadbeef12345) [read-write]";
    write_fake_bin(&stage, "orbit-mcp", mislabeled);
    std::fs::write(stage.join("BUILD-INFO"), build_info(mislabeled)).unwrap();
    let art = "orbit-mcp-readonly-aarch64-apple-darwin.tar.xz";
    assert!(
        Command::new("tar")
            .args(["-cJf", art, "-C"])
            .arg(&stage)
            .args(["orbit-mcp", "BUILD-INFO"])
            .current_dir(&release)
            .status()
            .unwrap()
            .success()
    );
    let sums = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "(command -v sha256sum >/dev/null && sha256sum {art}) || shasum -a 256 {art}"
        ))
        .current_dir(&release)
        .output()
        .unwrap();
    std::fs::write(release.join("SHA256SUMS"), sums.stdout).unwrap();
    write_fake_bin(
        &bin,
        "orbit-mcp",
        "orbit-mcp (Dialectic Orbit) 9.9.8 (oldsha) [read-only]",
    );

    let (ok, text) = run_update(&release, &bin, &["--tag", "v9.9.9"], "deadbeef12345");
    assert!(!ok, "mislabeled cross-variant artifact must abort:\n{text}");
    assert!(text.contains("cross-variant"), "{text}");
    let still = std::fs::read_to_string(bin.join("orbit-mcp")).unwrap();
    assert!(still.contains("[read-only]"), "binary must be untouched");
}

// ── Which release `self-update` picks when no --tag is given ─────────────────
//
// With only prereleases published it falls back to the newest release in the public list, and a
// stable release wins whenever one exists. These run the real script against a stubbed `curl` and
// stop at ORBIT_PRINT_URL, so nothing is downloaded.

const DIST: &str = "dialecticch/homebrew-orbit";

/// Run the updater with no `--tag`. `latest` is where `/releases/latest`
/// ends up (empty: the request fails); `list` is the releases API body (None:
/// that request fails). Returns (ok, stdout, stderr).
fn resolve_without_tag(latest: &str, list: Option<&str>) -> (bool, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let stub = tmp.path().join("stub");
    std::fs::create_dir_all(&stub).unwrap();
    let list_file = tmp.path().join("releases.json");
    if let Some(body) = list {
        std::fs::write(&list_file, body).unwrap();
    }
    let curl = stub.join("curl");
    std::fs::write(
        &curl,
        r#"#!/bin/sh
url=""
for a in "$@"; do case "$a" in http*) url="$a" ;; esac; done
case "$url" in
  */releases/latest)
    [ -n "$STUB_LATEST" ] || exit 22
    printf '%s' "$STUB_LATEST" ;;
  https://api.github.com/*)
    [ -f "$STUB_LIST" ] || exit 22
    cat "$STUB_LIST" ;;
  *) exit 22 ;;
esac
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&curl, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let script = format!("{}/scripts/self-update.sh", env!("CARGO_MANIFEST_DIR"));
    let out = Command::new("bash")
        .arg(script)
        .args(["--triple", "aarch64-apple-darwin"])
        .env("ORBIT_PRINT_URL", "1")
        .env("ORBIT_BIN_DIR", tmp.path().join("bin"))
        .env("ORBIT_SKIP_SERVICES", "1")
        .env("STUB_LATEST", latest)
        .env("STUB_LIST", &list_file)
        // The stub first; no Homebrew on PATH, so a developer's own brew
        // install cannot turn this into a "run brew upgrade" refusal.
        .env("PATH", format!("{}:/usr/bin:/bin", stub.display()))
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).trim().to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn download_url(tag: &str) -> String {
    format!(
        "https://github.com/{DIST}/releases/download/{tag}/orbit-mcp-aarch64-apple-darwin.tar.xz"
    )
}

/// A pretty-printed releases list, newest first: (tag, prerelease).
fn releases(list: &[(&str, bool)]) -> String {
    let items: Vec<String> = list
        .iter()
        .map(|(tag, pre)| {
            format!(
                "  {{\n    \"url\": \"https://api.github.com/repos/{DIST}/releases/1\",\n    \
                 \"tag_name\": \"{tag}\",\n    \"name\": \"{tag}\",\n    \"draft\": false,\n    \
                 \"prerelease\": {pre},\n    \"body\": \"Prebuilt binaries, notes, more.\"\n  }}"
            )
        })
        .collect();
    format!("[\n{}\n]\n", items.join(",\n"))
}

#[test]
fn with_only_prereleases_it_updates_to_the_newest_one() {
    // GitHub's `/releases/latest` lands on the list page when nothing stable exists.
    let (ok, url, err) = resolve_without_tag(
        &format!("https://github.com/{DIST}/releases"),
        Some(&releases(&[("v0.1.0-rc.2", true), ("v0.1.0-rc.1", true)])),
    );
    assert!(ok, "an rc-only repo must be updatable:\n{err}");
    assert_eq!(url, download_url("v0.1.0-rc.2"), "{err}");
    // Said plainly, once, without internals.
    assert!(err.contains("No stable release yet"), "{err}");
    for technical in ["ERROR", "api.github.com", "curl", "json"] {
        assert!(
            !err.contains(technical),
            "user-facing text carries `{technical}`:\n{err}"
        );
    }

    // The same list compacted onto one line resolves identically.
    let compact: String = releases(&[("v0.1.0-rc.1", true)])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let (ok, url, err) = resolve_without_tag(
        &format!("https://github.com/{DIST}/releases"),
        Some(&compact),
    );
    assert!(ok, "{err}");
    assert_eq!(url, download_url("v0.1.0-rc.1"));
}

#[test]
fn with_a_stable_release_it_picks_the_stable_one() {
    let list = releases(&[
        ("v0.2.0-rc.1", true),
        ("v0.1.0", false),
        ("v0.1.0-rc.1", true),
    ]);

    // The normal route: `/releases/latest` names the stable release.
    let (ok, url, err) = resolve_without_tag(
        &format!("https://github.com/{DIST}/releases/tag/v0.1.0"),
        Some(&list),
    );
    assert!(ok, "{err}");
    assert_eq!(url, download_url("v0.1.0"), "{err}");
    assert!(!err.contains("No stable release yet"), "{err}");

    // The redirect failing must not move anyone onto the newer prerelease:
    // the list's stable release still wins.
    let (ok, url, err) = resolve_without_tag("", Some(&list));
    assert!(ok, "{err}");
    assert_eq!(
        url,
        download_url("v0.1.0"),
        "a stable release exists, so the newer prerelease must not be picked:\n{err}"
    );
    assert!(!err.contains("No stable release yet"), "{err}");
}

#[test]
fn with_no_release_reachable_it_fails_plainly() {
    for (latest, list) in [
        (
            format!("https://github.com/{DIST}/releases"),
            Some("[]\n".to_string()),
        ),
        (String::new(), None),
    ] {
        let (ok, url, err) = resolve_without_tag(&latest, list.as_deref());
        assert!(!ok, "nothing to update to, yet it resolved {url}");
        assert!(
            err.contains("Could not find a release to update to"),
            "the failure must say what happened in plain words:\n{err}"
        );
        for technical in ["ERROR", "api.github.com", "curl", "releases/latest"] {
            assert!(
                !err.contains(technical),
                "user-facing text carries `{technical}`:\n{err}"
            );
        }
    }
}

/// Selection is by version rather than list order: a higher rc number beats lower ones wherever
/// they sit, and tags of any other shape are ignored.
#[test]
fn the_newest_prerelease_is_chosen_by_version_not_list_order() {
    let only_rcs = format!("https://github.com/{DIST}/releases");
    for order in [
        [
            ("v0.1.0-rc.1", true),
            ("v0.1.0-rc.10", true),
            ("v0.1.0-rc.2", true),
        ],
        [
            ("v0.1.0-rc.2", true),
            ("v0.1.0-rc.1", true),
            ("v0.1.0-rc.10", true),
        ],
        [
            ("v0.1.0-rc.10", true),
            ("v0.1.0-rc.2", true),
            ("v0.1.0-rc.1", true),
        ],
    ] {
        let (ok, url, err) = resolve_without_tag(&only_rcs, Some(&releases(&order)));
        assert!(ok, "{order:?}: {err}");
        assert_eq!(url, download_url("v0.1.0-rc.10"), "{order:?}: {err}");
    }
    // Every numeric part counts: 0.10.0 prereleases are newer than 0.9.0 prereleases.
    let (ok, url, err) = resolve_without_tag(
        &only_rcs,
        Some(&releases(&[("v0.9.0-rc.3", true), ("v0.10.0-rc.1", true)])),
    );
    assert!(ok, "{err}");
    assert_eq!(url, download_url("v0.10.0-rc.1"), "{err}");
    // Unparseable tags are skipped, not chosen, even when listed first.
    let (ok, url, err) = resolve_without_tag(
        &only_rcs,
        Some(&releases(&[
            ("nightly", true),
            ("v0.1.0-beta", true),
            ("v0.1.0-rc.2", true),
        ])),
    );
    assert!(ok, "{err}");
    assert_eq!(url, download_url("v0.1.0-rc.2"), "{err}");
    // None parses: the same plain failure as an empty list.
    let (ok, url, err) = resolve_without_tag(
        &only_rcs,
        Some(&releases(&[("nightly", true), ("v1.2", false)])),
    );
    assert!(!ok, "nothing parses, yet it resolved {url}");
    assert!(
        err.contains("Could not find a release to update to"),
        "{err}"
    );
}

/// A stable release wins over any prerelease, however new, and among stable
/// releases the highest version wins, in any list order.
#[test]
fn a_stable_release_wins_by_version_in_any_order() {
    let redirect_failed = "";
    let (ok, url, err) = resolve_without_tag(
        redirect_failed,
        Some(&releases(&[("v0.1.0", false), ("v0.2.0-rc.1", true)])),
    );
    assert!(ok, "{err}");
    assert_eq!(
        url,
        download_url("v0.1.0"),
        "R70: stable wins over a newer rc:\n{err}"
    );
    assert!(!err.contains("No stable release yet"), "{err}");

    let (ok, url, err) = resolve_without_tag(
        redirect_failed,
        Some(&releases(&[
            ("v0.1.2", false),
            ("v0.3.0-rc.1", true),
            ("v0.1.10", false),
            ("v0.1.9", false),
        ])),
    );
    assert!(ok, "{err}");
    assert_eq!(url, download_url("v0.1.10"), "{err}");
}

/// Only `vX.Y.Z` (stable) and `vX.Y.Z-rc.N` (prerelease) are releases the
/// updater will pick. Every other shape is ignored, whatever its `prerelease`
/// field says: stable vs prerelease comes from the tag, exactly as release.yml
/// marks it (`--prerelease` for a tag containing `-`).
#[test]
fn only_the_two_release_tag_shapes_are_ever_chosen() {
    let only_rcs = format!("https://github.com/{DIST}/releases");
    // A bare `1.0.0` is not a release tag, even next to a real one and even
    // though it would compare higher.
    let (ok, url, err) =
        resolve_without_tag("", Some(&releases(&[("1.0.0", false), ("v0.1.5", false)])));
    assert!(ok, "{err}");
    assert_eq!(
        url,
        download_url("v0.1.5"),
        "a bare 1.0.0 was chosen:\n{err}"
    );
    // Alone it is nothing to update to: the plain failure.
    let (ok, url, err) = resolve_without_tag(&only_rcs, Some(&releases(&[("1.0.0", false)])));
    assert!(!ok, "a lone bare 1.0.0 resolved {url}");
    assert!(
        err.contains("Could not find a release to update to"),
        "{err}"
    );

    for ignored in [
        ("1.0.0", false),
        ("v1.0", false),
        ("v1.0.0.0", false),
        ("V1.0.0", false),
        ("v1.0.0-rc.1-hotfix", true),
        ("v0.1.0-beta", true),
        ("v1.0.0-rc1", true),
        ("v1.0.0-RC.1", true),
        ("v1.0.0-rc.", true),
        ("v1.0.0+build", false),
        ("nightly", true),
    ] {
        // Alone: nothing to update to.
        let (ok, url, err) = resolve_without_tag(&only_rcs, Some(&releases(&[ignored])));
        assert!(!ok, "{ignored:?} alone resolved {url}");
        assert!(
            err.contains("Could not find a release to update to"),
            "{ignored:?}: {err}"
        );
        // Listed first, next to a real rc: the rc is chosen.
        let (ok, url, err) = resolve_without_tag(
            &only_rcs,
            Some(&releases(&[ignored, ("v0.1.0-rc.1", true)])),
        );
        assert!(ok, "{ignored:?}: {err}");
        assert_eq!(
            url,
            download_url("v0.1.0-rc.1"),
            "{ignored:?} was chosen:\n{err}"
        );
    }

    // A leading zero still matches the documented shape and compares by value (v01.0.0 is 1.0.0);
    // accepting it cannot pick a non-release shape.
    let (ok, url, err) = resolve_without_tag(
        "",
        Some(&releases(&[("v0.9.0", false), ("v01.0.0", false)])),
    );
    assert!(ok, "{err}");
    assert_eq!(url, download_url("v01.0.0"), "{err}");
}

/// Nothing depends on the order of keys inside a release object: GitHub may
/// put `prerelease` before `tag_name`, pretty-printed or on one line.
#[test]
fn key_order_inside_a_release_does_not_matter() {
    let only_rcs = format!("https://github.com/{DIST}/releases");
    let object = |tag: &str, pre: bool| {
        format!(
            "  {{\n    \"prerelease\": {pre},\n    \"draft\": false,\n    \"name\": \"{tag}\",\n    \
             \"tag_name\": \"{tag}\",\n    \"url\": \"https://api.github.com/repos/{DIST}/releases/1\"\n  }}"
        )
    };
    let pretty = |list: &[(&str, bool)]| {
        let items: Vec<String> = list.iter().map(|(t, p)| object(t, *p)).collect();
        format!("[\n{}\n]\n", items.join(",\n"))
    };
    let one_line = |list: &[(&str, bool)]| {
        pretty(list)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let rcs = [
        ("v0.1.0-rc.2", true),
        ("v0.1.0-rc.10", true),
        ("v0.1.0-rc.1", true),
    ];
    let mixed = [
        ("v0.2.0-rc.1", true),
        ("v0.1.0", false),
        ("v0.1.0-rc.3", true),
    ];
    for (form, render) in [
        ("pretty", &pretty as &dyn Fn(&[(&str, bool)]) -> String),
        ("one line", &one_line),
    ] {
        let (ok, url, err) = resolve_without_tag(&only_rcs, Some(&render(&rcs)));
        assert!(ok, "{form}: {err}");
        assert_eq!(url, download_url("v0.1.0-rc.10"), "{form}: {err}");
        assert!(err.contains("No stable release yet"), "{form}: {err}");

        let (ok, url, err) = resolve_without_tag("", Some(&render(&mixed)));
        assert!(ok, "{form}: {err}");
        assert_eq!(
            url,
            download_url("v0.1.0"),
            "{form}: stable must win:\n{err}"
        );
        assert!(!err.contains("No stable release yet"), "{form}: {err}");
    }
}

/// The documented Linux install: a release archive unpacked into one folder, with the agent pointed
/// at the binary in it.
fn unpack(release: &Path, artifact: &str, into: &Path) {
    std::fs::create_dir_all(into).unwrap();
    let ok = Command::new("tar")
        .arg("-xJf")
        .arg(release.join(artifact))
        .arg("-C")
        .arg(into)
        .status()
        .unwrap();
    assert!(ok.success());
    // A folder of one's own, whatever the test runner's umask.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(into, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// The updater as Orbit runs it: told which folder, file and variant it is itself.
fn update_running(
    source: &Path,
    folder: &Path,
    name: &str,
    variant: &str,
    extra: &[&str],
) -> (Option<i32>, String) {
    let out = Command::new("bash")
        .arg(format!(
            "{}/scripts/self-update.sh",
            env!("CARGO_MANIFEST_DIR")
        ))
        .args(["--triple", "aarch64-apple-darwin"])
        .args(extra)
        .env("PATH", "/usr/bin:/bin")
        .env("ORBIT_UPDATE_SOURCE", source)
        .env("ORBIT_BIN_DIR", folder)
        .env("ORBIT_BIN_NAME", name)
        .env("ORBIT_VARIANT", variant)
        .env("ORBIT_SKIP_SERVICES", "1")
        .output()
        .unwrap();
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
}

fn says(bin: &Path) -> String {
    String::from_utf8(Command::new(bin).output().unwrap().stdout).unwrap()
}

/// Every path below `dir`, folders and links included, with a file's bytes or a link's target.
fn contents(dir: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut all = std::collections::BTreeMap::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let kind = e.file_type().unwrap();
            let value = if kind.is_symlink() {
                std::fs::read_link(e.path())
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
                    .into_bytes()
            } else if kind.is_dir() {
                todo.push(e.path());
                b"folder".to_vec()
            } else {
                std::fs::read(e.path()).unwrap()
            };
            all.insert(e.path(), value);
        }
    }
    // Nothing appears beside the folder either.
    for e in std::fs::read_dir(dir.parent().unwrap()).unwrap().flatten() {
        all.insert(e.path(), b"beside".to_vec());
    }
    all
}

const WRITE: &str = "orbit-mcp-aarch64-apple-darwin.tar.xz";
const READONLY: &str = "orbit-mcp-readonly-aarch64-apple-darwin.tar.xz";
const OLD: &str = "orbit-mcp (Dialectic Orbit) 0.6.0 (abc123def456) [read-write]";
const NEW: &str = "orbit-mcp (Dialectic Orbit) 0.6.1 (def123abc456) [read-write]";

#[test]
fn an_unpacked_release_is_updated_in_its_own_folder_and_can_go_back() {
    let tmp = tempfile::tempdir().unwrap();
    let (old, new) = (tmp.path().join("old"), tmp.path().join("new"));
    make_release(&old, OLD);
    make_release(&new, NEW);
    let folder = tmp.path().join("apps/orbit 0.6");
    unpack(&old, WRITE, &folder);
    let skill = folder.join("share/skills/orbit-onboarding/SKILL.md");

    let (code, text) = update_running(
        &new,
        &folder,
        "orbit-mcp",
        "read-write",
        &["--tag", "v0.6.1"],
    );
    assert_eq!(code, Some(0), "{text}");
    assert!(says(&folder.join("orbit-mcp")).contains("0.6.1"));
    assert!(says(&folder.join("orbit-watchdog")).contains("0.6.1"));
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), NEW);
    assert_eq!(
        std::fs::read_to_string(folder.join("BUILD-INFO")).unwrap(),
        build_info(NEW)
    );
    let beside: Vec<_> = std::fs::read_dir(tmp.path().join("apps"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(
        beside,
        ["orbit 0.6"],
        "nothing is written outside the folder"
    );

    let (code, text) = update_running(&new, &folder, "orbit-mcp", "read-write", &["--rollback"]);
    assert_eq!(code, Some(0), "{text}");
    assert!(says(&folder.join("orbit-mcp")).contains("0.6.0"));
    assert_eq!(std::fs::read_to_string(&skill).unwrap(), OLD);
    assert_eq!(
        std::fs::read_to_string(folder.join("BUILD-INFO")).unwrap(),
        build_info(OLD)
    );
}

#[test]
fn an_unpacked_read_only_release_stays_read_only_under_its_own_name() {
    let tmp = tempfile::tempdir().unwrap();
    let (old, new) = (tmp.path().join("old"), tmp.path().join("new"));
    let (was, is) = (
        OLD.replace("write]", "only]"),
        NEW.replace("write]", "only]"),
    );
    make_readonly_release(&old, "orbit-mcp-readonly", &was);
    make_readonly_release(&new, "orbit-mcp-readonly", &is);
    let folder = tmp.path().join("orbit");
    unpack(&old, READONLY, &folder);
    let (code, text) = update_running(
        &new,
        &folder,
        "orbit-mcp-readonly",
        "read-only",
        &["--tag", "v0.6.1"],
    );
    assert_eq!(code, Some(0), "{text}");
    let now = says(&folder.join("orbit-mcp-readonly"));
    assert!(
        now.contains("0.6.1") && now.contains("[read-only]"),
        "{now}"
    );
    assert!(
        !folder.join("orbit-mcp").exists() && !folder.join("orbit-watchdog").exists(),
        "no second Orbit appears"
    );
}

#[test]
fn an_install_that_cant_be_updated_safely_is_left_as_it_is() {
    let tmp = tempfile::tempdir().unwrap();
    let (old, new) = (tmp.path().join("old"), tmp.path().join("new"));
    make_release(&old, OLD);
    make_release(&new, NEW);
    type Prepare = fn(&Path);
    let cases: [(&str, &str, &str, Prepare, i32, &str); 7] = [
        (
            "shared-share",
            "orbit-mcp",
            "read-write",
            |f| {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(f.join("share"), std::fs::Permissions::from_mode(0o777))
                    .unwrap();
            },
            6,
            "others can change it",
        ),
        (
            "shared-folder",
            "orbit-mcp",
            "read-write",
            |f| {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o777)).unwrap();
            },
            6,
            "others can change it",
        ),
        (
            "orbit",
            "orbit-mcp",
            "read-only",
            |_| {},
            6,
            "Restart Orbit",
        ),
        (
            "shared",
            "orbit-mcp",
            "read-write",
            |f| std::fs::write(f.join("share/fonts.conf"), "someone else's").unwrap(),
            6,
            "not Orbit's",
        ),
        (
            "Cellar/orbit-mcp/0.6.0/bin",
            "orbit-mcp",
            "read-write",
            |_| {},
            5,
            "brew upgrade orbit-mcp",
        ),
        (
            "renamed",
            "my-orbit",
            "read-write",
            |_| {},
            2,
            "unknown Orbit file name",
        ),
        (
            "unknown",
            "orbit-mcp",
            "",
            |f| write_fake_bin(f, "orbit-mcp", "orbit-mcp 0.6.0"),
            6,
            "read-only or the read-write",
        ),
    ];
    for (at, name, variant, prepare, code, why) in cases {
        let folder = tmp.path().join(at);
        unpack(&old, WRITE, &folder);
        prepare(&folder);
        let before = contents(&folder);
        let (got, text) = update_running(&new, &folder, name, variant, &["--tag", "v0.6.1"]);
        assert_eq!(got, Some(code), "{at}: {text}");
        assert!(text.contains(why), "{at}: {text}");
        assert_eq!(contents(&folder), before, "{at}");
    }
}

/// Whatever is at the staging name (another account's link, in the worst case) is never written
/// through, and never ends up as Orbit's file.
#[cfg(unix)]
#[test]
fn a_link_at_the_staging_name_is_never_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let (old, new) = (tmp.path().join("old"), tmp.path().join("new"));
    make_release(&old, OLD);
    make_release(&new, NEW);
    let folder = tmp.path().join("orbit");
    unpack(&old, WRITE, &folder);
    let theirs = tmp.path().join("theirs");
    std::fs::write(&theirs, "not Orbit's").unwrap();
    for name in [
        "orbit-mcp.staging",
        "orbit-watchdog.staging",
        "orbit-mcp.prev",
        "BUILD-INFO.staging",
    ] {
        std::os::unix::fs::symlink(&theirs, folder.join(name)).unwrap();
    }
    let (code, text) = update_running(
        &new,
        &folder,
        "orbit-mcp",
        "read-write",
        &["--tag", "v0.6.1"],
    );
    assert_eq!(code, Some(0), "{text}");
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "not Orbit's");
    for name in [
        "orbit-mcp",
        "orbit-watchdog",
        "orbit-mcp.prev",
        "BUILD-INFO",
    ] {
        let meta = std::fs::symlink_metadata(folder.join(name)).unwrap();
        assert!(
            meta.file_type().is_file(),
            "{name} is a file of Orbit's own"
        );
    }
    assert!(says(&folder.join("orbit-mcp")).contains("0.6.1"));
}

/// Going back never turns a read-only Orbit into a read-write one, whatever was put in the kept copy.
#[test]
fn going_back_refuses_a_kept_copy_of_the_other_variant() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    make_readonly_release(
        &release,
        "orbit-mcp-readonly",
        &OLD.replace("write]", "only]"),
    );
    let folder = tmp.path().join("orbit");
    unpack(&release, READONLY, &folder);
    write_fake_bin(&folder, "orbit-mcp-readonly.prev", OLD);
    let before = contents(&folder);
    let (code, text) = update_running(
        &release,
        &folder,
        "orbit-mcp-readonly",
        "read-only",
        &["--rollback"],
    );
    assert_eq!(code, Some(6), "{text}");
    assert!(text.contains("won't go back"), "{text}");
    assert_eq!(contents(&folder), before);
}

/// A copy that fails part way (a full disk, say) leaves the install as it was: the binaries, their
/// docs and skills, and no leftovers. Here the second binary's copy can't be made.
#[test]
fn a_copy_that_fails_leaves_the_install_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let (old, new) = (tmp.path().join("old"), tmp.path().join("new"));
    make_release(&old, OLD);
    make_release(&new, NEW);
    let folder = tmp.path().join("orbit");
    unpack(&old, WRITE, &folder);
    std::fs::create_dir_all(folder.join("orbit-watchdog.staging/in-the-way")).unwrap();
    let before = contents(&folder);
    let (code, text) = update_running(
        &new,
        &folder,
        "orbit-mcp",
        "read-write",
        &["--tag", "v0.6.1"],
    );
    assert_ne!(code, Some(0), "{text}");
    assert_eq!(contents(&folder), before, "{text}");
    assert!(says(&folder.join("orbit-mcp")).contains("0.6.0"));
}
