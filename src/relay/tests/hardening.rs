//! Client hardening from the 15 Dec full review (R1, R2, R3, R5, R7), against
//! a transport that returns one canned answer.

use crate::relay::{
    Client, Error, HttpRequest, HttpResponse, PassGrant, PendingReturn, Receipt, Transport,
};

const START: u64 = 1_800_000_000;
const REQ: &str =
    "#v=1&kind=message&text=VGhpcyBpcyBhIHRlc3QgbWVzc2FnZSwgbG9uZ2VyIHRoYW4gMzIgYnl0ZXM";

struct Canned(HttpResponse);

impl Transport for Canned {
    async fn send(&self, _req: HttpRequest) -> Result<HttpResponse, String> {
        Ok(self.0.clone())
    }
}

fn answer(status: u16, body: &str) -> Client<Canned> {
    let r = HttpResponse {
        status,
        headers: vec![],
        body: body.as_bytes().to_vec(),
    };
    Client::new(Canned(r), "https://relay.test", "https://curator.test").unwrap()
}

fn pending() -> PendingReturn {
    PendingReturn::new(REQ, START + 3600, START).unwrap().0
}

#[tokio::test]
async fn r1_odd_error_codes_become_unknown() {
    for body in [
        r#"{"error":"Has Space<script>"}"#,
        r#"{"error":""}"#,
        &format!(r#"{{"error":"{}"}}"#, "a".repeat(65)),
    ] {
        let err = answer(400, body)
            .close(&pending(), START)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            Error::Refused {
                status: 400,
                code: "unknown".into()
            },
            "{body}"
        );
    }
    let err = answer(403, r#"{"error":"bad_token"}"#)
        .close(&pending(), START)
        .await
        .unwrap_err();
    assert_eq!(
        err,
        Error::Refused {
            status: 403,
            code: "bad_token".into()
        }
    );
}

#[test]
fn r2_debug_shows_no_secrets() {
    let p = pending();
    let json = serde_json::to_value(&p).unwrap();
    let dbg = format!("{p:?}");
    for f in ["k", "t_o"] {
        let secret = json[f].as_str().unwrap();
        assert!(!dbg.contains(secret), "PendingReturn Debug shows {f}");
    }
    let keys = p.keys();
    let dbg = format!("{keys:?}");
    for secret in [
        hex::encode(keys.m),
        hex::encode(keys.k_p2o),
        hex::encode(keys.k_o2p),
        hex::encode(keys.w),
        hex::encode(keys.rd),
    ] {
        assert!(!dbg.contains(&secret), "LinkKeys Debug shows a key");
    }
    assert!(!dbg.contains(&format!("{:?}", keys.k_p2o)));
    let g = PassGrant {
        pass: "pass_secret_value".into(),
        exp: START,
    };
    assert!(!format!("{g:?}").contains("pass_secret_value"));
}

#[tokio::test]
async fn r3_redirects_are_refused() {
    for status in [301, 302, 307, 308] {
        let err = answer(status, "")
            .close(&pending(), START)
            .await
            .unwrap_err();
        assert!(
            matches!(err, Error::Refused { status: s, .. } if s == status),
            "{status}: {err:?}"
        );
    }
}

#[test]
fn r5_only_https_or_local_http() {
    let c =
        |u: &str| Client::new(Canned(HttpResponse::default()), u, "https://curator.test").is_ok();
    assert!(c("https://relay.test"));
    assert!(c("http://127.0.0.1:8080"));
    assert!(c("http://localhost:8080/"));
    assert!(!c("http://relay.test"));
    assert!(!c("http://localhost.evil.test"));
    assert!(!c("http://127.0.0.1.evil.test"));
    assert!(!c("ftp://relay.test"));
    assert!(!c("relay.test"));
    assert!(c("http://[::1]:8080"));
    // Review H1: user info hides the real host.
    assert!(!c("http://127.0.0.1:80@relay.example"));
    assert!(!c("http://localhost:x@relay.example"));
    assert!(!c("http://localhost@relay.example"));
    assert!(!c("https://user:pw@relay.test"));
    assert!(!c("https://relay.test?x=1"));
    let curator = Client::new(
        Canned(HttpResponse::default()),
        "https://relay.test",
        "http://curator.test",
    );
    assert!(curator.is_err());
}

#[tokio::test]
async fn r7_receipt_already_written_counts_as_written() {
    let mut p = pending();
    answer(409, r#"{"error":"slot_taken"}"#)
        .write_receipt(&mut p, &Receipt::Received, START)
        .await
        .unwrap();
    assert_eq!(p.receipt_at, Some(START));

    let mut p = pending();
    let err = answer(409, r#"{"error":"exists"}"#)
        .write_receipt(&mut p, &Receipt::Received, START)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Refused { status: 409, .. }));
    assert_eq!(p.receipt_at, None);
}
