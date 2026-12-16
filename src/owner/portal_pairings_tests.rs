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
