//! Orbit's own stderr is a scrubbing pipe.
//!
//! A child process Orbit starts (the fork simulator, through makinax) inherits
//! stderr and writes straight to it: the stock and Base anvil print their fork
//! URL, key and token included, when the fork source fails. Nothing Orbit
//! formats can intercept that, so the file descriptor itself is replaced: fd 2
//! becomes the write end of a pipe, and one thread reads it, scrubs each line
//! (`redact::scrub`, both layers) and writes it to the real stderr.
//!
//! Nothing raw ever leaves: output is buffered to a whole line and scrubbed before any write, so a
//! secret split across reads is matched whole; a line that is not UTF-8, or
//! runs past [`MAX_LINE`] without a line break, is replaced by a marker, never
//! passed on; output that ends without a line break is scrubbed at EOF; a
//! broken pipe stops the pump silently. Nothing here logs or traces. Orbit's
//! own prompts go straight to the real stderr through [`prompt`] (they carry
//! no secret and must show before the line break).

use std::sync::{Mutex, OnceLock};

/// Whether stderr was a terminal before it became the pipe (startup
/// diagnostics reports the real answer).
static WAS_TTY: OnceLock<bool> = OnceLock::new();
/// The real stderr, and the drain thread, for the exit hook.
static STATE: Mutex<Option<(i32, std::thread::JoinHandle<()>)>> = Mutex::new(None);

/// Whether the original stderr was a terminal.
pub fn stderr_was_terminal() -> Option<bool> {
    WAS_TTY.get().copied()
}

/// Make fd 2 a scrubbing pipe. Idempotent; a failure leaves stderr as it was.
#[cfg(unix)]
pub fn install() -> std::io::Result<()> {
    use std::os::fd::FromRawFd;
    if WAS_TTY.get().is_some() {
        return Ok(());
    }
    // SAFETY: plain POSIX calls on descriptors this function owns; every
    // return value is checked before the descriptor is used.
    unsafe {
        let _ = WAS_TTY.set(libc::isatty(2) == 1);
        let real = libc::dup(2);
        if real < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut fds = [0i32; 2];
        if libc::pipe(fds.as_mut_ptr()) != 0 {
            libc::close(real);
            return Err(std::io::Error::last_os_error());
        }
        // The read end stays out of children; the write end becomes fd 2,
        // which children inherit.
        libc::fcntl(fds[0], libc::F_SETFD, libc::FD_CLOEXEC);
        libc::fcntl(real, libc::F_SETFD, libc::FD_CLOEXEC);
        if libc::dup2(fds[1], 2) < 0 {
            libc::close(fds[0]);
            libc::close(fds[1]);
            libc::close(real);
            return Err(std::io::Error::last_os_error());
        }
        libc::close(fds[1]);
        let read_fd = std::os::fd::OwnedFd::from_raw_fd(fds[0]);
        // The pump's copy of the real stderr is checked and close-on-exec, so
        // no child inherits a raw path around the pipe.
        let out_fd = dup_cloexec(real)?;
        let out = std::fs::File::from_raw_fd(out_fd);
        let handle = std::thread::Builder::new()
            .name("stderr-scrub".into())
            .spawn(move || pump(read_fd, out))?;
        *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some((real, handle));
        libc::atexit(drain_at_exit);
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn install() -> std::io::Result<()> {
    Ok(())
}

/// The longest line passed on; past it the line is replaced by a marker.
pub const MAX_LINE: usize = 64 * 1024;
/// What replaces output that cannot be shown safely.
pub const UNREADABLE: &str = "[unreadable child output]\n";

/// Whole-line scrubbing over a byte stream. Pure, so it is tested directly.
#[derive(Default)]
pub struct LineScrubber {
    pending: Vec<u8>,
    /// Inside an over-long line: discard until its line break.
    skipping: bool,
}

impl LineScrubber {
    fn line(bytes: &[u8]) -> Vec<u8> {
        Self::line_with(bytes, crate::redact::scrub)
    }

    /// A panic inside the scrub never kills the pump (a dead pump would block
    /// Orbit's own stderr writes once the pipe fills): the line becomes the
    /// marker and the pump carries on.
    fn line_with(bytes: &[u8], scrub: fn(&str) -> String) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return UNREADABLE.as_bytes().to_vec();
        };
        match std::panic::catch_unwind(|| scrub(text)) {
            Ok(clean) => clean.into_bytes(),
            Err(_) => UNREADABLE.as_bytes().to_vec(),
        }
    }

    /// Take more bytes; return what may be written (whole scrubbed lines).
    pub fn push(&mut self, mut bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        while let Some(at) = bytes.iter().position(|&b| b == b'\n') {
            let (head, rest) = bytes.split_at(at + 1);
            if self.skipping {
                self.skipping = false;
            } else {
                self.pending.extend_from_slice(head);
                out.extend(Self::line(&std::mem::take(&mut self.pending)));
            }
            bytes = rest;
        }
        if !self.skipping {
            self.pending.extend_from_slice(bytes);
            if self.pending.len() > MAX_LINE {
                self.pending.clear();
                self.skipping = true;
                out.extend_from_slice(UNREADABLE.as_bytes());
            }
        }
        out
    }

    /// End of input: a final line without a line break, scrubbed whole.
    pub fn finish(&mut self) -> Vec<u8> {
        self.skipping = false;
        if self.pending.is_empty() {
            return Vec::new();
        }
        Self::line(&std::mem::take(&mut self.pending))
    }
}

