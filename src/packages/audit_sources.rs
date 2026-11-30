//! Offline compiler inputs for an explicit audit. No fetch and no source overlay.
use crate::{Error, Result};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StagedAuditSource {
    /// Exact allowlisted owner/repo, not a combined union identity.
    pub source: String,
    /// Full immutable commit SHA; must exist in the staged Git object store.
    pub revision: String,
    /// Offline Git checkout including objects. Bare archives are not identity evidence.
    pub directory: String,
}

pub struct AuditSources {
    _work: tempfile::TempDir,
    pub directory: String,
    pub provenance: BTreeMap<String, String>,
}
fn err(message: impl Into<String>) -> Error {
    Error::Config(message.into())
}
fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    git_input(dir, args, None)
}
fn git_input(dir: &Path, args: &[&str], input: Option<std::fs::File>) -> Result<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .arg("--no-replace-objects")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
    if let Some(input) = input {
        command.stdin(input);
    }
    let output = command
        .output()
        .map_err(|e| err(format!("offline source Git read: {e}")))?;
    if !output.status.success() {
        return Err(err(
            "offline source Git read failed; stage the complete commit and its objects locally",
        ));
    }
    Ok(output.stdout)
}
fn git_text(dir: &Path, args: &[&str]) -> Result<String> {
    String::from_utf8(git(dir, args)?)
        .map(|s| s.trim().to_string())
        .map_err(|_| err("non-UTF8 Git identity"))
}
impl AuditSources {
    pub fn prepare(sources: &[StagedAuditSource], manifest_ref: Option<&str>) -> Result<Self> {
        Self::prepare_at(
            sources,
            manifest_ref,
            crate::compose::REVIEWED_INTEGRATIONS_REF,
        )
    }
    fn prepare_at(
        sources: &[StagedAuditSource],
        manifest_ref: Option<&str>,
        default_revision: &str,
    ) -> Result<Self> {
        if sources.is_empty() || sources.len() > crate::compose::ALLOWLISTED_SOURCES.len() {
            return Err(err(
                "staged_sources requires one entry per independent source (no duplicates)",
            ));
        }
        let mut provenance = BTreeMap::new();
        for source in sources {
            let parsed =
                super::IntegrationsRef::parse(&format!("{}@{}", source.source, source.revision))
                    .map_err(err)?;
            if !crate::compose::ALLOWLISTED_SOURCES.contains(&parsed.source().as_str()) {
                return Err(err("offline audit source is not allowlisted"));
            }
            if provenance
                .insert(source.source.clone(), source.revision.clone())
                .is_some()
            {
                return Err(err("duplicate staged source"));
            }
        }
        if provenance
            .get(&crate::compose::default_source())
            .map(String::as_str)
            != Some(default_revision)
        {
            return Err(err(
                "offline audit requires the default source at Orbit's reviewed integrations ref",
            ));
        }
        if let Some(raw) = manifest_ref {
            let declared = super::IntegrationsRef::parse(raw).map_err(err)?;
            if provenance.get(&declared.source()) != Some(&declared.sha) {
                return Err(err(
                    "signed manifest integrations_ref is missing or differs from staged_sources",
                ));
            }
        }
        let work = tempfile::Builder::new()
            .prefix("orbit-audit-sources-")
            .tempdir()
            .map_err(|e| err(e.to_string()))?;
        let mut staged: Vec<(PathBuf, String)> = Vec::new();
        // The default owns token-list fallback, exactly as normal composition.
        let mut ordered: Vec<_> = sources.iter().collect();
        ordered.sort_by_key(|s| {
            (
                s.source != crate::compose::default_source(),
                s.source.clone(),
            )
        });
        for (index, source) in ordered.iter().enumerate() {
            let path = Path::new(&source.directory);
            if git_text(
                path,
                &[
                    "rev-parse",
                    "--verify",
                    &format!("{}^{{commit}}", source.revision),
                ],
            )
            .ok()
            .as_deref()
                != Some(source.revision.as_str())
            {
                return Err(err(
                    "staged source does not contain its declared immutable commit",
                ));
            }
            let origin = git_text(path, &["config", "--get", "remote.origin.url"])?;
            if origin != format!("https://github.com/{}", source.source)
                && origin != format!("https://github.com/{}.git", source.source)
            {
                return Err(err(
                    "staged source origin does not match its declared repository",
                ));
            }
            // Materialize immutable blobs, not mutable working files; no filters,
            // export-ignore, symlinks, submodules, or user checkout race can alter inputs.
            let snapshot = work.path().join(format!("source-{index}"));
            std::fs::create_dir(&snapshot).map_err(|e| err(e.to_string()))?;
            materialize_revision(path, &source.revision, &snapshot)?;
            staged.push((snapshot, source.source.clone()));
        }
        let union = work.path().join("union");
        std::fs::create_dir(&union).map_err(|e| err(e.to_string()))?;
        crate::compose::transpile::merge_instruction_union(&union, &staged)?;
        let directory = union.to_string_lossy().into_owned();
        if !crate::compose::transpile::assets_present(&directory) {
            return Err(err("offline source union is missing compiler assets"));
        }
        Ok(Self {
            _work: work,
            directory,
            provenance,
        })
    }
}

