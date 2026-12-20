//! An in-memory relay and curator pass endpoint for tests, with the real
//! relay's rules for the calls Orbit makes (tokens checked by hash, 4 answer
//! slots, 1 receipt, expiry), plus ways to misbehave and to act as the page.
//! `tests/real_relay.rs` runs the same flow against the real relay.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;

use crate::relay::envelope::{Dir, LinkKeys, token_hash};
use crate::relay::link;
use crate::relay::transport::{HttpRequest, HttpResponse, Method, Transport};

/// How the fake relay misbehaves when Orbit reads answers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tamper {
    #[default]
    None,
    /// Flips the last byte of every answer.
    FlipByte,
    /// Serves answer 2 under number 1 and the other way round (3 and 4 too).
    SwapNumbers,
    /// Serves answer 1 again under every later number.
    Repeat,
    /// Serves the highest-numbered answer first.
    Reorder,
    /// Ignores `after` and serves answer 1 every time.
    Rewind,
    /// Serves answers without the `x-relay-seq` header (a proxy that drops it).
    DropSeqHeader,
}

struct Mailbox {
    write: String,
    read: String,
    orbit: String,
    expires_at: u64,
    p2o: BTreeMap<u32, Vec<u8>>,
    o2p: Option<Vec<u8>>,
}

#[derive(Default)]
struct State {
    mailboxes: HashMap<String, Mailbox>,
    pass_uses: HashMap<String, u32>,
    passes_issued: u32,
    requests: Vec<HttpRequest>,
}

/// Cloning shares the same relay.
#[derive(Clone)]
pub struct FakeRelay {
    state: Arc<Mutex<State>>,
    clock: Arc<AtomicU64>,
    pub tamper: Arc<Mutex<Tamper>>,
    off: Arc<std::sync::atomic::AtomicBool>,
    passes_off: Arc<std::sync::atomic::AtomicBool>,
    pass_cap: Arc<AtomicU64>,
}

fn resp(status: u16) -> HttpResponse {
    HttpResponse {
        status,
        ..Default::default()
    }
}

fn error(status: u16, code: &str) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![("content-type".into(), "application/json".into())],
        body: format!(r#"{{"error":"{code}"}}"#).into_bytes(),
    }
}

fn hdr<'a>(req: &'a HttpRequest, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn token_of(req: &HttpRequest) -> Option<[u8; 32]> {
    let t = hdr(req, "authorization")?.strip_prefix("Bearer ")?;
    B64.decode(t).ok()?.try_into().ok()
}

impl FakeRelay {
    pub fn new(start: u64) -> Self {
        Self {
            state: Arc::default(),
            clock: Arc::new(AtomicU64::new(start)),
            tamper: Arc::default(),
            off: Arc::default(),
            passes_off: Arc::default(),
            pass_cap: Arc::new(AtomicU64::new(100)),
        }
    }

    pub fn now(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    pub fn advance(&self, s: u64) {
        self.clock.fetch_add(s, Ordering::SeqCst);
    }

    pub fn set_tamper(&self, t: Tamper) {
        *self.tamper.lock().unwrap() = t;
    }

    /// Relay off: every relay call gets 503 and everything held is dropped.
    pub fn set_off(&self, off: bool) {
        self.off.store(off, Ordering::SeqCst);
        if off {
            self.state.lock().unwrap().mailboxes.clear();
        }
    }

    pub fn set_passes_off(&self, off: bool) {
        self.passes_off.store(off, Ordering::SeqCst);
    }

    pub fn set_pass_cap(&self, cap: u64) {
        self.pass_cap.store(cap, Ordering::SeqCst);
    }

    pub fn mailbox_count(&self) -> usize {
        let now = self.now();
        let mut s = self.state.lock().unwrap();
        s.mailboxes.retain(|_, m| m.expires_at > now);
        s.mailboxes.len()
    }

    pub fn passes_issued(&self) -> u32 {
        self.state.lock().unwrap().passes_issued
    }

    /// Every call Orbit made, for checks on what travels where.
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.state.lock().unwrap().requests.clone()
    }

