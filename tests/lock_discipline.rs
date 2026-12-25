//! Lock discipline: a `std::sync::Mutex` guard created in the scrutinee of `if let` / `match` /
//! `while let` is still alive inside the body. If the body locks the same mutex again, directly or
//! through a helper, the thread parks forever with no error or timeout.
//!
//! ```ignore
//! if let Ok(Some(row)) = ctx.indexer.lock().unwrap().latest_snapshot(safe) {
//!     docs.push(doc_from_snapshot(&row, …, &ctx.indexer));  // ← same mutex
//! }
//! ```
//!
//! Clippy cannot see this: `await_holding_lock` is about guards alive across a suspension point,
//! and there is no `.await` here.
//!
//! ## The rule
//!
//! Locking in a scrutinee is allowed unless the body can lock the same mutex again. Bind the read
//! in its own block first; the braces end the guard's life before the body runs.

use std::path::{Path, PathBuf};

// Locates the pinned makinax sources (a git dependency) for the repo-wide walk.
#[path = "support/dep_sources.rs"]
mod dep_sources;

/// Helpers known to lock the store internally. A call to one of these inside a scrutinee-lock body
/// is the same hazard as a literal second `.lock()`.
const RELOCKING_HELPERS: &[&str] = &[
    "doc_from_snapshot",
    "in_flight_entries",
    "parsed_pending_bridges",
    "in_flight_credit",
    "persist_bridge_resolution",
];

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

/// The receiver a `.lock()` is called on, e.g. `ctx.indexer` from `ctx.indexer.lock().unwrap()`.
/// Crude on purpose: a false positive is cheaper than a false negative.
fn lock_receiver(line: &str) -> Option<String> {
    let at = line.find(".lock()")?;
    let head = &line[..at];
    let start = head
        .rfind(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .map(|i| i + 1)
        .unwrap_or(0);
    let recv = head[start..].trim();
    (!recv.is_empty()).then(|| recv.to_string())
}

#[test]
fn no_scrutinee_lock_whose_body_can_lock_the_same_mutex() {
    let mut files = Vec::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    rust_files(&root.join("src"), &mut files);
    // The property is repo-wide: chain code that moved into makinax is read from cargo's checkout of
    // the pinned git dependency.
    rust_files(&dep_sources::makinax_src(), &mut files);
    rust_files(&dep_sources::server_src(), &mut files);

    let mut findings: Vec<String> = Vec::new();

    for file in &files {
        let body = std::fs::read_to_string(file).expect("readable source");
        let lines: Vec<&str> = body.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") || t.starts_with("///") {
                continue;
            }
            let is_scrutinee = (t.starts_with("if let ")
                || t.starts_with("match ")
                || t.starts_with("while let ")
                || t.starts_with("let ") && t.contains(" = match "))
                && t.contains(".lock()");
            if !is_scrutinee {
                continue;
            }
            let Some(recv) = lock_receiver(line) else {
                continue;
            };
            // The body: from here to the first line that closes back to this
            // line's indentation. Crude but sufficient — the hazard is always
            // within a few lines of the lock.
            let indent = line.len() - line.trim_start().len();
            let mut block = String::new();
            for l in lines.iter().skip(i + 1).take(40) {
                let li = l.len() - l.trim_start().len();
                if !l.trim().is_empty() && li <= indent && l.trim_start().starts_with('}') {
                    break;
                }
                block.push_str(l);
                block.push('\n');
            }

            // A second lock on the SAME receiver, or a call to a helper that
            // locks the store internally.
            let relocks_directly = block.contains(&format!("{recv}.lock()"));
            let relocks_via_helper = RELOCKING_HELPERS.iter().any(|h| block.contains(h));
            if relocks_directly || relocks_via_helper {
                let how = if relocks_directly {
                    format!("`{recv}.lock()` again")
                } else {
                    let h = RELOCKING_HELPERS
                        .iter()
                        .find(|h| block.contains(**h))
                        .expect("checked above");
                    format!("`{h}`, which locks the store internally")
                };
                findings.push(format!(
                    "{}:{}\n      scrutinee locks `{recv}`, and the body calls {how}",
                    file.strip_prefix(root).unwrap_or(file).display(),
                    i + 1,
                ));
            }
        }
    }

    assert!(
        findings.is_empty(),
        "lock guard held across a body that re-locks the same mutex — this DEADLOCKS on \
         std::sync::Mutex, silently and forever:\n\n  {}\n\nFix: bind the read in its \
         own block first, so the guard's life ends before the body runs:\n\n  \
         let row = {{ store.lock().unwrap().read_something() }};\n  if let Ok(Some(row)) = row \
         {{ … }}\n",
        findings.join("\n  ")
    );
}

/// The guard above must detect the shape it is about: fed the exact hazardous line, its analysis
/// must fire.
#[test]
fn the_guard_detects_the_shape_that_shipped() {
    let shipped =
        "        if let Ok(Some(row)) = ctx.indexer.lock().unwrap().latest_snapshot(safe) {";
    assert_eq!(
        lock_receiver(shipped).as_deref(),
        Some("ctx.indexer"),
        "the receiver must be recovered from the shipped line"
    );
    // …and the body's hazard is recognised by name, one call away from the lock.
    let body = "            docs.push(crate::portfolio::doc_from_snapshot(&row, &chain, now, p, &[], &ctx.indexer));";
    assert!(
        RELOCKING_HELPERS.iter().any(|h| body.contains(h)),
        "`doc_from_snapshot` must be known to lock the store — that indirection is how the deadlock hid"
    );
}

