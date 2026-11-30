//! An empty state folder is said plainly (naming it and ORBIT_STATE_DIR),
//! never read silently as "nothing set up".
use crate::settings::{SETUP_MARKERS, STATE_DIR_ENV, no_setup_found};

#[test]
fn an_empty_or_missing_folder_is_named_with_the_way_to_point_elsewhere() {
    let dir = tempfile::tempdir().unwrap();
    let words = no_setup_found(dir.path()).unwrap();
    assert!(words.contains(&dir.path().display().to_string()), "{words}");
    assert!(words.contains(STATE_DIR_ENV), "{words}");
    assert!(no_setup_found(&dir.path().join("nowhere")).is_some());
    for marker in SETUP_MARKERS {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join(marker)).unwrap();
        assert_eq!(no_setup_found(d.path()), None, "{marker}");
    }
}

#[test]
fn health_check_reports_it_as_blocking() {
    const SRC: &str = include_str!("tools/setup_tools.rs");
    assert!(SRC.contains("crate::settings::no_setup_found(&settings.state_dir())"));
    assert!(SRC.contains("\"status\": \"no_setup_found\""));
}
