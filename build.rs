fn main() {
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    // `--no-optional-locks` stops `git status` from rewriting `.git/index`,
    // which this script watches; the dirty check is otherwise unchanged.
    let dirty = std::process::Command::new("git")
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=no",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| !o.stdout.is_empty())
        .unwrap_or(false);
    println!(
        "cargo:rustc-env=ORBIT_GIT_SHA={}{}",
        sha,
        if dirty { "-dirty" } else { "" }
    );
    // Resolve the real git directory: in a worktree `.git` is a file, and cargo
    // treats a missing `rerun-if-changed` path as always dirty.
    // `--absolute-git-dir` rather than `--git-common-dir`: a worktree's HEAD and
    // index live in its own `.git/worktrees/<name>/`.
    let git_dir = std::process::Command::new("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| ".git".into());
    // Emitting nothing is a safe fallback: with no `rerun-if-changed`, cargo
    // re-runs the script whenever any package file changes.
    for f in ["HEAD", "index"] {
        let p = std::path::Path::new(&git_dir).join(f);
        if p.exists() {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
}
