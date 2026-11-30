//! Filesystem permissions for state that carries credentials.
//!
//! Two rules:
//!
//! 1. A credential-bearing file is created 0600 in a 0700 directory, with the
//!    mode applied at creation (no write-then-`chmod` window).
//! 2. `doctor` scans the state dir and reports anything looser.

use std::path::{Path, PathBuf};

// `FORBIDDEN_BITS`, `write_private` and `harden_dir` live in
// `makinax::ext::perms` and are re-exported here: one implementation behind both.
#[cfg(unix)]
pub use makinax::ext::perms::FORBIDDEN_BITS;
pub use makinax::ext::{perms::harden_dir, write_private};

/// Tighten an existing file to 0600 when group or other bits are set; a
/// private file is left as is.
pub fn harden_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut p = std::fs::metadata(path)?.permissions();
        if p.mode() & FORBIDDEN_BITS != 0 {
            p.set_mode(0o600);
            std::fs::set_permissions(path, p)?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Does this content look like it carries a credential?
///
/// Deliberately narrow: `api_key` with a real string value matches, `"api_key": null`
/// does not. Keystore files are matched on their own structure.
pub fn looks_credential_bearing(content: &str) -> bool {
    // A JSON/TOML key whose value is a non-empty string.
    let keyed_secret = |k: &str| {
        content
            .match_indices(k)
            .filter_map(|(i, _)| content[i + k.len()..].split_once(':').map(|(_, r)| r))
            .any(|rest| {
                let t = rest.trim_start();
                t.starts_with('"') && !t.starts_with("\"\"")
            })
    };
    for key in [
        "\"api_key\"",
        "\"passphrase\"",
        "\"privateKey\"",
        "\"private_key\"",
    ] {
        if keyed_secret(key) {
            return true;
        }
    }
    // eth keystore v3: an encrypted secret regardless of field naming.
    content.contains("\"ciphertext\"") && content.contains("\"kdf\"")
}

/// One state file whose permissions are looser than a credential deserves.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LooseFile {
    pub path: PathBuf,
    /// Octal, e.g. "0644".
    pub mode: String,
    pub why: String,
}

/// A file that is credential-bearing by role rather than by content (the config,
/// with RPC provider keys in its URLs). Reported when looser than 0600; `None`
/// when absent, unreadable, or already private.
pub fn loose_by_role(path: &Path, why: &str) -> Option<LooseFile> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let md = std::fs::metadata(path).ok()?;
        if !md.is_file() {
            return None;
        }
        let mode = md.permissions().mode() & 0o777;
        if mode & FORBIDDEN_BITS != 0 {
            return Some(LooseFile {
                path: path.to_path_buf(),
                mode: format!("{mode:04o}"),
                why: why.into(),
            });
        }
        None
    }
    #[cfg(not(unix))]
    {
        let _ = (path, why);
        None
    }
}

