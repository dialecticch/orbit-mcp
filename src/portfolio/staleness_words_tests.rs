//! The owner reads plain words about old balances; the agent keeps its text as
//! a technical note.

use super::*;

#[test]
fn old_balances_read_plainly_for_the_owner_and_keep_the_agents_note() {
    let [owner, agent] = stale_snapshot_warnings(240_839, 60);
    assert_eq!(owner, "Your balances were last updated 2 days ago.");
    assert!(agent.starts_with(TECHNICAL_NOTE), "{agent}");
    assert!(
        agent.contains("240839s old (poll interval 60s); pass fresh=true"),
        "{agent}"
    );
    assert_eq!(age_words(1), "1 second");
    assert_eq!(age_words(300), "5 minutes");
    assert_eq!(age_words(3 * 3600), "3 hours");

    // A connection that can't read past activity: owner words, and the
    // agent's step behind the technical prefix.
    let sync = crate::Error::Rpc(format!(
        "{}: get_logs [1, 2] after 5 retries: HTTP 429",
        super::super::INVENTORY_SYNC_FAILED
    ));
    let super::super::FreshReadFailure::Warn(owner, Some(note)) =
        super::super::fresh_read_failure("base-safe", &sync, None, Some(1_791_296_700))
    else {
        panic!("saved balances with a note for the agent");
    };
    for text in [&owner, &owner.to_lowercase()] {
        assert!(!text.contains("health_check"), "{text}");
        assert!(!text.contains("fresh=true"), "{text}");
    }
    assert!(owner.contains("past activity"), "{owner}");
    assert_eq!(note, PAST_ACTIVITY_AGENT_NOTE);
    assert!(note.starts_with(TECHNICAL_NOTE));
}
