//! Locates the makinax sources this build links, for the source-reading guards.
//!
//! makinax and its MCP server are git dependencies pinned in `Cargo.toml`, so their sources sit in
//! cargo's checkout of the commit Cargo.lock pins (with `cargo metadata` as the fallback), not in
//! this repository.
//!
//! Included by path from `src/lib.rs` (unit tests) and from the integration tests that need it;
//! not an integration test target of its own.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The neutral makinaX MCP server's package name.
pub const SERVER_PACKAGE: &str = concat!("makinax", "-mcp");

/// The resolved git commit of `package`, from this repository's Cargo.lock.
fn locked_git_commit(package: &str) -> Option<String> {
    let lock =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.lock")).ok()?;
    lock.split("[[package]]").find_map(|block| {
        let named = block
            .lines()
            .any(|l| l.trim() == format!("name = \"{package}\""));
        let source = block
            .lines()
            .find_map(|l| l.trim().strip_prefix("source = \"git+"))?;
        named
            .then(|| source.trim_end_matches('"').rsplit_once('#'))
            .flatten()
            .map(|(_, sha)| sha.to_string())
    })
}

/// Whether `dir/Cargo.toml` declares `[package] name = "package"`.
fn declares(dir: &Path, package: &str) -> bool {
    std::fs::read_to_string(dir.join("Cargo.toml")).is_ok_and(|t| {
        t.split("\n[")
            .find(|s| s.trim_start_matches('[').starts_with("package]"))
            .is_some_and(|s| {
                s.lines()
                    .any(|l| l.trim() == format!("name = \"{package}\""))
            })
    })
}

fn find_package(dir: &Path, package: &str, depth: usize) -> Option<PathBuf> {
    if declares(dir, package) {
        return Some(dir.to_path_buf());
    }
    if depth == 0 {
        return None;
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !p.ends_with(".git") && !p.ends_with("target"))
        .collect();
    entries.sort();
    entries
        .iter()
        .find_map(|p| find_package(p, package, depth - 1))
}

/// Cargo's checkout of the locked git commit: `$CARGO_HOME/git/checkouts/
/// <repo>-<hash>/<short commit>/`. No network and no cargo invocation, so it
/// works in every build variant, including one that never downloaded the
/// write-only dependencies.
fn from_checkout(package: &str) -> Option<PathBuf> {
    let sha = locked_git_commit(package)?;
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))?;
    let mut repos: Vec<PathBuf> = std::fs::read_dir(cargo_home.join("git/checkouts"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    repos.sort();
    repos.iter().find_map(|repo| {
        let checkout = repo.join(sha.get(..7)?);
        checkout
            .is_dir()
            .then(|| find_package(&checkout, package, 3))
            .flatten()
    })
}

/// Fallback: ask cargo. Resolves every feature's dependencies, so it may
/// download crates the current build did not need.
fn from_metadata(package: &str) -> PathBuf {
    let cargo = std::env::var("CARGO")
        .ok()
        .or_else(|| option_env!("CARGO").map(str::to_string))
        .unwrap_or_else(|| "cargo".to_string());
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let out = Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .output()
        .unwrap_or_else(|e| panic!("could not run `{cargo} metadata`: {e}"));
    assert!(
        out.status.success(),
        "`cargo metadata` failed, so the dependency sources cannot be located:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let meta: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("cargo metadata emits JSON");
    let found: Vec<&serde_json::Value> = meta["packages"]
        .as_array()
        .expect("metadata lists packages")
        .iter()
        .filter(|p| p["name"].as_str() == Some(package))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "expected exactly one resolved `{package}` package, found {}",
        found.len()
    );
    PathBuf::from(found[0]["manifest_path"].as_str().expect("manifest_path"))
        .parent()
        .expect("manifest has a parent dir")
        .to_path_buf()
}

/// The root directory (the one holding `Cargo.toml`) of the resolved
/// `package`. Panics if it cannot be found: a guard that silently scans
/// nothing is the failure it exists to prevent.
pub fn package_dir(package: &str) -> PathBuf {
    static CACHE: OnceLock<std::sync::Mutex<Vec<(String, PathBuf)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((_, d)) = cache.lock().unwrap().iter().find(|(p, _)| p == package) {
        return d.clone();
    }
    let dir = from_checkout(package).unwrap_or_else(|| from_metadata(package));
    assert!(
        dir.join("src").is_dir(),
        "`{package}` resolved to {}, which has no src/",
        dir.display()
    );
    cache
        .lock()
        .unwrap()
        .push((package.to_string(), dir.clone()));
    dir
}

/// makinax's `src/`.
pub fn makinax_src() -> PathBuf {
    package_dir("makinax").join("src")
}

/// The neutral server's `src/`.
pub fn server_src() -> PathBuf {
    package_dir(SERVER_PACKAGE).join("src")
}
