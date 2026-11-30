//! Every module send in the product goes through `makinax::ext::Executor`
//! with the product's `OrbitHook`, and nothing in the product uses the
//! allow-everything hook.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("readable dir") {
        let p = entry.expect("dir entry").path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

/// Every code occurrence of `needle` in the product's `src/` (comments
/// stripped per line, string literals that open on the needle skipped),
/// reported as `file:line: <the statement>`, where the
/// statement runs from the match to the next `;` so a call rustfmt wrapped
/// over several lines is reported whole.
fn grep_src(needle: &str) -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    let mut hits = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).expect("readable source");
        let code: Vec<&str> = text
            .lines()
            .map(|l| l.split("//").next().unwrap_or(""))
            .collect();
        for (i, line) in code.iter().enumerate() {
            let Some(col) = line.find(needle) else {
                continue;
            };
            // A string literal naming the call (a guard's predicate, like
            // `signing_inventory`'s) is not a call.
            if line[..col].ends_with('"') {
                continue;
            }
            let mut stmt = line[col..].to_string();
            for next in code.iter().skip(i + 1) {
                if stmt.contains(';') {
                    break;
                }
                stmt.push(' ');
                stmt.push_str(next.trim());
            }
            let stmt = stmt.split(';').next().unwrap_or("").to_string();
            hits.push(format!(
                "{}:{}: {stmt}",
                file.strip_prefix(root).unwrap_or(&file).display(),
                i + 1
            ));
        }
    }
    hits
}

#[test]
fn only_execute_rs_constructs_an_executor_and_only_with_orbit_hook() {
    let hits = grep_src("Executor::new(");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(hits[0].starts_with("src/writes/execute.rs:"), "{hits:?}");
    assert!(hits[0].contains("orbit_hook"), "{hits:?}");
    assert!(
        grep_src("AllowAll").is_empty(),
        "product code must never use AllowAll"
    );
}

/// The walk must actually see the file it is about, or the test above passes
/// on an empty tree.
#[test]
fn the_walk_sees_execute_rs() {
    assert!(
        grep_src("pub async fn execute(")
            .iter()
            .any(|h| h.starts_with("src/writes/execute.rs:")),
        "grep_src walked nothing useful"
    );
}

#[cfg(feature = "write")]
mod hook {
    use makinax::ext::{HookVerdict, PreSendHook, PreparedTx};
    use orbit_mcp::orbit_hook::OrbitHook;

    #[tokio::test]
    async fn a_send_that_skipped_the_pipeline_is_refused() {
        let hook = OrbitHook::default();
        let v = hook
            .before_send(&PreparedTx {
                chain: "base".into(),
                request: Default::default(),
                call_key: None,
            })
            .await;
        assert!(matches!(v, HookVerdict::Refuse(_)));
    }

    #[tokio::test]
    async fn an_approved_call_is_admitted_once() {
        let hook = OrbitHook::default();
        let key = alloy::primitives::B256::repeat_byte(9);
        let tx = PreparedTx {
            chain: "base".into(),
            request: Default::default(),
            call_key: Some(key),
        };
        hook.approve(key).presented();
        assert_eq!(hook.before_send(&tx).await, HookVerdict::Allow);
        assert!(matches!(
            hook.before_send(&tx).await,
            HookVerdict::Refuse(_)
        ));
    }
}
