//! Instance-scoped Safe-service credentials. Metadata never contains key material.
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub const TOKEN_FILE_ENV: &str = "ORBIT_SAFE_SERVICE_TOKEN_FILE";
pub const ORIGIN_ENV: &str = "ORBIT_SAFE_SERVICE_ORIGIN";
const MAX_DOCUMENT: u64 = 8192;
static EDIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// No Debug: errors and responses must never echo credentials.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Document {
    revision: String,
    pub origin: Option<String>,
    pub api_key: Option<String>,
}

#[derive(Serialize)]
pub struct Overview {
    pub configured: bool,
    pub source: &'static str,
    pub editable: bool,
    pub revision: String,
    pub origin: Option<String>,
    pub verification: &'static str,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Set {
        revision: String,
        origin: String,
        api_key: String,
    },
    Remove {
        revision: String,
    },
}

pub fn external() -> bool {
    std::env::var_os(TOKEN_FILE_ENV).is_some() || std::env::var_os(ORIGIN_ENV).is_some()
}

pub(super) fn valid_token(raw: &str) -> Result<String, &'static str> {
    let token = raw.trim();
    if raw.len() > 4096 || token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Safe API key must be one nonempty printable ASCII token, at most 4096 bytes");
    }
    Ok(token.into())
}

pub(super) fn valid_origin(raw: &str) -> Result<String, &'static str> {
    let u = reqwest::Url::parse(raw).map_err(|_| "Invalid Safe service origin")?;
    let loopback = u
        .host_str()
        .and_then(|h| h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    if u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.path() != "/"
        || !(u.scheme() == "https" || (u.scheme() == "http" && loopback))
    {
        return Err(
            "Safe service origin must be HTTPS without path, credentials, query or fragment; literal loopback HTTP is allowed for local tests",
        );
    }
    Ok(u.origin().ascii_serialization())
}

fn directory(state: &Path) -> PathBuf {
    state.join("safe-service")
}
fn path(state: &Path) -> PathBuf {
    directory(state).join("credential.json")
}

fn check_directory(state: &Path) -> Result<bool, &'static str> {
    let meta = match std::fs::symlink_metadata(directory(state)) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("Could not inspect Safe service settings"),
    };
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err("Safe service settings directory must not be a link");
    }
    // A folder this user owns that was left open (0755) is made private again, through the open folder (O_NOFOLLOW), never by path.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if let Ok(dir) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(directory(state))
        {
            tighten_if_ours(&dir, &meta, 0o700);
        }
    }
    let meta = std::fs::symlink_metadata(directory(state))
        .map_err(|_| "Could not inspect Safe service settings")?;
    check_private(&meta)?;
    Ok(true)
}

/// What a credential file or folder's mode and owner allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Privacy {
    /// Private to this user.
    Private,
    /// Owned by this user and only readable (or listable) by others (0755, 0644): made private again.
    Tighten,
    /// Writable by others: refused, never fixed and trusted.
    Writable,
    /// Owned by another user: refused, never touched.
    OtherOwner,
}

pub(crate) fn privacy(mode: u32, owner: u32, me: u32) -> Privacy {
    if owner != me {
        Privacy::OtherOwner
    } else if mode & 0o022 != 0 {
        Privacy::Writable
    } else if mode & 0o077 != 0 {
        Privacy::Tighten
    } else {
        Privacy::Private
    }
}

/// Refusal for a credential folder or file others could change.
pub(crate) const WRITABLE_BY_OTHERS: &str = "Orbit's Safe service settings (the safe-service folder in Orbit's state folder, or its credential.json) can be changed by other users, so they may have been changed by someone else. Orbit won't use them. Check them, then make the folder 700 and the file 600 (chmod), or remove them and set the Safe service up again.";
/// Refusal for a credential folder or file another user owns.
pub(crate) const OTHER_OWNER: &str = "Orbit's Safe service settings (the safe-service folder in Orbit's state folder, or its credential.json) belong to another user, so Orbit won't use or change them. Make them belong to this user (chown), with the folder at 700 and the file at 600, then try again.";
/// Refusal when the folder or file is readable by others and could not be made private.
pub(crate) const STILL_READABLE: &str = "Orbit's Safe service settings are readable by other users and Orbit couldn't make them private. Make the safe-service folder 700 and its credential.json 600 (chmod), then try again.";