/// Export only immutable Git blobs; working-tree mutations cannot alter compiler inputs.
pub(crate) fn materialize_revision(path: &Path, revision: &str, snapshot: &Path) -> Result<()> {
    let mut blobs = Vec::new();
    for row in git(path, &["ls-tree", "-rz", "--full-tree", revision])?
        .split(|b| *b == 0)
        .filter(|r| !r.is_empty())
    {
        let row = std::str::from_utf8(row).map_err(|_| err("non-UTF8 source path"))?;
        let (header, name) = row
            .split_once('\t')
            .ok_or_else(|| err("invalid Git tree entry"))?;
        let parts: Vec<_> = header.split_whitespace().collect();
        if parts.len() != 3 || !["100644", "100755"].contains(&parts[0]) || parts[1] != "blob" {
            return Err(err(
                "offline audit refuses symlinks, submodules and non-file source entries",
            ));
        }
        let relative = Path::new(name);
        if relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(err("unsafe source path"));
        }
        blobs.push((relative.to_path_buf(), parts[2].to_string()));
    }
    // One batch process per repository, with file-backed stdin: neither
    // per-blob process overhead nor pipe-buffer deadlocks on large trees.
    use std::io::{Seek, Write};
    let mut request = tempfile::tempfile().map_err(|e| err(e.to_string()))?;
    for (_, oid) in &blobs {
        writeln!(request, "{oid}").map_err(|e| err(e.to_string()))?;
    }
    request.rewind().map_err(|e| err(e.to_string()))?;
    let response = git_input(path, &["cat-file", "--batch"], Some(request))?;
    let mut remaining = response.as_slice();
    for (relative, oid) in blobs {
        let end = remaining
            .iter()
            .position(|b| *b == b'\n')
            .ok_or_else(|| err("incomplete Git blob header"))?;
        let header =
            std::str::from_utf8(&remaining[..end]).map_err(|_| err("invalid Git blob header"))?;
        let fields: Vec<_> = header.split_whitespace().collect();
        if fields.len() != 3 || fields[0] != oid || fields[1] != "blob" {
            return Err(err("missing or mismatched offline Git blob"));
        }
        let size: usize = fields[2]
            .parse()
            .map_err(|_| err("invalid Git blob size"))?;
        remaining = &remaining[end + 1..];
        if size >= remaining.len() || remaining[size] != b'\n' {
            return Err(err("incomplete Git blob"));
        }
        let target = snapshot.join(relative);
        std::fs::create_dir_all(target.parent().unwrap()).map_err(|e| err(e.to_string()))?;
        std::fs::write(target, &remaining[..size]).map_err(|e| err(e.to_string()))?;
        remaining = &remaining[size + 1..];
    }
    if !remaining.is_empty() {
        return Err(err("unexpected trailing Git blob data"));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn concurrent_revision_snapshots_never_follow_working_tree_changes() {
        let root = tempfile::tempdir().unwrap();
        let source = crate::compose::default_source();
        let repo = root.path().join("integrations").join(&source);
        let first = fixture(
            &repo,
            &source,
            &[
                ("instructions/value.yaml", "first"),
                ("blueprints/base.yaml", "base"),
                ("token-lists/prod-token-list.json", "{}"),
            ],
        );
        let second = fixture(&repo, &source, &[("instructions/value.yaml", "second")]);
        let outputs = std::thread::scope(|scope| {
            let a = scope.spawn(|| {
                crate::compose::transpile::ensure_integrations_for(
                    root.path(),
                    &source,
                    &first.revision,
                )
            });
            let b = scope.spawn(|| {
                crate::compose::transpile::ensure_integrations_for(
                    root.path(),
                    &source,
                    &second.revision,
                )
            });
            [a.join().unwrap().unwrap(), b.join().unwrap().unwrap()]
        });
        assert_eq!(
            std::fs::read_to_string(outputs[0].join("instructions/value.yaml")).unwrap(),
            "first"
        );
        assert_eq!(
            std::fs::read_to_string(outputs[1].join("instructions/value.yaml")).unwrap(),
            "second"
        );
        assert_ne!(outputs[0], outputs[1]);
        assert_eq!(
            git_text(&repo, &["rev-parse", "HEAD"]).unwrap(),
            second.revision
        );
        assert_eq!(
            crate::compose::transpile::ensure_integrations_for(
                root.path(),
                &source,
                &first.revision
            )
            .unwrap(),
            outputs[0]
        );
    }
    fn fixture(root: &Path, source: &str, files: &[(&str, &str)]) -> StagedAuditSource {
        std::fs::create_dir_all(root).unwrap();
        git(root, &["init", "-q"]).unwrap();
        for (name, data) in files {
            let file = root.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, data).unwrap();
        }
        git(root, &["add", "."]).unwrap();
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "fixture",
            ],
        )
        .unwrap();
        git(
            root,
            &[
                "config",
                "remote.origin.url",
                &format!("https://github.com/{source}"),
            ],
        )
        .unwrap();
        StagedAuditSource {
            source: source.into(),
            revision: git_text(root, &["rev-parse", "HEAD"]).unwrap(),
            directory: root.to_string_lossy().into_owned(),
        }
    }
    fn baseline(root: &Path) -> StagedAuditSource {
        fixture(
            root,
            &crate::compose::default_source(),
            &[
                ("instructions/base.yaml", "base"),
                ("blueprints/base.yaml", "base"),
                ("token-lists/prod-token-list.json", "{}"),
            ],
        )
    }
    #[test]
    fn offline_union_uses_committed_bytes_and_preserves_independent_pins() {
        let work = tempfile::tempdir().unwrap();
        let base = baseline(&work.path().join("base"));
        let extra = fixture(
            &work.path().join("extra"),
            "Meph1587/hypercore-integrations",
            &[("instructions-x/hyper.yaml", "reviewed")],
        );
        let revision = base.revision.clone();
        let declared = format!("{}@{}", extra.source, extra.revision);
        std::fs::write(
            Path::new(&extra.directory).join("instructions-x/hyper.yaml"),
            "tampered working tree",
        )
        .unwrap();
        std::fs::write(
            Path::new(&extra.directory).join("instructions-x/untracked.yaml"),
            "untrusted",
        )
        .unwrap();
        let result = AuditSources::prepare_at(&[extra, base], Some(&declared), &revision).unwrap();
        assert_eq!(result.provenance.len(), 2);
        assert_eq!(
            std::fs::read_to_string(Path::new(&result.directory).join("instructions-x/hyper.yaml"))
                .unwrap(),
            "reviewed"
        );
        assert!(
            !Path::new(&result.directory)
                .join("instructions-x/untracked.yaml")
                .exists()
        );
    }
    #[test]
    fn offline_union_refuses_missing_pin_wrong_origin_and_conflicts() {
        let work = tempfile::tempdir().unwrap();
        let base = baseline(&work.path().join("base"));
        let mut extra = fixture(
            &work.path().join("extra"),
            "Meph1587/hypercore-integrations",
            &[("instructions/base.yaml", "conflicting")],
        );
        let revision = base.revision.clone();
        let mut sources = vec![base, extra];
        assert!(
            AuditSources::prepare_at(&sources, None, &revision)
                .err()
                .unwrap()
                .to_string()
                .contains("collision")
        );
        let declared = format!("Meph1587/hypercore-integrations@{}", "0".repeat(40));
        assert!(
            AuditSources::prepare_at(&sources, Some(&declared), &revision)
                .err()
                .unwrap()
                .to_string()
                .contains("signed manifest")
        );
        extra = sources.pop().unwrap();
        git(
            Path::new(&extra.directory),
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/Other/repo",
            ],
        )
        .unwrap();
        sources.push(extra);
        assert!(
            AuditSources::prepare_at(&sources, None, &revision)
                .err()
                .unwrap()
                .to_string()
                .contains("origin")
        );
        sources[1].revision = "0".repeat(40);
        assert!(
            AuditSources::prepare_at(&sources, None, &revision)
                .err()
                .unwrap()
                .to_string()
                .contains("immutable commit")
        );
    }
    #[test]
    fn offline_union_refuses_symlink_blobs() {
        let work = tempfile::tempdir().unwrap();
        let base = baseline(&work.path().join("base"));
        let revision = base.revision.clone();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                "/etc/passwd",
                Path::new(&base.directory).join("instructions/link"),
            )
            .unwrap();
            git(Path::new(&base.directory), &["add", "."]).unwrap();
            git(
                Path::new(&base.directory),
                &[
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    "symlink",
                ],
            )
            .unwrap();
            let mut base = base;
            base.revision = git_text(Path::new(&base.directory), &["rev-parse", "HEAD"]).unwrap();
            let revision = base.revision.clone();
            assert!(
                AuditSources::prepare_at(&[base], None, &revision)
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("symlinks")
            );
        }
        let _ = revision;
    }
}
