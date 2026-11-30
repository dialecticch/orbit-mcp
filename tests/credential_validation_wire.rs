//! What `register-api-key` puts on the wire, read off a socket.
//!
//! Binds a real listener, points a [`ValidationTarget`] at it, runs the
//! validation and asserts on the bytes that arrive. Validation is a request to a
//! credential-only endpoint, independent of any content package: a 404 for a
//! missing package must not read as an invalid credential.

use orbit_mcp::credentials::{Validation, ValidationTarget, validate};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;

/// Serve exactly one request, answer with `status`, and return its request line.
fn serve_once(status: u16, body: &'static str) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if let Ok((mut sock, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let n = sock.read(&mut buf).unwrap_or(0);
            let text = String::from_utf8_lossy(&buf[..n]).to_string();
            let first = text.lines().next().unwrap_or_default().to_string();
            let auth = text
                .lines()
                .any(|l| l.to_ascii_lowercase().starts_with("authorization:"));
            let reason = if status == 200 { "OK" } else { "NO" };
            let _ = sock.write_all(
                format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            );
            let _ = tx.send(format!("{first}|auth={auth}"));
        }
    });
    (endpoint, rx)
}

fn target(endpoint: &str) -> ValidationTarget {
    ValidationTarget {
        // A package id that would be visible if it leaked into the URL.
        package_id: "dialectic/starter-kit".into(),
        endpoint: endpoint.to_string(),
    }
}

#[tokio::test]
async fn the_validation_probe_asks_billing_status_with_no_package_on_the_wire() {
    let (endpoint, rx) = serve_once(200, r#"{"ok":true}"#);
    let verdict = validate(&target(&endpoint), "dlk_test_key_abcd").await;
    let seen = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the probe must actually send a request");

    let (line, auth) = seen.split_once('|').unwrap();

    // The request path is the credential endpoint.
    assert!(
        line.starts_with("GET /v1/billing_status "),
        "the probe must ask /v1/billing_status; wire said: {line}"
    );
    // No query string at all: the request carries nothing but the credential.
    assert!(
        !line.contains('?'),
        "the credential check must carry no query parameters; wire said: {line}"
    );
    // And not the package id.
    assert!(
        !line.contains("starter-kit") && !line.contains("package"),
        "a package identifier reached the wire, so validity depends on that \
         package being served again: {line}"
    );
    // The credential is sent; otherwise a probe with no auth would always 401.
    assert_eq!(auth, "auth=true", "the probe sent no Authorization header");
    assert_eq!(verdict, Validation::Accepted);
}

/// The three outcomes are three different sentences, over a real socket. A 402
/// means the key authenticated but the subscription did not entitle it.
#[tokio::test]
async fn an_unentitled_key_is_not_reported_as_a_bad_one() {
    let (endpoint, _rx) = serve_once(402, r#"{"error":"subscription lapsed"}"#);
    assert_eq!(
        validate(&target(&endpoint), "dlk_good_key").await,
        Validation::NotEntitled {
            http: 402,
            detail: "subscription lapsed".into()
        }
    );

    let (endpoint, _rx) = serve_once(401, r#"{"error":"unknown_key"}"#);
    assert_eq!(
        validate(&target(&endpoint), "dlk_bad_key").await,
        Validation::Rejected {
            http: 401,
            detail: "unknown_key".into()
        }
    );

    // A 404 says nothing about a credential.
    let (endpoint, _rx) = serve_once(404, r#"{"error":"unknown_package"}"#);
    assert!(matches!(
        validate(&target(&endpoint), "dlk_good_key").await,
        Validation::Unreachable(_)
    ));
}

#[test]
fn fresh_registration_has_a_builtin_origin_but_custom_pins_do_not_inherit_it() {
    use orbit_mcp::credentials::builtin_validation_target;
    let mut trusted = std::collections::BTreeMap::new();
    let target =
        builtin_validation_target("dialectic", &trusted).expect("fresh install registration");
    assert_eq!(target.endpoint, "https://feed.dialectic.com");
    assert!(target.package_id.is_empty());
    assert!(builtin_validation_target("other-curator", &trusted).is_none());
    trusted.insert(
        "dialectic".into(),
        alloy::primitives::Address::repeat_byte(7),
    );
    assert!(builtin_validation_target("dialectic", &trusted).is_none());
}
