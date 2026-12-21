//! The tokio runtime both binaries run on, with a larger worker stack than tokio's default.
//!
//! Deep futures are also kept on the heap ([`crate::heap_future`]); the stack is extra margin.

/// Each worker's (and blocking thread's) stack. Reserved, not committed:
/// a thread only touches the pages it uses.
pub const WORKER_STACK_BYTES: usize = 8 << 20;

/// The multi-thread runtime `#[tokio::main]` would build, with
/// [`WORKER_STACK_BYTES`] per thread.
pub fn build() -> std::io::Result<tokio::runtime::Runtime> {
    install_tls_provider();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(WORKER_STACK_BYTES)
        .build()
}

/// #380: both rustls crypto backends are in the build (ring through reqwest, aws-lc-rs through
/// the managed-key signer), so rustls can't pick one by itself and panics at the first TLS client
/// built without an explicit provider (a gcp guardian or signer). Both binaries start through
/// [`build`], which installs ring, the backend Orbit's own HTTP clients already use, once for the
/// process. A provider installed earlier is kept.
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[cfg(test)]
mod tests {
    /// #380: after the start, a TLS client config without an explicit provider builds (no panic).
    #[test]
    fn a_process_level_tls_provider_is_installed_at_start() {
        super::install_tls_provider();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
        let _ = rustls::ClientConfig::builder()
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth();
        // Twice is harmless.
        super::install_tls_provider();
    }

    /// #380: the runtime both binaries start through installs the provider before anything else
    /// (the test above installs it itself, so this pins the start).
    #[test]
    fn the_runtime_installs_the_tls_provider_first() {
        let src = include_str!("runtime.rs");
        let build = &src[src.find("pub fn build()").unwrap()..];
        let body = &build[..build.find("\n}\n").unwrap()];
        let first = body.lines().nth(1).unwrap().trim();
        assert_eq!(first, "install_tls_provider();");
    }

    /// Both binaries build this runtime, never tokio's default one.
    #[test]
    fn both_binaries_run_on_this_runtime() {
        for (name, src) in [
            ("orbit-mcp", include_str!("main.rs")),
            ("orbit-watchdog", include_str!("bin/watchdog.rs")),
        ] {
            assert!(!src.contains("#[tokio::main]"), "{name}: default runtime");
            assert!(
                src.contains("orbit_mcp::runtime::build()"),
                "{name}: must build orbit_mcp::runtime"
            );
        }
        const { assert!(super::WORKER_STACK_BYTES >= 8 << 20) };
    }

    /// A worker really gets the stack: a frame that would not fit in tokio's
    /// default 2 MiB runs on one, with room to spare in the 8 MiB.
    #[test]
    fn a_worker_has_more_than_the_default_stack() {
        const FRAME: usize = 3 << 20;
        const { assert!(FRAME > 2 << 20 && FRAME * 2 <= super::WORKER_STACK_BYTES) };
        #[inline(never)]
        fn deep_frame() -> usize {
            let mut big = [0u8; FRAME];
            std::hint::black_box(&mut big).fill(1);
            std::hint::black_box(&big).iter().map(|b| *b as usize).sum()
        }
        let rt = super::build().unwrap();
        let used = rt.block_on(async { tokio::spawn(async { deep_frame() }).await.unwrap() });
        assert_eq!(used, FRAME);
    }
}
