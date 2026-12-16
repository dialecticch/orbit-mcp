use serde_json::json;

use super::*;

fn put(dir: &Path, v: serde_json::Value) {
    std::fs::write(dir.join(FILE), serde_json::to_vec(&v).unwrap()).unwrap();
}

#[test]
fn a_missing_file_is_no_pairings() {
    let dir = tempfile::tempdir().unwrap();
    assert!(list(dir.path()).unwrap().is_empty());
    assert!(!end(dir.path(), "p1").unwrap());
    assert!(
        !dir.path().join(FILE).exists(),
        "ending nothing writes nothing"
    );
}

#[test]
fn lists_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        json!({"pairings":[
            {"id":"old","owner":"0x00000000000000000000000000000000000000A1","created_unix":10,"expires_unix":99,"last_used_unix":null},
            {"id":"new","owner":"0x00000000000000000000000000000000000000A1","created_unix":20,"expires_unix":99,"last_used_unix":25}
        ]}),
    );
    let got = list(dir.path()).unwrap();
    assert_eq!(
        got.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        ["new", "old"]
    );
    assert_eq!(got[0].last_used_unix, Some(25));
    assert_eq!(got[1].last_used_unix, None);
}

#[test]
fn a_damaged_file_is_an_error_and_is_never_rewritten() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), b"{not json").unwrap();
    assert!(list(dir.path()).is_err());
    assert!(end(dir.path(), "p1").is_err());
    assert_eq!(std::fs::read(dir.path().join(FILE)).unwrap(), b"{not json");
}

#[test]
fn a_row_that_does_not_parse_fails_the_list() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), json!({"pairings":[{"id":"p1"}]}));
    assert!(list(dir.path()).is_err());
}

#[test]
fn ending_removes_only_that_row_and_keeps_unknown_fields() {
    let dir = tempfile::tempdir().unwrap();
    put(
        dir.path(),
        json!({"v":1,"pairings":[
            {"id":"a","owner":"0x00000000000000000000000000000000000000A1","created_unix":1,"expires_unix":9,"last_used_unix":null,"inbox":"x"},
            {"id":"b","owner":"0x00000000000000000000000000000000000000A1","created_unix":2,"expires_unix":9,"last_used_unix":null,"inbox":"y"}
        ]}),
    );
    assert!(end(dir.path(), "a").unwrap());
    assert!(!end(dir.path(), "a").unwrap(), "a second end finds nothing");
    let raw: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.path().join(FILE)).unwrap()).unwrap();
    assert_eq!(raw["v"], 1);
    assert_eq!(raw["pairings"].as_array().unwrap().len(), 1);
    assert_eq!(raw["pairings"][0]["id"], "b");
    assert_eq!(raw["pairings"][0]["inbox"], "y");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}

fn row(id: &str, expires: i64) -> serde_json::Value {
    json!({"id":id,"owner":"0x00000000000000000000000000000000000000A1","created_unix":1,
           "expires_unix":expires,"last_used_unix":null,"secret":"s"})
}

#[test]
fn create_adds_a_row_once_and_keeps_its_own_fields() {
    let dir = tempfile::tempdir().unwrap();
    create(dir.path(), row("a", 100)).unwrap();
    let again = create(dir.path(), row("a", 100)).unwrap_err();
    assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
    assert!(
        create(dir.path(), json!({"id":"b"})).is_err(),
        "a row must parse"
    );
    assert_eq!(live(dir.path(), "a", 50).unwrap().unwrap()["secret"], "s");
    assert_eq!(list(dir.path()).unwrap().len(), 1);
}

#[test]
fn an_expired_or_ended_pairing_is_not_live_and_is_never_touched() {
    let dir = tempfile::tempdir().unwrap();
    create(dir.path(), row("a", 100)).unwrap();
    create(dir.path(), row("b", 100)).unwrap();
    assert!(touch(dir.path(), "a", 50).unwrap());
    assert_eq!(
        list(dir.path())
            .unwrap()
            .iter()
            .find(|p| p.id == "a")
            .unwrap()
            .last_used_unix,
        Some(50)
    );
    assert!(
        live(dir.path(), "a", 100).unwrap().is_none(),
        "expired at expires_unix"
    );
    assert!(!touch(dir.path(), "a", 100).unwrap());
    assert!(end(dir.path(), "b").unwrap());
    assert!(live(dir.path(), "b", 50).unwrap().is_none());
    assert!(
        !touch(dir.path(), "b", 50).unwrap(),
        "touch never re-adds an ended pairing"
    );
    assert!(list(dir.path()).unwrap().iter().all(|p| p.id != "b"));
}

/// Security P1 (PR 166): an end() that lands while a touch is waiting to read must win.
/// The touch cannot read until the end has written, so the ended pairing and its secret
/// never come back.
#[test]
fn an_end_between_a_touch_read_and_write_is_never_undone() {
    let dir = tempfile::tempdir().unwrap();
    create(dir.path(), row("a", 100)).unwrap();
    let path = dir.path().to_path_buf();
    let touched = locked(dir.path(), || {
        let p = path.clone();
        let t = std::thread::spawn(move || touch(&p, "a", 50).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!t.is_finished(), "touch waits for the lock");
        // The end's own read-change-write, done while the touch is waiting.
        let mut store = read(&path)?;
        store.pairings.retain(|v| row_id(v) != Some("a"));
        write(&path, &store)?;
        Ok(t)
    })
    .unwrap()
    .join()
    .unwrap();
    assert!(!touched);
    assert!(live(dir.path(), "a", 50).unwrap().is_none());
    let raw = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    assert!(!raw.contains("\"secret\""), "{raw}");
}

#[test]
fn concurrent_touches_never_bring_back_an_ended_pairing() {
    let dir = tempfile::tempdir().unwrap();
    create(dir.path(), row("a", 100)).unwrap();
    let touches: Vec<_> = (0..8)
        .map(|_| {
            let p = dir.path().to_path_buf();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    touch(&p, "a", 50).unwrap();
                }
            })
        })
        .collect();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(end(dir.path(), "a").unwrap());
    for t in touches {
        t.join().unwrap();
    }
    assert!(list(dir.path()).unwrap().is_empty());
}