/// Makes a file or folder this user owns private (`mode`) when others can only read it.
/// Anything writable by others, or owned by someone else, is left as it is.
fn tighten_if_ours(open: &std::fs::File, meta: &std::fs::Metadata, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // Judged on the open object (fstat), only when it is the one the path check saw.
        let Ok(now) = open.metadata() else {
            return;
        };
        if now.ino() != meta.ino() || now.dev() != meta.dev() {
            return;
        }
        // SAFETY: geteuid has no arguments or memory effects.
        if privacy(now.mode(), now.uid(), unsafe { libc::geteuid() }) == Privacy::Tighten {
            let _ = open.set_permissions(std::fs::Permissions::from_mode(mode));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (open, meta, mode);
    }
}

fn check_private(meta: &std::fs::Metadata) -> Result<(), &'static str> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no arguments or memory effects.
        match privacy(meta.mode(), meta.uid(), unsafe { libc::geteuid() }) {
            Privacy::Private => Ok(()),
            Privacy::Writable => Err(WRITABLE_BY_OTHERS),
            Privacy::OtherOwner => Err(OTHER_OWNER),
            // Still loose after the tighten.
            Privacy::Tighten => Err(STILL_READABLE),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        Err("Private Safe service settings are unsupported on this host")
    }
}

pub(super) fn load(state: &Path) -> Result<Option<Document>, &'static str> {
    if !check_directory(state)? {
        return Ok(None);
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match opts.open(path(state)) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Could not read private Safe service settings"),
    };
    let meta = file
        .metadata()
        .map_err(|_| "Could not inspect Safe service settings")?;
    if !meta.is_file() || meta.len() > MAX_DOCUMENT {
        return Err("Invalid Safe service settings file");
    }
    // Changed on the open file (fchmod), never by path.
    tighten_if_ours(&file, &meta, 0o600);
    let meta = file
        .metadata()
        .map_err(|_| "Could not inspect Safe service settings")?;
    check_private(&meta)?;
    let mut raw = Vec::new();
    file.take(MAX_DOCUMENT + 1)
        .read_to_end(&mut raw)
        .map_err(|_| "Could not read Safe service settings")?;
    if raw.len() as u64 > MAX_DOCUMENT {
        return Err("Safe service settings are too large");
    }
    let mut doc: Document =
        serde_json::from_slice(&raw).map_err(|_| "Invalid Safe service settings")?;
    if doc.revision.is_empty() || doc.revision.len() > 128 {
        return Err("Invalid Safe service settings revision");
    }
    match (&doc.origin, &doc.api_key) {
        (Some(origin), Some(token)) => {
            let origin = valid_origin(origin)?;
            let token = valid_token(token)?;
            doc.origin = Some(origin);
            doc.api_key = Some(token);
        }
        (None, None) => (),
        _ => return Err("Incomplete Safe service settings"),
    }
    Ok(Some(doc))
}

pub fn overview(state: &Path) -> Result<Overview, &'static str> {
    if external() {
        let origin = std::env::var(ORIGIN_ENV)
            .map_err(|_| "External Safe service configuration is incomplete")?;
        let origin = valid_origin(&origin)?;
        let file = std::env::var_os(TOKEN_FILE_ENV)
            .ok_or("External Safe service configuration is incomplete")?;
        super::service_reads::read_private_token(Path::new(&file))
            .map_err(|_| "External Safe service key is unavailable or invalid")?;
        return Ok(Overview {
            configured: true,
            source: "environment",
            editable: false,
            revision: "environment".into(),
            origin: Some(origin),
            verification: "not_checked",
        });
    }
    let doc = load(state)?;
    Ok(Overview {
        configured: doc.as_ref().is_some_and(|d| d.api_key.is_some()),
        source: if doc.as_ref().is_some_and(|d| d.api_key.is_some()) {
            "managed"
        } else {
            "none"
        },
        editable: cfg!(unix),
        revision: doc
            .as_ref()
            .map(|d| d.revision.clone())
            .unwrap_or_else(|| "absent".into()),
        origin: doc.and_then(|d| d.origin),
        verification: "not_checked",
    })
}