    fn mailbox_id(link_fragment: &str) -> (String, LinkKeys) {
        let (_, k) = link::split_r(link_fragment).expect("a valid link");
        let keys = LinkKeys::derive(&k);
        (B64.encode(keys.m), keys)
    }

    /// The page: seals `plaintext` as answer `seq` and writes it with `w`.
    /// Returns the HTTP status.
    pub fn page_answer(&self, link_fragment: &str, seq: u32, plaintext: &[u8]) -> u16 {
        let (_, keys) = Self::mailbox_id(link_fragment);
        let sealed = keys.seal(Dir::P2o, seq, plaintext);
        self.page_write_raw(link_fragment, seq, sealed)
    }

    /// The page writing raw bytes (junk) as answer `seq`.
    pub fn page_write_raw(&self, link_fragment: &str, seq: u32, body: Vec<u8>) -> u16 {
        let (m, keys) = Self::mailbox_id(link_fragment);
        let req = HttpRequest {
            method: Method::Put,
            url: "fake://relay/v1/message".into(),
            headers: vec![
                ("x-relay-mailbox", m),
                ("authorization", format!("Bearer {}", B64.encode(keys.w))),
                ("x-relay-dir", "p2o".into()),
                ("x-relay-seq", seq.to_string()),
            ],
            body,
        };
        self.handle(&req).status
    }

    /// The page reading the receipt with `rd`; the decrypted text.
    pub fn page_receipt(&self, link_fragment: &str) -> Option<String> {
        let (m, keys) = Self::mailbox_id(link_fragment);
        let req = HttpRequest {
            method: Method::Get,
            url: "fake://relay/v1/message".into(),
            headers: vec![
                ("x-relay-mailbox", m),
                ("authorization", format!("Bearer {}", B64.encode(keys.rd))),
                ("x-relay-dir", "o2p".into()),
                ("x-relay-after", "0".into()),
            ],
            body: Vec::new(),
        };
        let r = self.handle(&req);
        if r.status != 200 {
            return None;
        }
        String::from_utf8(keys.open(Dir::O2p, 1, &r.body)?).ok()
    }

