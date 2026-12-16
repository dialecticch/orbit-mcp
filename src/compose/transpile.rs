//! In-process forward transpile: stage the pinned makina-integrations assets, render the
//! caliber into the PoC's directory nesting, call the pinned `transpiler` crate, and parse
//! the result back with the same crate.

use std::path::{Path, PathBuf};

use crate::{Error, Result, instructions::InstructionLibrary, settings::RootfileSource};

/// The pinned transpiler rev (Cargo.toml `rev = …`), surfaced in every compose result.
pub const TRANSPILER_REV: &str = "77c13183bbf227231578816aa27db2662de707bc";

/// What compose needs on disk (config `[compose]`): the staged makina-integrations checkout.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ComposeReadiness {
    pub in_process_transpiler: bool,
    pub transpiler_rev: &'static str,
    pub integrations_dir: Option<String>,
    pub integrations_ref: Option<String>,
    pub assets_present: bool,
    pub detail: String,
}

pub fn readiness(settings: &crate::settings::Settings) -> ComposeReadiness {
    let (dir, r#ref) = match &settings.compose {
        Some(c) => (
            Some(c.integrations_dir.clone()),
            Some(c.integrations_ref.clone()),
        ),
        None => (None, None),
    };
    let assets_present = dir.as_deref().map(assets_ok).unwrap_or(false);
    let detail = match (&dir, assets_present) {
        // Shown after a refused compose, so it points at what would help.
        (None, _) => format!(
            "no [compose] section, which is normal — Orbit stages {} at its reviewed ref into \
             the state dir the first time it composes. Set [compose] only to pin a different ref \
             or point at your own checkout.",
            crate::compose::INTEGRATIONS_REPO
        ),
        (Some(d), false) => format!(
            "[compose].integrations_dir `{d}` is missing instructions/, blueprints/ or token-lists/prod-token-list.json"
        ),
        (Some(_), true) => "in-process transpile ready (forward and parse paths share one pinned crate — rev skew impossible)".into(),
    };
    ComposeReadiness {
        in_process_transpiler: true,
        transpiler_rev: TRANSPILER_REV,
        integrations_dir: dir,
        integrations_ref: r#ref,
        assets_present,
        detail,
    }
}

pub fn assets_present(dir: &str) -> bool {
    assets_ok(dir)
}

/// Stages an allowlisted catalog at the pinned ref into `<state>/integrations/<owner>/<repo>/`
/// (public repos, no token). Compose and audit share these checkouts. Revision snapshots are
/// immutable; the object cache is fetched under a cross-process lock and readers never check
/// out its working tree.
///
/// [`ensure_integrations`] uses the production-default source; use
/// [`ensure_integrations_for`] when a package names the test catalog.
pub fn ensure_integrations(
    state_dir: &std::path::Path,
    git_ref: &str,
) -> crate::Result<std::path::PathBuf> {
    ensure_integrations_for(state_dir, &crate::compose::default_source(), git_ref)
}