pub fn save(state: &Path, edit: Edit) -> Result<Overview, &'static str> {
    let _lock = EDIT_LOCK
        .lock()
        .map_err(|_| "Safe service settings are busy")?;
    if external() {
        return Err("Safe service key is managed by the host environment");
    }
    let current = overview(state)?;
    if !current.editable {
        return Err("Private Safe service settings are unsupported on this host");
    }
    let (expected, origin, api_key) = match edit {
        Edit::Set {
            revision,
            origin,
            api_key,
        } => (
            revision,
            Some(valid_origin(&origin)?),
            Some(valid_token(&api_key)?),
        ),
        Edit::Remove { revision } => (revision, None, None),
    };
    if expected != current.revision {
        return Err("Safe service settings changed; refresh before saving");
    }
    if !check_directory(state)? {
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(directory(state))
            .map_err(|_| "Could not create private Safe service settings")?;
    }
    check_directory(state)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory(state))
        .map_err(|_| "Could not save private Safe service settings")?;
    // Independent random revision, never a fingerprint of the key.
    let revision = temp
        .path()
        .file_name()
        .ok_or("Could not create settings revision")?
        .to_string_lossy()
        .into_owned();
    let doc = Document {
        revision,
        origin,
        api_key,
    };
    let bytes =
        serde_json::to_vec(&doc).map_err(|_| "Could not save private Safe service settings")?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Could not save private Safe service settings")?;
    temp.persist(path(state))
        .map_err(|_| "Could not save private Safe service settings")?;
    // Removal writes a key-free revision tombstone so an old editor cannot resurrect it.
    overview(state)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    fn set(revision: &str, key: &str) -> Edit {
        Edit::Set {
            revision: revision.into(),
            origin: "https://api.safe.global".into(),
            api_key: key.into(),
        }
    }

    #[test]
    fn safe_service_reads_are_private_metadata_and_never_create_files() {
        let state = tempfile::tempdir().unwrap();
        let initial = overview(state.path()).unwrap();
        assert!(!initial.configured);
        assert_eq!(initial.revision, "absent");
        assert!(!directory(state.path()).exists());
        let saved = save(state.path(), set("absent", "DISPOSABLE-KEY-A")).unwrap();
        let json = serde_json::to_string(&saved).unwrap();
        assert!(!json.contains("DISPOSABLE"));
        assert!(!json.contains("fingerprint"));
        assert!(!json.contains("api_key"));
        assert_eq!(saved.verification, "not_checked");
        assert_eq!(
            std::fs::metadata(path(state.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(directory(state.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[test]
    fn safe_service_rotation_remove_and_stale_edit_preserve_revision() {
        let state = tempfile::tempdir().unwrap();
        let first = save(state.path(), set("absent", "DISPOSABLE-KEY-A")).unwrap();
        let second = save(state.path(), set(&first.revision, "DISPOSABLE-KEY-B")).unwrap();
        assert_ne!(first.revision, second.revision);
        assert!(save(state.path(), set(&first.revision, "STALE-KEY")).is_err());
        assert_eq!(
            load(state.path()).unwrap().unwrap().api_key.as_deref(),
            Some("DISPOSABLE-KEY-B")
        );
        let removed = save(
            state.path(),
            Edit::Remove {
                revision: second.revision,
            },
        )
        .unwrap();
        assert!(!removed.configured);
        assert_ne!(removed.revision, "absent");
        assert!(save(state.path(), set("absent", "STALE-KEY")).is_err());
        let raw = std::fs::read_to_string(path(state.path())).unwrap();
        assert!(!raw.contains("DISPOSABLE"));
        assert_eq!(overview(state.path()).unwrap().revision, removed.revision);
    }

    #[test]
    fn safe_service_invalid_inputs_write_nothing_and_reveal_no_key() {
        let state = tempfile::tempdir().unwrap();
        for origin in [
            "http://safe.example",
            "https://user:secret@safe.example",
            "https://safe.example/path",
            "https://safe.example?key=secret",
            "https://safe.example/#secret",
        ] {
            let error = save(
                state.path(),
                Edit::Set {
                    revision: "absent".into(),
                    origin: origin.into(),
                    api_key: "DISPOSABLE-KEY".into(),
                },
            )
            .err()
            .unwrap();
            assert!(!error.contains("DISPOSABLE"));
            assert!(!error.contains("secret"));
        }
        for token in [
            "".to_string(),
            "two words".into(),
            "x".repeat(4097),
            "secret\nsecond".into(),
        ] {
            assert!(save(state.path(), set("absent", &token)).is_err());
        }
        assert!(!directory(state.path()).exists());
        assert!(valid_origin("http://127.0.0.1:3210").is_ok());
        assert!(valid_origin("http://localhost:3210").is_err());
    }

    /// A loose folder and file this user owns are made private again (0700 / 0600) and still read.
    #[test]
    fn a_loose_safe_service_folder_and_file_are_made_private_and_still_read() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let state = tempfile::tempdir().unwrap();
        let saved = save(state.path(), set("absent", "DISPOSABLE")).unwrap();
        std::fs::set_permissions(
            directory(state.path()),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        std::fs::set_permissions(path(state.path()), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        let read = overview(state.path()).unwrap();
        assert_eq!(read.revision, saved.revision);
        assert_eq!(mode(&directory(state.path())), 0o700);
        assert_eq!(mode(&path(state.path())), 0o600);
        save(
            state.path(),
            Edit::Remove {
                revision: saved.revision,
            },
        )
        .unwrap();
    }

    /// Only read-only looseness is fixed; anything others could write, or another user owns, is refused.
    #[test]
    fn only_a_read_only_loose_mode_is_tightened() {
        let me = 501;
        assert_eq!(privacy(0o40700, me, me), Privacy::Private);
        assert_eq!(privacy(0o40755, me, me), Privacy::Tighten);
        assert_eq!(privacy(0o100644, me, me), Privacy::Tighten);
        for writable in [0o40775, 0o40777, 0o100664, 0o100666, 0o40720] {
            assert_eq!(privacy(writable, me, me), Privacy::Writable, "{writable:o}");
        }
        for any in [0o40700, 0o40755, 0o40777] {
            assert_eq!(privacy(any, 0, me), Privacy::OtherOwner, "{any:o}");
        }
        assert!(OTHER_OWNER.contains("another user"));
    }

    /// The mode is changed on the open file or folder (fchmod), never by path.
    #[test]
    fn permissions_change_through_the_open_descriptor() {
        const SRC: &str = include_str!("service_credentials.rs");
        let prod = SRC.split("#[cfg(test)]").next().unwrap();
        let at = prod.find("fn tighten_if_ours(").unwrap();
        let body = &prod[at..at + 900];
        assert!(body.contains("open.set_permissions("));
        assert!(!body.contains("std::fs::set_permissions("));
        assert!(prod.contains("libc::O_DIRECTORY | libc::O_NOFOLLOW"));
    }

    #[test]
    fn a_writable_folder_or_file_is_refused_and_left_as_it_is() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        for (dir_mode, file_mode) in [(0o775, 0o600), (0o777, 0o600), (0o700, 0o666)] {
            let state = tempfile::tempdir().unwrap();
            save(state.path(), set("absent", "DISPOSABLE")).unwrap();
            std::fs::set_permissions(
                path(state.path()),
                std::fs::Permissions::from_mode(file_mode),
            )
            .unwrap();
            std::fs::set_permissions(
                directory(state.path()),
                std::fs::Permissions::from_mode(dir_mode),
            )
            .unwrap();
            let Err(e) = overview(state.path()) else {
                panic!("{dir_mode:o}/{file_mode:o} was accepted");
            };
            assert_eq!(e, WRITABLE_BY_OTHERS, "{dir_mode:o}/{file_mode:o}");
            assert!(e.contains("may have been changed by someone else"));
            assert_eq!(
                mode(&directory(state.path())),
                dir_mode,
                "never fixed and trusted"
            );
            assert_eq!(mode(&path(state.path())), file_mode);
            std::fs::set_permissions(
                directory(state.path()),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
    }

    #[test]
    fn safe_service_unsafe_files_and_directories_are_refused() {
        let state = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        symlink(elsewhere.path(), directory(state.path())).unwrap();
        assert!(overview(state.path()).is_err());
        assert!(save(state.path(), set("absent", "DISPOSABLE")).is_err());
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
        std::fs::remove_file(directory(state.path())).unwrap();
        let _saved = save(state.path(), set("absent", "DISPOSABLE")).unwrap();
        std::fs::remove_file(path(state.path())).unwrap();
        symlink(elsewhere.path().join("missing"), path(state.path())).unwrap();
        assert!(overview(state.path()).is_err());
    }
}