    fn handle(&self, req: &HttpRequest) -> HttpResponse {
        let path = req.url.split_once("/v1/").map(|(_, p)| p).unwrap_or("");
        if path == "relay-pass" {
            return self.pass(req);
        }
        if self.off.load(Ordering::SeqCst) {
            return error(503, "off");
        }
        let now = self.now();
        let mut s = self.state.lock().unwrap();
        s.mailboxes.retain(|_, m| m.expires_at > now);
        let Some(id) = hdr(req, "x-relay-mailbox").map(str::to_string) else {
            return error(400, "bad_request");
        };
        match (req.method, path) {
            (Method::Post, "mailbox") => {
                let pass = hdr(req, "x-relay-pass").unwrap_or_default().to_string();
                if !pass.starts_with("v1.") {
                    return error(401, "pass_refused");
                }
                let Ok(b) = serde_json::from_slice::<serde_json::Value>(&req.body) else {
                    return error(400, "bad_request");
                };
                let field = |n: &str| {
                    b.get(n)
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string()
                };
                let expires_at = b.get("expires_at").and_then(|v| v.as_u64()).unwrap_or(0);
                if expires_at <= now || expires_at > now + 86_400 {
                    return error(400, "bad_request");
                }
                let (write, read, orbit) = (
                    field("write_sha256"),
                    field("read_sha256"),
                    field("orbit_sha256"),
                );
                if let Some(m) = s.mailboxes.get(&id) {
                    let same = m.write == write
                        && m.read == read
                        && m.orbit == orbit
                        && m.expires_at == expires_at;
                    return if same {
                        resp(201)
                    } else {
                        error(409, "exists")
                    };
                }
                let used = s.pass_uses.entry(pass).or_insert(0);
                if *used >= 5 {
                    return error(429, "pass_used_up");
                }
                *used += 1;
                s.mailboxes.insert(
                    id,
                    Mailbox {
                        write,
                        read,
                        orbit,
                        expires_at,
                        p2o: BTreeMap::new(),
                        o2p: None,
                    },
                );
                resp(201)
            }
            (method, "mailbox" | "message") => {
                let Some(m) = s.mailboxes.get_mut(&id) else {
                    return error(404, "not_found");
                };
                let Some(t) = token_of(req) else {
                    return error(404, "not_found");
                };
                let h = token_hash(&t);
                let role = if h == m.orbit {
                    "orbit"
                } else if h == m.write {
                    "write"
                } else if h == m.read {
                    "read"
                } else {
                    return error(404, "not_found");
                };
                let dir = hdr(req, "x-relay-dir").unwrap_or_default();
                let num = |n: &str| hdr(req, n).and_then(|v| v.parse::<u32>().ok());
                match (method, path, role, dir) {
                    (Method::Delete, "mailbox", "orbit", _) => {
                        s.mailboxes.remove(&id);
                        resp(204)
                    }
                    (Method::Put, "message", "write", "p2o") => {
                        let Some(seq @ 1..=4) = num("x-relay-seq") else {
                            return error(400, "no_such_slot");
                        };
                        match m.p2o.get(&seq) {
                            Some(b) if *b == req.body => resp(200),
                            Some(_) => error(409, "slot_taken"),
                            None => {
                                m.p2o.insert(seq, req.body.clone());
                                resp(201)
                            }
                        }
                    }
                    (Method::Put, "message", "orbit", "o2p") => {
                        if num("x-relay-seq") != Some(1) {
                            return error(400, "no_such_slot");
                        }
                        match &m.o2p {
                            Some(b) if *b == req.body => resp(200),
                            Some(_) => error(409, "slot_taken"),
                            None => {
                                m.o2p = Some(req.body.clone());
                                resp(201)
                            }
                        }
                    }
                    (Method::Get, "message", "read", "o2p") => match &m.o2p {
                        Some(b) => HttpResponse {
                            status: 200,
                            headers: vec![("x-relay-seq".into(), "1".into())],
                            body: b.clone(),
                        },
                        None => resp(204),
                    },
                    (Method::Get, "message", "orbit", "p2o") => {
                        let after = num("x-relay-after").unwrap_or(0);
                        let tamper = *self.tamper.lock().unwrap();
                        let next = if tamper == Tamper::Rewind {
                            m.p2o.keys().next()
                        } else if tamper == Tamper::Reorder {
                            m.p2o.keys().rev().find(|k| **k > after)
                        } else {
                            m.p2o.keys().find(|k| **k > after)
                        };
                        let Some(&seq) = next else { return resp(204) };
                        let mut body = match tamper {
                            Tamper::SwapNumbers => {
                                let other = if seq % 2 == 1 { seq + 1 } else { seq - 1 };
                                m.p2o.get(&other).unwrap_or(&m.p2o[&seq]).clone()
                            }
                            Tamper::Repeat => m.p2o.values().next().unwrap().clone(),
                            _ => m.p2o[&seq].clone(),
                        };
                        if tamper == Tamper::FlipByte
                            && let Some(b) = body.last_mut()
                        {
                            *b ^= 1;
                        }
                        HttpResponse {
                            status: 200,
                            headers: if tamper == Tamper::DropSeqHeader {
                                vec![]
                            } else {
                                vec![("x-relay-seq".into(), seq.to_string())]
                            },
                            body,
                        }
                    }
                    _ => error(403, "forbidden"),
                }
            }
            _ => error(400, "bad_request"),
        }
    }

    fn pass(&self, req: &HttpRequest) -> HttpResponse {
        if self.passes_off.load(Ordering::SeqCst) {
            return error(404, "not_found");
        }
        if hdr(req, "authorization").is_none_or(|a| !a.starts_with("Bearer ")) {
            return error(401, "missing_key");
        }
        let mut s = self.state.lock().unwrap();
        if u64::from(s.passes_issued) >= self.pass_cap.load(Ordering::SeqCst) {
            return error(429, "pass_limit");
        }
        s.passes_issued += 1;
        let exp = self.now() + 600;
        HttpResponse {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: format!(r#"{{"pass":"v1.fake.{}","exp":{exp}}}"#, s.passes_issued).into_bytes(),
        }
    }
}

impl Transport for FakeRelay {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, String> {
        self.state.lock().unwrap().requests.push(req.clone());
        Ok(self.handle(&req))
    }
}