/// Stage one allowlisted `<owner>/<repo>` at `git_ref`.
pub fn ensure_integrations_for(
    state_dir: &std::path::Path,
    source: &str,
    git_ref: &str,
) -> crate::Result<std::path::PathBuf> {
    let source = crate::compose::owner_repo(source);
    let Some(repo) = crate::compose::allowlisted_clone_url(&source) else {
        return Err(crate::Error::Config(format!(
            "refusing to clone `{source}` — not an allowlisted integrations catalog"
        )));
    };
    // An immutable snapshot is published by atomic rename, so a hit needs no
    // lock -- and must not wait behind another process's network fetch.
    let immutable = is_full_sha(git_ref);
    let snapshots = state_dir
        .join("integrations")
        .join("_snapshots")
        .join(&source);
    let cached = snapshots.join(git_ref.to_ascii_lowercase());
    if immutable && cached.is_dir() {
        return Ok(cached);
    }
    let dir = state_dir.join("integrations").join(&source);
    let parent = dir
        .parent()
        .ok_or_else(|| Error::Config("source parent missing".into()))?;
    std::fs::create_dir_all(parent).map_err(|e| Error::Config(format!("source cache: {e}")))?;
    let lock_path = dir.with_extension("stage.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|e| Error::Config(format!("source lock: {e}")))?;
    lock.lock()
        .map_err(|e| Error::Config(format!("source lock: {e}")))?;
    let run = |args: &[&str], cwd: Option<&std::path::Path>| -> crate::Result<String> {
        let mut c = git(args, cwd);
        let out = c
            .output()
            .map_err(|e| crate::Error::Config(format!("git {args:?}: {e} (is git installed?)")))?;
        if !out.status.success() {
            return Err(crate::Error::Config(format!(
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    // Re-checked under the lock: another process may have published it while
    // this one waited.
    if immutable && cached.is_dir() {
        return Ok(cached);
    }
    // A previously fetched immutable object needs no network refresh. This
    // also lets independent offline callers stage their exact pinned inputs.
    let local_revision = if immutable && dir.join(".git").is_dir() {
        run(
            &["rev-parse", "--verify", &format!("{git_ref}^{{commit}}")],
            Some(&dir),
        )
        .ok()
        .filter(|sha| sha.eq_ignore_ascii_case(git_ref))
    } else {
        None
    };
    // An immutable object already present needs no fetch, and HEAD never moves.
    if local_revision.is_none() {
        download_source(&repo, &dir, git_ref, SOURCE_DOWNLOAD_LIMIT)?;
    }
    let resolved = match local_revision {
        Some(revision) => revision,
        None => run(
            &["rev-parse", "--verify", "FETCH_HEAD^{commit}"],
            Some(&dir),
        )?,
    };
    if !is_full_sha(&resolved) || (immutable && !resolved.eq_ignore_ascii_case(git_ref)) {
        return Err(Error::Config(
            "fetched source does not match requested commit".into(),
        ));
    }
    std::fs::create_dir_all(&snapshots).map_err(|e| Error::Config(format!("snapshot dir: {e}")))?;
    let dest = snapshots.join(&resolved);
    if dest.is_dir() {
        return Ok(dest);
    }
    let work = tempfile::Builder::new()
        .prefix(".snapshot-")
        .tempdir_in(&snapshots)
        .map_err(|e| Error::Config(format!("snapshot staging: {e}")))?;
    crate::packages::audit_sources::materialize_revision(&dir, &resolved, work.path())?;
    let dir = work.path();
    let production = source == crate::compose::default_source();
    if production && !assets_ok(&dir.to_string_lossy()) {
        return Err(crate::Error::Config(format!(
            "staged {repo}@{git_ref} at {} but it is missing instructions/, blueprints/ or token-lists/prod-token-list.json",
            dir.display()
        )));
    }
    if !production && !dir.join("instructions").is_dir() && !dir.join("instructions-x").is_dir() {
        return Err(crate::Error::Config(format!(
            "staged {repo}@{git_ref} at {} but it has no instructions/ or instructions-x/",
            dir.display()
        )));
    }
    std::fs::rename(work.path(), &dest)
        .map_err(|e| Error::Config(format!("snapshot publish: {e}")))?;
    Ok(dest)
}

/// How long one download step of a package source may take before Orbit gives it up.
pub const SOURCE_DOWNLOAD_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

/// `git` as every caller here runs it: no prompts, no inherited repository, no secrets.
fn git(args: &[&str], cwd: Option<&Path>) -> std::process::Command {
    let mut c = std::process::Command::new("git");
    c.arg("--no-replace-objects")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    // Git never sees the keystore passphrase (canonical env names only; no Settings here).
    crate::secrets::scrub(&mut c, None);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    c
}

/// One git step that talks to the network, bounded by `limit`. A failure or a step that does
/// not finish in time is [`crate::Error::SourceDownload`]; a stalled transfer is given up early.
fn git_download(
    args: &[&str],
    cwd: Option<&Path>,
    limit: std::time::Duration,
) -> crate::Result<()> {
    use std::io::Read;
    let mut c = git(args, cwd);
    c.env("GIT_HTTP_LOW_SPEED_LIMIT", "1000")
        .env("GIT_HTTP_LOW_SPEED_TIME", "30")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = c
        .spawn()
        .map_err(|e| crate::Error::Config(format!("git {args:?}: {e} (is git installed?)")))?;
    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(crate::Error::SourceDownload {
                    detail: format!("git {} did not finish in {} s", args[0], limit.as_secs()),
                });
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(e) => {
                return Err(crate::Error::SourceDownload {
                    detail: format!("git {}: {e}", args[0]),
                });
            }
        }
    };
    if status.success() {
        return Ok(());
    }
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    Err(crate::Error::SourceDownload {
        detail: format!("git {} failed: {}", args[0], stderr.trim()),
    })
}

/// Bring `git_ref` of `repo` into the object cache at `dir`, cloning it first when it isn't
/// there. A clone that fails leaves nothing behind, so the next attempt starts clean.
fn download_source(
    repo: &str,
    dir: &Path,
    git_ref: &str,
    limit: std::time::Duration,
) -> crate::Result<()> {
    if !dir.join(".git").is_dir() {
        let dest = dir.to_string_lossy();
        if let Err(e) = git_download(&["clone", "-q", "--no-checkout", repo, &dest], None, limit) {
            let _ = std::fs::remove_dir_all(dir);
            return Err(e);
        }
    }
    git_download(&["fetch", "-q", "origin", git_ref], Some(dir), limit)
}

/// A 40-hex-digit commit id: the only ref a snapshot may be keyed by.
fn is_full_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn assets_ok(dir: &str) -> bool {
    let d = Path::new(dir);
    d.join("instructions").is_dir()
        && d.join("blueprints").is_dir()
        && d.join("token-lists/prod-token-list.json").is_file()
}

/// Link the source's definition folders into the work dir. A link an earlier run left there is
/// replaced: it points at that run's sources, which may be gone.
fn stage_links(integrations_dir: &Path, work: &Path) -> Result<()> {
    for sub in [
        "instructions",
        "blueprints",
        "instructions-x",
        "blueprints-x",
    ] {
        let src = integrations_dir.join(sub);
        let link = work.join(sub);
        if std::fs::symlink_metadata(&link).is_ok_and(|m| m.file_type().is_symlink()) {
            std::fs::remove_file(&link).map_err(|e| Error::Config(format!("stage {sub}: {e}")))?;
        }
        if !src.is_dir() {
            continue;
        }
        if !link.exists() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(src, &link)
                .map_err(|e| Error::Config(format!("stage {sub}: {e}")))?;
        }
    }
    Ok(())
}

/// Rendered caliber to rootfile.toml plus parsed library. Stages the PoC's nesting
/// (`<work>/calibers/<chain>/<name>/caliber.yaml`) so the rendered
/// `!include "../../../instructions/…"` resolves against the staged assets.
/// Transpiler errors surface verbatim; a root is never fabricated.
pub async fn transpile(
    integrations_dir: &str,
    caliber_yaml: &str,
    work: &Path,
) -> Result<(InstructionLibrary, PathBuf)> {
    if !assets_ok(integrations_dir) {
        return Err(Error::Config(format!(
            "integrations assets incomplete at {integrations_dir} — need instructions/, blueprints/, token-lists/prod-token-list.json (staged at the PINNED ref)"
        )));
    }
    let nest = work.join("calibers/chain/safe");
    std::fs::create_dir_all(&nest).map_err(|e| Error::Config(format!("stage dir: {e}")))?;
    // The rendered `!include "../../../instructions/<file>"` (and `instructions-x/` for
    // `-x`-sourced positions) resolves against links staged at <work>/<sub>, with blueprints
    // beside them; the `-x` links are staged only when the source has them.
    stage_links(Path::new(integrations_dir), work)?;
    let input = nest.join("caliber.yaml");
    std::fs::write(&input, caliber_yaml)
        .map_err(|e| Error::Config(format!("write caliber: {e}")))?;
    let output = nest.join("rootfile.toml");
    let token_list = Path::new(integrations_dir).join("token-lists/prod-token-list.json");

    // The PoC invokes `transpiler -i … -o … -t …` (no helpers list — the
    // rendered config block inlines helper addresses).
    let cli = transpiler::cli::Cli {
        command: None,
        output_file: output.clone(),
        input_file: input,
        token_list: Some(token_list),
        helpers: None,
    };
    transpiler::run(&cli)
        .await
        .map_err(|e| Error::Config(format!("transpiler failed (verbatim): {e:?}")))?;

    let lib = InstructionLibrary::load(&RootfileSource::Local(output.clone())).await?;
    Ok((lib, output))
}

/// Merge identical definitions across sources; refuse differing definitions.
/// Token-lists come from the first source (production by convention).
pub fn merge_instruction_union(dest: &Path, sources: &[(PathBuf, String)]) -> crate::Result<()> {
    use std::collections::BTreeMap;

    fn merge_tree(
        src: &Path,
        dest: &Path,
        relative: &Path,
        source: &str,
        claimed: &mut BTreeMap<PathBuf, String>,
    ) -> crate::Result<()> {
        let target = dest.join(relative);
        let metadata = std::fs::symlink_metadata(src)
            .map_err(|e| Error::Config(format!("union read {}: {e}", src.display())))?;
        if !metadata.is_file() && !metadata.is_dir() {
            return Err(Error::Config(format!(
                "union refuses non-file/directory entry: {} from {source}",
                relative.display()
            )));
        }
        if let Some(previous) = claimed.get(relative) {
            let same_kind = metadata.is_dir() == target.is_dir();
            let identical = same_kind
                && (metadata.is_dir()
                    || std::fs::read(src)
                        .and_then(|bytes| std::fs::read(&target).map(|held| held == bytes))
                        .map_err(|e| {
                            Error::Config(format!("union compare {}: {e}", relative.display()))
                        })?);
            if !identical {
                return Err(Error::InstructionKeyCollision {
                    file: relative.display().to_string(),
                    first: previous.clone(),
                    second: source.to_string(),
                });
            }
        } else {
            claimed.insert(relative.to_path_buf(), source.to_string());
            if metadata.is_dir() {
                std::fs::create_dir_all(&target).map_err(|e| {
                    Error::Config(format!("union directory {}: {e}", target.display()))
                })?;
            } else {
                #[cfg(unix)]
                std::os::unix::fs::symlink(src, &target)
                    .map_err(|e| Error::Config(format!("union link {}: {e}", target.display())))?;
            }
        }
        if metadata.is_dir() {
            let mut entries = std::fs::read_dir(src)
                .map_err(|e| Error::Config(format!("union directory {}: {e}", src.display())))?
                .collect::<std::io::Result<Vec<_>>>()
                .map_err(|e| Error::Config(format!("union entries: {e}")))?;
            entries.sort_by_key(|entry| entry.file_name());
            for entry in entries {
                merge_tree(
                    &entry.path(),
                    dest,
                    &relative.join(entry.file_name()),
                    source,
                    claimed,
                )?;
            }
        }
        Ok(())
    }

    let mut claimed = BTreeMap::new();
    for (dir, source_name) in sources {
        for family in [
            "instructions",
            "instructions-x",
            "blueprints",
            "blueprints-x",
        ] {
            let src = dir.join(family);
            if !src.is_dir() {
                continue;
            }
            merge_tree(&src, dest, Path::new(family), source_name, &mut claimed)?;
        }
        let tl = dir.join("token-lists/prod-token-list.json");
        let dest_tl = dest.join("token-lists/prod-token-list.json");
        if tl.is_file() && !dest_tl.is_file() {
            std::fs::create_dir_all(dest.join("token-lists"))
                .map_err(|e| crate::Error::Config(format!("union token-lists: {e}")))?;
            std::fs::copy(&tl, &dest_tl)
                .map_err(|e| crate::Error::Config(format!("union token-list copy: {e}")))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod download_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn local_repo(at: &Path) -> String {
        let run = |args: &[&str]| {
            let out = git(args, Some(at))
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run(&["init", "-q", "."]);
        std::fs::write(at.join("a.txt"), "a").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-q", "-m", "a"]);
        run(&["rev-parse", "HEAD"])
    }

    /// A source that can't be reached is its own typed error, leaves no half-made checkout,
    /// and the same call works once the source answers: no restart, nothing to clean by hand.
    #[test]
    fn an_unreachable_source_is_typed_and_the_retry_starts_clean() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin");
        std::fs::create_dir_all(&origin).unwrap();
        let sha = local_repo(&origin);
        let dir = tmp.path().join("cache").join("owner").join("repo");
        std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
        // Nothing listens on port 1.
        let err = download_source(
            "http://127.0.0.1:1/owner/repo",
            &dir,
            &sha,
            SOURCE_DOWNLOAD_LIMIT,
        )
        .unwrap_err();
        assert!(
            matches!(err, crate::Error::SourceDownload { .. }),
            "{err:?}"
        );
        assert!(
            err.to_string()
                .starts_with("the package source could not be downloaded")
        );
        assert!(!dir.exists(), "a failed clone leaves nothing behind");
        download_source(&origin.to_string_lossy(), &dir, &sha, SOURCE_DOWNLOAD_LIMIT).unwrap();
        assert!(dir.join(".git").is_dir());
    }

    /// A source that accepts the connection and never answers is given up at the limit.
    #[test]
    fn a_source_that_never_answers_is_given_up_at_the_limit() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        let started = Instant::now();
        let err = download_source(
            &format!("http://127.0.0.1:{port}/owner/repo"),
            &dir,
            &"a".repeat(40),
            Duration::from_secs(2),
        )
        .unwrap_err();
        assert!(
            matches!(&err, crate::Error::SourceDownload { detail } if detail.contains("did not finish")),
            "{err:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
        assert!(!dir.exists());
        drop(listener);
    }
}

#[cfg(test)]
mod union_tests {
    use super::*;

    fn write_yaml(dir: &Path, family: &str, stem: &str, body: &str) {
        let d = dir.join(family);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(format!("{stem}.yaml")), body).unwrap();
    }

    /// A refused compose leaves its work dir, and the sources it linked to can be gone by the next
    /// try: the confirmed retry stages the new ones.
    #[cfg(unix)]
    #[test]
    fn a_retry_replaces_the_links_of_an_earlier_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (gone, now, work) = (
            tmp.path().join("gone"),
            tmp.path().join("now"),
            tmp.path().join("work"),
        );
        std::fs::create_dir_all(&work).unwrap();
        write_yaml(&gone, "instructions", "old", "a: 1");
        write_yaml(&gone, "blueprints-x", "old", "a: 1");
        write_yaml(&now, "instructions", "new", "a: 2");
        stage_links(&gone, &work).unwrap();
        std::fs::remove_dir_all(&gone).unwrap();
        stage_links(&now, &work).unwrap();
        assert!(work.join("instructions/new.yaml").is_file());
        assert!(std::fs::symlink_metadata(work.join("blueprints-x")).is_err());
    }

    #[test]
    fn shared_definitions_merge_in_either_order_and_standalone() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        for family in [
            "instructions",
            "instructions-x",
            "blueprints/market",
            "blueprints-x/market",
        ] {
            write_yaml(&a, family, "shared", "id: shared\n");
            write_yaml(&b, family, "shared", "id: shared\n");
        }
        write_yaml(&a, "blueprints/market", "only-a", "id: a\n");
        write_yaml(&b, "blueprints/market", "only-b", "id: b\n");
        for (index, sources) in [
            vec![(a.clone(), "yield".into()), (b.clone(), "borrow".into())],
            vec![(b.clone(), "borrow".into()), (a.clone(), "yield".into())],
            vec![(a.clone(), "yield".into())],
            vec![(b.clone(), "borrow".into())],
        ]
        .into_iter()
        .enumerate()
        {
            let dest = tmp.path().join(format!("union-{index}"));
            merge_instruction_union(&dest, &sources).unwrap();
            for family in [
                "instructions",
                "instructions-x",
                "blueprints/market",
                "blueprints-x/market",
            ] {
                assert_eq!(
                    std::fs::read_to_string(dest.join(family).join("shared.yaml")).unwrap(),
                    "id: shared\n"
                );
            }
            assert_eq!(
                dest.join("blueprints/market/only-a.yaml").exists(),
                index != 3
            );
            assert_eq!(
                dest.join("blueprints/market/only-b.yaml").exists(),
                index != 2
            );
        }
    }

    #[test]
    fn identical_instruction_cannot_hide_a_conflicting_blueprint() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        for dir in [&a, &b] {
            write_yaml(
                dir,
                "instructions",
                "shared",
                "path: ../../../blueprints/market/shared.yaml\n",
            );
        }
        write_yaml(&a, "blueprints/market", "shared", "recipient: safe\n");
        write_yaml(&b, "blueprints/market", "shared", "recipient: other\n");
        for (index, sources) in [
            vec![(a.clone(), "yield".into()), (b.clone(), "borrow".into())],
            vec![(b, "borrow".into()), (a, "yield".into())],
        ]
        .into_iter()
        .enumerate()
        {
            let err = merge_instruction_union(&tmp.path().join(index.to_string()), &sources)
                .unwrap_err()
                .to_string();
            assert!(err.contains("blueprints/market/shared.yaml"), "{err}");
            assert!(err.contains("yield") && err.contains("borrow"), "{err}");
            assert!(err.contains("different definitions"), "{err}");
        }
    }

    #[test]
    fn reviewed_production_and_test_debt_definitions_remain_incompatible() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        write_yaml(
            &a,
            "instructions",
            "morpho-market-debt",
            include_str!("../../tests/fixtures/integration-union/production-debt.yaml"),
        );
        write_yaml(
            &b,
            "instructions",
            "morpho-market-debt",
            include_str!("../../tests/fixtures/integration-union/test-debt.yaml"),
        );
        for (index, sources) in [
            vec![
                (a.clone(), "production@ff451e8".into()),
                (b.clone(), "test@b943c5f".into()),
            ],
            vec![(b, "test@b943c5f".into()), (a, "production@ff451e8".into())],
        ]
        .into_iter()
        .enumerate()
        {
            let err = merge_instruction_union(&tmp.path().join(index.to_string()), &sources)
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("instructions/morpho-market-debt.yaml"),
                "{err}"
            );
            assert!(
                err.contains("production@ff451e8") && err.contains("test@b943c5f"),
                "{err}"
            );
        }
    }

    #[test]
    fn union_merges_distinct_keys_and_refuses_a_collision() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        write_yaml(&a, "instructions-x", "basic-ops-transfer", "id: transfer\n");
        write_yaml(&b, "instructions", "morpho-vault-v2", "id: morpho\n");
        let dest = tmp.path().join("union");
        merge_instruction_union(
            &dest,
            &[
                (b.clone(), "MakinaHQ/makina-integrations".into()),
                (a.clone(), "MakinaHQ/makina-test-integrations".into()),
            ],
        )
        .expect("distinct keys merge");
        assert!(dest.join("instructions-x/basic-ops-transfer.yaml").exists());
        assert!(dest.join("instructions/morpho-vault-v2.yaml").exists());

        write_yaml(&a, "instructions", "morpho-vault-v2", "id: other\n");
        let dest2 = tmp.path().join("union2");
        let err = merge_instruction_union(
            &dest2,
            &[
                (b, "MakinaHQ/makina-integrations".into()),
                (a, "MakinaHQ/makina-test-integrations".into()),
            ],
        )
        .expect_err("same key from two sources refuses");
        // Typed, so the page is told by code, not by these words.
        assert!(
            matches!(&err, crate::Error::InstructionKeyCollision { file, first, second }
                if file == "instructions/morpho-vault-v2.yaml"
                    && first == "MakinaHQ/makina-integrations"
                    && second == "MakinaHQ/makina-test-integrations"),
            "{err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("collision"), "{msg}");
        assert!(msg.contains("morpho-vault-v2"), "{msg}");
        assert!(msg.contains("makina-integrations"), "{msg}");
        assert!(msg.contains("makina-test-integrations"), "{msg}");
    }
}
