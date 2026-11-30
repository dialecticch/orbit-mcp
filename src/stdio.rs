//! One owner of file descriptor 1.
//!
//! Whichever surface is running, stdout carries a machine-readable result and
//! nothing else may touch it: for the stdio MCP server it is the JSON-RPC wire,
//! for `orbit-mcp <tool>` it is the tool's JSON. In-process library code (the
//! pinned `transpiler` crate prints a `✅ Rootfile successfully transpiled`
//! line) would otherwise corrupt it, so both callers claim stdout through this
//! one helper instead of auditing every dependency's writes.

/// Take exclusive ownership of fd 1 and point everything else at stderr.
///
/// Returns the ONLY remaining route to the real stdout. After this call
/// `println!`, a vendored crate's logging, and any child process inheriting
/// fd 1 all land on stderr, where stray output is harmless.
///
/// Call once, as early as the surface can — doing it later leaves a
/// startup-shaped hole.
pub fn claim() -> std::fs::File {
    use std::os::fd::FromRawFd;
    // SAFETY: fd 1 and 2 are open for the lifetime of the process; `fcntl`
    // returns a fresh descriptor we own, and `dup2` atomically replaces fd 1.
    unsafe {
        // A background watchdog must never inherit the MCP/CLI wire: keeping
        // its write end open would prevent the caller from observing EOF.
        let real = libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD_CLOEXEC, 3);
        assert!(real >= 0, "could not duplicate stdout");
        assert!(
            libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) >= 0,
            "could not redirect stray stdout to stderr"
        );
        std::fs::File::from_raw_fd(real)
    }
}