/// Write an Orbit prompt to the real stderr, bypassing the pipe (a prompt
/// has no line break yet and carries no secret). Falls back to stderr.
pub fn prompt(text: &str) {
    use std::io::Write;
    #[cfg(unix)]
    if let Some((real, _)) = STATE.lock().ok().as_ref().and_then(|s| s.as_ref()) {
        // SAFETY: writing a byte slice to the real stderr descriptor.
        unsafe { libc::write(*real, text.as_ptr().cast(), text.len()) };
        return;
    }
    let _ = std::io::stderr().write_all(text.as_bytes());
    let _ = std::io::stderr().flush();
}

/// A close-on-exec duplicate of `fd`, or the OS error (never `-1` used as a
/// descriptor).
#[cfg(unix)]
fn dup_cloexec(fd: i32) -> std::io::Result<i32> {
    // SAFETY: `F_DUPFD_CLOEXEC` on a descriptor the caller holds; the result
    // is checked before use.
    let out = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if out < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(out)
    }
}

/// Read the pipe and write only what `LineScrubber` releases.
#[cfg(unix)]
fn pump(read_fd: std::os::fd::OwnedFd, mut out: std::fs::File) {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    // The read end is owned, so it closes however the pump
    // ends (its loop, an error or a panic).
    let raw = read_fd.as_raw_fd();
    let mut scrubber = LineScrubber::default();
    let mut buf = [0u8; 8192];
    loop {
        // SAFETY: reading into a local buffer of the stated length.
        let n = unsafe { libc::read(raw, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if n == 0 {
            break;
        }
        let ready = scrubber.push(&buf[..n as usize]);
        if !ready.is_empty() && out.write_all(&ready).is_err() {
            break;
        }
    }
    let _ = out.write_all(&scrubber.finish());
    let _ = out.flush();
    drop(read_fd);
}

/// At exit: put the real stderr back (closing this process's write end),
/// then let the thread drain what is already in the pipe. A child that still
/// holds the write end cannot hold the exit up for more than a moment.
#[cfg(unix)]
extern "C" fn drain_at_exit() {
    let Some((real, handle)) = STATE.lock().ok().and_then(|mut s| s.take()) else {
        return;
    };
    // SAFETY: `real` is the duplicate of the original stderr made at install.
    unsafe { libc::dup2(real, 2) };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while !handle.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::{LineScrubber, MAX_LINE, UNREADABLE};

    fn run(chunks: &[&[u8]]) -> String {
        let mut s = LineScrubber::default();
        let mut out = Vec::new();
        for c in chunks {
            out.extend(s.push(c));
        }
        out.extend(s.finish());
        String::from_utf8(out).unwrap()
    }

    /// A keyed URL written in two pieces is scrubbed as one line; nothing is
    /// released before its line break.
    #[test]
    fn a_secret_split_across_reads_is_scrubbed_whole() {
        let mut s = LineScrubber::default();
        assert!(
            s.push(b"Error #0: url (https://split.example.org/v2/Spl")
                .is_empty()
        );
        let out = s.push(b"itKey0123456789xyz)\nnext\n");
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("SplitKey0123456789xyz"), "{text}");
        assert!(!text.contains("split.example.org"), "{text}");
        assert!(text.ends_with("next\n"), "{text}");
    }

    /// Bytes that are not UTF-8 are never passed on, not even lossily.
    #[test]
    fn non_utf8_output_becomes_a_marker() {
        let out = run(&[b"key \xff\xfe https://raw.example.org/v2/RawKey0123456789xy\n"]);
        assert_eq!(out, UNREADABLE);
    }

    /// An over-long line without a break is replaced, and the rest of it is
    /// discarded up to its line break.
    #[test]
    fn an_endless_line_becomes_a_marker() {
        let long = vec![b'a'; MAX_LINE + 10];
        let out = run(&[&long, b"tail of the same line\nafter\n"]);
        assert_eq!(out, format!("{UNREADABLE}after\n"));
    }

    /// Output that ends without a line break is scrubbed at EOF.
    #[test]
    fn a_final_partial_line_is_scrubbed_at_eof() {
        let out = run(&[b"fork url https://eof.example.org/v2/EofKey0123456789xyz"]);
        assert!(!out.contains("EofKey0123456789xyz"), "{out}");
        assert!(out.starts_with("fork url "), "{out}");
    }

    /// A scrub that panics yields the marker; the line is
    /// never passed on raw and the caller keeps running.
    #[test]
    fn a_panicking_scrub_yields_the_marker() {
        fn boom(_: &str) -> String {
            panic!("scrub failed")
        }
        let out = LineScrubber::line_with(b"https://x.example.org/v2/PanicKey0123456789\n", boom);
        assert_eq!(out, UNREADABLE.as_bytes());
    }

    /// The pump's copy of stderr is close-on-exec, and a bad
    /// descriptor is an error, never `-1` used as a file.
    #[cfg(unix)]
    #[test]
    fn the_pumps_copy_of_stderr_is_close_on_exec() {
        let fd = super::dup_cloexec(2).expect("dup of stderr");
        // SAFETY: querying and closing the descriptor just made.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        unsafe { libc::close(fd) };
        assert!(flags & libc::FD_CLOEXEC != 0);
        assert!(super::dup_cloexec(-1).is_err());
    }
}
