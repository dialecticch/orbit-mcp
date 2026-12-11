//! Run the built binary with stdin and stdout on a pseudo-terminal, as a person's terminal looks to
//! it. For tests of a shell command's own words that the DIA-3420 gate only lets run with a person at
//! the terminal. stderr is captured as usual; stdout is what the terminal showed, with the terminal's
//! `\r\n` turned back into `\n`.

use std::io::Read as _;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn output_at_terminal(mut cmd: Command) -> Output {
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty writes two descriptors on success; the null pointers ask for defaults.
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(rc, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: both descriptors were just opened and are owned here alone.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    cmd.stdin(Stdio::from(slave.try_clone().unwrap()))
        .stdout(Stdio::from(slave))
        .stderr(Stdio::piped());
    let child = cmd.spawn().expect("binary spawns");
    // The Command holds the parent's copies of the terminal end; drop them so only the child has it.
    drop(cmd);

    let done = Arc::new(AtomicBool::new(false));
    let reader = {
        let done = done.clone();
        std::thread::spawn(move || {
            let mut file = std::fs::File::from(master);
            let mut shown = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let mut pfd = libc::pollfd {
                    fd: file.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: one valid pollfd.
                let ready = unsafe { libc::poll(&mut pfd, 1, 100) };
                if ready > 0 {
                    match file.read(&mut chunk) {
                        Ok(n) if n > 0 => shown.extend_from_slice(&chunk[..n]),
                        _ => break,
                    }
                } else if ready < 0 || done.load(Ordering::SeqCst) {
                    // An error, or nothing more to show after the child ended.
                    break;
                }
            }
            shown
        })
    };
    let out = child.wait_with_output().expect("binary runs");
    done.store(true, Ordering::SeqCst);
    let shown = reader.join().unwrap();
    let stdout = String::from_utf8_lossy(&shown)
        .replace("\r\n", "\n")
        .into_bytes();
    Output {
        status: out.status,
        stdout,
        stderr: out.stderr,
    }
}
