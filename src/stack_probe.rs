//! Test builds only: how deep a watched thread's stack goes at a marked
//! point.
//!
//! A thread is watched from where [`watch_this_thread`] is called (a
//! runtime's `on_thread_start`, near the top of the worker's stack);
//! [`mark`] notes the stack pointer each time a watched thread passes it.
//! Unwatched threads (every other test running in parallel) are ignored.

use std::collections::HashMap;
use std::sync::Mutex;
use std::thread::ThreadId;

#[derive(Clone, Copy, Debug)]
struct Watch {
    top: usize,
    deepest: usize,
    marks: usize,
}

static WATCHED: Mutex<Option<HashMap<ThreadId, Watch>>> = Mutex::new(None);

#[inline(never)]
fn here() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

/// Measure this thread from here down.
pub fn watch_this_thread() {
    let top = here();
    WATCHED
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(
            std::thread::current().id(),
            Watch {
                top,
                deepest: top,
                marks: 0,
            },
        );
}

/// Note how deep this thread is right now, when it is watched.
#[inline(never)]
pub fn mark() {
    let sp = here();
    let mut guard = WATCHED.lock().unwrap();
    if let Some(w) = guard
        .as_mut()
        .and_then(|m| m.get_mut(&std::thread::current().id()))
    {
        w.deepest = w.deepest.min(sp);
        w.marks += 1;
    }
}

/// The deepest any watched thread reached at a mark, in bytes below where it
/// started being watched, and how many marks were passed in all. `None`
/// until a watched thread passes a mark.
pub fn deepest_mark() -> Option<(usize, usize)> {
    let guard = WATCHED.lock().unwrap();
    let watched = guard.as_ref()?;
    let marks: usize = watched.values().map(|w| w.marks).sum();
    let depth = watched
        .values()
        .filter(|w| w.marks > 0)
        .map(|w| w.top - w.deepest)
        .max()?;
    Some((depth, marks))
}