/// The hooked send on the only module-signing path (`writes::execute::execute`).
///
/// The send runs in a spawned task that owns both guards (this process's `send_lock` and the
/// cross-process `SendGate`), so a caller's cancellation cannot release either while a transaction
/// may still be going out. Inside that task the send is `executor.send_prepared` (makinax's
/// Executor, whose pre-send hook runs before anything is signed), never a raw `send_transaction` on
/// a wallet provider. The order around it is fixed: receipt consumed, hook approval, both locks,
/// then the in-flight re-check and the `pending` nonce read under them.
#[test]
fn the_module_send_is_the_hooked_executor_inside_the_guard_owning_task() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let src = std::fs::read_to_string(root.join("src/writes/execute.rs")).expect("execute.rs");
    let prod = src.split("\n#[cfg(test)]").next().expect("prod prefix");
    let at = |needle: &str| -> usize {
        prod.find(needle)
            .unwrap_or_else(|| panic!("execute.rs no longer contains `{needle}`"))
    };

    // Both guards are built into one value and handed to the spawner.
    let guards = at("let send_guards = (send_guard, send_gate_guard, fork_turn);");
    let spawn = at("spawn_guarded_send(send_guards, async move {");
    assert!(
        guards < spawn,
        "the guards must be bundled before the spawn"
    );
    assert_eq!(
        prod.matches("spawn_guarded_send(").count(),
        1,
        "exactly one guarded send in execute.rs"
    );

    // The spawned future's body: from the spawn to the end of the task block
    // (`let (send_result, _send_guards) = match send_task.await`).
    let end = at("let (send_result, _send_guards) = match send_task.await");
    assert!(spawn < end);
    let body = &prod[spawn..end];
    let code: String = body
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        code.contains("executor.send_prepared(prepared)"),
        "the send inside spawn_guarded_send must be `executor.send_prepared`"
    );
    assert!(
        code.contains("call_key: Some(call_key)"),
        "the prepared send must carry the call key the hook approved"
    );
    assert!(
        code.contains("approval.presented()")
            && code.find("approval.presented()") < code.find("executor.send_prepared("),
        "the approval is presented inside the guarded task, before the send"
    );
    for raw in ["send_transaction(", ".wallet(", "send_raw_transaction("] {
        assert!(
            !code.contains(raw),
            "no raw `{raw}` inside the guarded send: every module send goes through the hook"
        );
    }
    // Nowhere else in the production half either.
    let prod_code: String = prod
        .lines()
        .map(|l| l.split("//").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    for raw in [".send_transaction(", ".wallet(", "send_raw_transaction("] {
        assert!(
            !prod_code.contains(raw),
            "execute.rs must not sign outside the Executor: `{raw}`"
        );
    }
    assert_eq!(
        prod_code.matches("executor.send_prepared(").count(),
        1,
        "exactly one send in execute.rs"
    );

    // The order around the send.
    let consumed = at(".verify_and_consume(&core.sim_receipt, key, current_block)");
    let approved = at("let approval = orbit_hook.approve(key);");
    // Both locks (and, for a dev target, the fork turn after them) are taken by one ordered helper:
    // its call site is where they are held from, and inside it the order is send_lock < SendGate <
    // fork turn.
    let local = at("acquire_send_locks(send_lock, send_gate, forks, &cfg.chain, core.target)");
    let cross = local;
    let helper = at("pub(crate) async fn acquire_send_locks(");
    let h_local = helper
        + prod[helper..]
            .find("send_lock.clone().lock_owned().await")
            .expect("send_lock in helper");
    let h_cross = helper
        + prod[helper..]
            .find("send_gate.lock().await?")
            .expect("SendGate in helper");
    let h_turn = helper
        + prod[helper..]
            .find("forks.exclusive(chain).await")
            .expect("fork turn in helper");
    assert!(
        h_local < h_cross && h_cross < h_turn,
        "the helper takes send_lock, then SendGate, then the fork turn"
    );
    let recheck = prod[cross..]
        .find("already_broadcast(store, &core.idempotency_key)")
        .map(|i| i + cross)
        .expect("the authoritative in-flight re-check under the locks");
    let nonce = at(".get_transaction_count(operator)\n        .pending()");
    let presend = at("match write_presend_row(store, &presend_row)");
    assert!(
        consumed < approved
            && approved < local
            && local <= cross
            && cross < recheck
            && recheck < nonce
            && nonce < presend
            && presend < spawn,
        "order must be: receipt consumed < hook approval < send_lock < SendGate < \
         in-flight re-check < pending nonce < pre-send row < guarded send"
    );

    // And the spawner really moves the guards into the spawned task, so they
    // live exactly as long as the send, whatever happens to the caller.
    let gate = std::fs::read_to_string(root.join("src/writes/send_gate.rs")).expect("send_gate.rs");
    assert!(
        gate.contains("tokio::spawn(async move { (work.await, guards) })"),
        "spawn_guarded_send must own the guards inside the spawned task (F09)"
    );
}
