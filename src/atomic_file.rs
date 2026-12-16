//! Whole-file writes that a reader never catches half-done.
//!
//! The bytes go to a temporary file in the same folder, are synced, and the
//! file is renamed over the target. A reader sees the old content or the new
//! content, never a truncated or empty file, and a crash mid-write leaves the
//! old file in place.

use std::io::Write as _;
use std::path::Path;

/// Replace `path` with `bytes` in one step, creating its folder if needed.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|e| e.error)?;
    // The rename lives in the folder: sync it too, so the new file survives a power loss.
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_folder_and_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/note.json");
        write_atomic(&path, b"{\"x\":1}").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"x\":1}");
    }

    #[test]
    fn overwrite_replaces_whole_file_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.json");
        write_atomic(&path, &[b'a'; 4096]).unwrap();
        write_atomic(&path, b"short").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"short");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("note.json")]);
    }

    /// A crash mid-write leaves a stray temp file at worst; the target keeps its old content.
    #[test]
    fn interrupted_write_keeps_old_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.json");
        write_atomic(&path, b"old").unwrap();
        // What a crash between write and rename leaves behind.
        let mut half = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        half.write_all(b"ne").unwrap();
        let (_f, _kept) = half.keep().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        write_atomic(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    /// Readers racing a writer never see an empty or partial file.
    #[test]
    fn concurrent_reader_sees_old_or_new() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.json");
        let a = vec![b'a'; 64 * 1024];
        let b = vec![b'b'; 32 * 1024];
        write_atomic(&path, &a).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (path, a, b, stop) = (path.clone(), a.clone(), b.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut reads = 0u32;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let got = std::fs::read(&path).unwrap();
                    assert!(got == a || got == b, "partial read of {} bytes", got.len());
                    reads += 1;
                }
                reads
            })
        };
        for i in 0..200 {
            write_atomic(&path, if i % 2 == 0 { &b } else { &a }).unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
    }
}