/// Every credential-bearing file under `state_dir` with permissions looser
/// than 0600. Content-sniffed rather than path-matched.
pub fn loose_credential_files(state_dir: &Path) -> Vec<LooseFile> {
    let mut out = Vec::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![state_dir.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let Ok(md) = e.metadata() else { continue };
                let mode = md.permissions().mode() & 0o777;
                if mode & FORBIDDEN_BITS == 0 {
                    continue;
                }
                // Only read files small enough to be config/state, so a stray
                // large artifact never gets slurped into memory.
                if md.len() > 4 * 1024 * 1024 {
                    continue;
                }
                let Ok(content) = std::fs::read_to_string(&p) else {
                    continue;
                };
                if looks_credential_bearing(&content) {
                    out.push(LooseFile {
                        path: p,
                        mode: format!("{mode:04o}"),
                        why: "carries a credential and is readable beyond its owner".into(),
                    });
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = state_dir;
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Why [`checked_dir_below`] refused. Each caller words it in its own plain
/// sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirFault {
    /// A component is not a plain directory (a symlink, a file), or `path` is
    /// not inside `root`.
    Unsafe,
    CreateFailed,
    DurabilityUncertain,
    Unavailable,
}

/// The state folder may itself be linked (a linked home, macOS `/var` and
/// `/tmp`). The root is resolved once; then every component of `path` below it
/// must be a plain directory, a symlink in any of them (the leaf included) is refused. `Ok(false)`: missing and `create`
/// is off. With `create`, missing components are made private (0700).
pub fn checked_dir_below(
    root: &std::path::Path,
    path: &std::path::Path,
    create: bool,
) -> Result<bool, DirFault> {
    use std::io::ErrorKind::{AlreadyExists, NotFound};
    let rel = path.strip_prefix(root).map_err(|_| DirFault::Unsafe)?;
    // Only plain names: no `..`, `.`, root or prefix below the root.
    if rel
        .components()
        .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(DirFault::Unsafe);
    }
    // Owner-only (0700), and the new directory and its parent are synced.
    let make = |p: &std::path::Path, recursive: bool| -> Result<(), DirFault> {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(recursive);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        match b.create(p) {
            Ok(()) => {}
            Err(e) if e.kind() == AlreadyExists => {}
            Err(_) => return Err(DirFault::CreateFailed),
        }
        for dir in [Some(p), p.parent()].into_iter().flatten() {
            std::fs::File::open(dir)
                .and_then(|f| f.sync_all())
                .map_err(|_| DirFault::DurabilityUncertain)?;
        }
        Ok(())
    };
    let mut cur = match std::fs::canonicalize(root) {
        Ok(c) => c,
        Err(e) if e.kind() == NotFound && !create => return Ok(false),
        Err(e) if e.kind() == NotFound => {
            make(root, true)?;
            std::fs::canonicalize(root).map_err(|_| DirFault::Unavailable)?
        }
        Err(_) => return Err(DirFault::Unavailable),
    };
    for part in rel.components() {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(md) if md.is_dir() && !md.file_type().is_symlink() => {}
            Ok(_) => return Err(DirFault::Unsafe),
            Err(e) if e.kind() == NotFound && !create => return Ok(false),
            Err(e) if e.kind() == NotFound => {
                make(&cur, false)?;
                match std::fs::symlink_metadata(&cur) {
                    Ok(md) if md.is_dir() && !md.file_type().is_symlink() => {}
                    _ => return Err(DirFault::Unsafe),
                }
            }
            Err(_) => return Err(DirFault::Unavailable),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_api_key_is_not_a_credential() {
        assert!(!looks_credential_bearing(r#"{"api_key": null}"#));
        assert!(!looks_credential_bearing(r#"{"api_key": ""}"#));
        assert!(looks_credential_bearing(r#"{"api_key": "k-123"}"#));
    }

    #[test]
    fn a_keystore_is_recognised_however_its_fields_are_named() {
        assert!(looks_credential_bearing(
            r#"{"crypto":{"ciphertext":"ab","kdf":"scrypt"}}"#
        ));
    }

    /// The scan catches files this build did not write (older output, restored backups).
    #[cfg(unix)]
    #[test]
    fn the_scan_finds_a_loose_credential_and_ignores_the_rest() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let loose = dir.path().join("packages/demo.json");
        std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
        std::fs::write(&loose, r#"{"api_key":"k-secret"}"#).unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o644)).unwrap();

        // Loose, but carries no credential — must NOT be reported.
        let benign = dir.path().join("index.db");
        std::fs::write(&benign, "not a secret").unwrap();
        std::fs::set_permissions(&benign, std::fs::Permissions::from_mode(0o644)).unwrap();

        // Carries a credential and is already correct.
        let good = dir.path().join("ok.json");
        write_private(&good, br#"{"api_key":"k-2"}"#).unwrap();

        let found = loose_credential_files(dir.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].path, loose);
        assert_eq!(found[0].mode, "0644");
    }

    /// A linked parent above the root works; a link at or below it,
    /// the leaf included, is refused. Missing parts are made only on request.
    #[cfg(unix)]
    #[test]
    fn a_linked_root_works_and_a_link_below_it_is_refused() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let linked = t.path().join("linked");
        symlink(&real, &linked).unwrap();
        let root = linked.join("state");
        let leaf = root.join("a").join("b");
        assert_eq!(checked_dir_below(&root, &leaf, false), Ok(false));
        assert_eq!(checked_dir_below(&root, &leaf, true), Ok(true));
        assert_eq!(checked_dir_below(&root, &leaf, false), Ok(true));
        assert_eq!(
            checked_dir_below(&root, &t.path().join("elsewhere"), true),
            Err(DirFault::Unsafe)
        );
        let moved = t.path().join("moved");
        std::fs::rename(root.join("a").join("b"), &moved).unwrap();
        symlink(&moved, &leaf).unwrap();
        assert_eq!(
            checked_dir_below(&root, &leaf, false),
            Err(DirFault::Unsafe)
        );
        std::fs::remove_file(&leaf).unwrap();
        std::fs::rename(root.join("a"), t.path().join("a-moved")).unwrap();
        symlink(t.path().join("a-moved"), root.join("a")).unwrap();
        assert_eq!(checked_dir_below(&root, &leaf, true), Err(DirFault::Unsafe));
    }

    /// Only plain names below the root; a missing root is made
    /// owner-only; a linked root is accepted.
    #[cfg(unix)]
    #[test]
    fn only_plain_names_and_a_new_folder_is_owner_only() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("state");
        for bad in ["a/../b", "../x"] {
            let p = root.join(bad);
            assert_eq!(
                checked_dir_below(&root, &p, true),
                Err(DirFault::Unsafe),
                "{bad}"
            );
        }
        assert_eq!(
            checked_dir_below(&root, std::path::Path::new("/"), true),
            Err(DirFault::Unsafe)
        );
        assert!(!root.exists(), "nothing was made for a refused path");
        let leaf = root.join("a").join("b");
        assert_eq!(checked_dir_below(&root, &leaf, true), Ok(true));
        for d in [&root, &root.join("a"), &leaf] {
            let mode = std::fs::metadata(d).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{d:?}");
        }
        // The state folder itself being a link is accepted.
        let link = t.path().join("state-link");
        symlink(&root, &link).unwrap();
        assert_eq!(
            checked_dir_below(&link, &link.join("a").join("b"), false),
            Ok(true)
        );
    }
}
