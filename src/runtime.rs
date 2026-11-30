//! The tokio runtime both binaries run on, with a larger worker stack than tokio's default.
//!
//! Deep futures are also kept on the heap ([`crate::heap_future`]); the stack is extra margin.

/// Each worker's (and blocking thread's) stack. Reserved, not committed:
/// a thread only touches the pages it uses.
pub const WORKER_STACK_BYTES: usize = 8 << 20;

/// The multi-thread runtime `#[tokio::main]` would build, with
/// [`WORKER_STACK_BYTES`] per thread.
pub fn build() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(WORKER_STACK_BYTES)
        .build()
}

#[cfg(test)]
mod tests {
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
