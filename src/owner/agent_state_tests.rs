//! The agent state the owner page reads, and Pause.

use super::*;

fn store() -> std::sync::Mutex<IndexerStore> {
    std::sync::Mutex::new(IndexerStore::open(std::path::Path::new(":memory:")).unwrap())
}

#[test]
fn an_unset_flag_follows_the_config_default() {
    let s = store();
    assert_eq!(read_state(&s, false), AgentState::Running);
    assert_eq!(read_state(&s, true), AgentState::Paused);
}

#[test]
fn pause_and_resume_round_trip_and_outrank_the_config() {
    let s = store();
    set_paused(&s, true).unwrap();
    assert_eq!(read_state(&s, false), AgentState::Paused);
    set_paused(&s, false).unwrap();
    assert_eq!(read_state(&s, true), AgentState::Running);
}

#[test]
fn the_owner_pause_is_the_same_flag_the_agent_tool_sets() {
    let s = store();
    set_paused(&s, true).unwrap();
    let flag = s.lock().unwrap().get_flag("execution_paused").unwrap();
    assert_eq!(flag.as_deref(), Some("true"));
    assert!(s.lock().unwrap().execution_paused(false).unwrap());
}

#[test]
fn a_store_that_cannot_be_read_is_unknown_never_running() {
    let s = store();
    // Poison the lock: the read path must not guess.
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = s.lock().unwrap();
        panic!("poison the store lock");
    }));
    assert!(s.is_poisoned());
    assert_eq!(read_state(&s, false), AgentState::Unknown);
    assert!(set_paused(&s, true).is_err());
}

#[test]
fn the_body_is_exactly_one_yes_or_no() {
    assert!(
        serde_json::from_str::<PauseBody>(r#"{"paused":true}"#)
            .unwrap()
            .paused
    );
    assert!(
        !serde_json::from_str::<PauseBody>(r#"{"paused":false}"#)
            .unwrap()
            .paused
    );
    for bad in [
        r#"{}"#,
        r#"{"paused":"yes"}"#,
        r#"{"paused":true,"safe":"base-safe"}"#,
    ] {
        assert!(serde_json::from_str::<PauseBody>(bad).is_err(), "{bad}");
    }
}

#[test]
fn the_wire_words_are_the_three_states() {
    for (state, word) in [
        (AgentState::Running, "running"),
        (AgentState::Paused, "paused"),
        (AgentState::Unknown, "unknown"),
    ] {
        assert_eq!(serde_json::to_value(state).unwrap(), word);
    }
}
