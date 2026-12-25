//! Outbound credential redaction. RPC endpoints routinely carry their key in the URL, and an agent
//! transcript is not a secret store: everything that leaves this process (errors, tool payloads,
//! logs) goes through here first.
//!
//! Two layers, both mandatory: layer 1 knows every configured endpoint and removes its secret parts
//! wherever they appear; layer 2 is one detector for any endpoint-shaped text. Both run at the
//! choke points: the `Error` Display, the makinax error conversion, the tool-call exit
//! (`tools::scrub_tool_outcome`), the owner page's JSON answers, CLI error prints and the log
//! writer (`ScrubbingMakeWriter`). `makinax::ext::redact::url` still runs inside `url` for what it
//! masks.

pub use makinax::ext::redact::MARK;

/// What replaces an endpoint, or a known secret, that cannot be shown.
pub const ENDPOINT: &str = "[endpoint]";

/// What `no_urls` puts where an endpoint was.
const PHRASE: &str = "the network endpoint";

// ── The two layers, composed ────────────────────────────────────────────────
//
// Layer 1, the guarantee: every endpoint Orbit is configured with is known, so each of its
// secret-bearing parts is replaced wherever it appears, in any case and in its percent-encoded,
// double-encoded and JSON-escaped forms (`known`). It needs no idea of what a URL looks like.
//
// Layer 2, for what Orbit was never told: one detector finds anything that could be an endpoint and
// keeps only a host that is safe to show, or a neutral label (`render_endpoints`).
//
// Layer 2 runs first, so a known private host can still become "your Base endpoint"; layer 1 then
// removes whatever exact secret remains (a key split off its URL by a space or a line break, a host
// on its own).

/// THE scrub for text that leaves this process: errors, tool results, logs,
/// owner-page answers. Endpoints keep at most `scheme://host[:port]`, and
/// only for a host that identifies nothing (a loopback address or a measured
/// public endpoint); any other endpoint becomes a neutral label ("your Base
/// endpoint") or `[endpoint]`. Known secrets are removed wherever they are.
pub fn url(raw: &str) -> String {
    known::scrub(&library_mask(&render_endpoints(raw, Render::Host)))
}

/// The library's own masking, word by word, keeping every whitespace character as it was. A link
/// at a shown origin is left as it is.
fn library_mask(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            if !word.is_empty() {
                out.push_str(&mask_word(&word));
                word.clear();
            }
            out.push(c);
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push_str(&mask_word(&word));
    }
    out
}

fn mask_word(word: &str) -> String {
    let shown = |piece: &str| {
        let (a, b) = core_span(piece);
        shown_link(&piece[a..b])
    };
    if !word.split(is_delimiter).any(shown) {
        return makinax::ext::redact::url(word);
    }
    let mut out = String::with_capacity(word.len());
    for piece in word.split_inclusive(is_delimiter) {
        let body = piece.trim_end_matches(is_delimiter);
        if shown(body) {
            out.push_str(body);
        } else if !body.is_empty() {
            out.push_str(&makinax::ext::redact::url(body));
        }
        out.push_str(&piece[body.len()..]);
    }
    out
}

/// The same scrub, named for what it is at a choke point.
pub fn scrub(raw: &str) -> String {
    url(raw)
}

/// Text an agent may relay, with every network endpoint replaced by "the network endpoint": not
/// even a public host survives. The same detector as `url`; only the rendering differs.
pub fn no_urls(raw: &str) -> String {
    known::scrub(&render_endpoints(raw, Render::Phrase))
}

/// Layer 1 only: the exact known secrets, and nothing else. For text whose
/// URLs are legitimate content (a tool result that hands the owner a link),
/// where the generic detector would destroy the answer.
pub fn known_secrets(raw: &str) -> String {
    known::scrub(raw)
}

/// Layer 1: remember an endpoint Orbit was given (config, a tool argument).
/// `label` is the neutral name it is shown under ("your Base endpoint").
pub fn register_endpoint(url: &str, label: Option<&str>) {
    known::register_endpoint(url, label);
}

/// Layer 1: remember a local address that stands for an endpoint (the fork relay) and must show as
/// `[endpoint]` like the endpoint it hides, though a loopback address is otherwise shown as it is.
pub fn register_stand_in(origin: &str) {
    known::register_text(origin);
}

/// Layer 1: remember every endpoint and credential a configuration carries:
/// all strings with `://` (RPC URLs including fork sources and dev RPCs,
/// Safe service, curator and catalog URLs, whatever the environment
/// supplied through `ORBIT__`), and values under credential-named keys.
/// Additive: a secret stays known for the life of the process, so text made
/// before a config change is still scrubbed after it.
pub fn register_settings(settings: &crate::settings::Settings) {
    if let Ok(v) = serde_json::to_value(settings) {
        known::register_value(&v, &mut Vec::new());
    }
    if let Some(billing) = settings.packages.billing_url() {
        register_shown_origin(billing);
    }
}

/// Remember the billing service's origin. Only its checkout links, at exactly that scheme, host
/// and port and in exactly their shape ([`shown_link_origin`]), are kept whole; the host stays a
/// known secret everywhere else.
pub fn register_shown_origin(url: &str) {
    if crate::settings::billing_url_ok(url)
        && let Some(origin) = origin_of(url)
    {
        known::show_origin(origin);
    }
}

/// `scheme://host[:port]` of a URL, lower-cased; `None` for anything without one.
fn origin_of(url: &str) -> Option<String> {
    let origin = url::Url::parse(url.trim()).ok()?.origin();
    origin
        .is_tuple()
        .then(|| origin.ascii_serialization().to_ascii_lowercase())
}

/// Whether `core` is one of the two billing links a person's browser needs, spelled out exactly.
fn shown_link(core: &str) -> bool {
    shown_link_origin(core).is_some()
}

/// The longest link token taken.
const LINK_TOKEN_MAX: usize = 256;

/// The length of the origin that opens `core`, when `core` is exactly a shown origin followed by
/// `/c/<token>` (the hosted checkout page) or `/c/<token>/submit` (where the owner page sends the
/// form). The token is letters, digits, `-` and `_` only. A query, a fragment, any other path,
/// userinfo, an escape or anything after the link fails, and the text is scrubbed as usual.
/// The owner's residence page ([`residence_link`]) is the one other link shown.
fn shown_link_origin(core: &str) -> Option<usize> {
    if residence_link(core) {
        return Some(RESIDENCE_ORIGIN.len());
    }
    let origin = origin_of(core)?;
    let rest = core
        .get(..origin.len())
        .filter(|head| head.eq_ignore_ascii_case(&origin))
        .map(|_| &core[origin.len()..])?;
    let token = rest.strip_prefix("/c/")?;
    let token = token.strip_suffix("/submit").unwrap_or(token);
    (!token.is_empty()
        && token.len() <= LINK_TOKEN_MAX
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && known::origin_shown(&origin))
    .then_some(origin.len())
}

/// The origin of the owner's residence page.
const RESIDENCE_ORIGIN: &str = "https://feed.dialectic.com";

/// Whether `core` is exactly the owner's residence page: `https://feed.dialectic.com/residence/`
/// and a ticket (`rt_` then letters or digits, length-bounded), with no query, fragment, port,
/// userinfo or anything after it. These are the rules Orbit relays the link under
/// ([`crate::residence::is_feed_link`], [`crate::residence::is_ticket`]). It is safe to show: the
/// host is Orbit's own curator feed, and the ticket is a single-use, short-lived token meant for
/// the owner to open on their own device, not a credential. As for a billing link, only the origin
/// is exempt from layer 1: a known secret further along the link still goes.
fn residence_link(core: &str) -> bool {
    crate::residence::LINK_PREFIX.starts_with(RESIDENCE_ORIGIN)
        && crate::residence::is_feed_link(core)
        && core
            .strip_prefix(crate::residence::LINK_PREFIX)
            .is_some_and(crate::residence::is_ticket)
}

/// Layer 1 from a config file's raw text, before it is even valid: a config
/// that fails to load quotes its own values back in the error.
pub fn register_config_text(toml_text: &str) {
    if let Ok(v) = toml::from_str::<serde_json::Value>(toml_text) {
        known::register_value(&v, &mut Vec::new());
    }
}

/// A tracing writer that scrubs every formatted line before it is written:
/// one choke point for all logs, no per-site discipline needed.
#[derive(Clone)]
pub struct ScrubbingMakeWriter<M>(pub M);

impl<'a, M> tracing_subscriber::fmt::MakeWriter<'a> for ScrubbingMakeWriter<M>
where
    M: tracing_subscriber::fmt::MakeWriter<'a>,
{
    type Writer = ScrubbingWriter<M::Writer>;
    fn make_writer(&'a self) -> Self::Writer {
        ScrubbingWriter::new(self.0.make_writer())
    }
    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
        ScrubbingWriter::new(self.0.make_writer_for(meta))
    }
}

/// Buffers one event and writes it scrubbed when the event is done.
pub struct ScrubbingWriter<W: std::io::Write> {
    inner: W,
    buf: Vec<u8>,
}

impl<W: std::io::Write> ScrubbingWriter<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            buf: Vec::new(),
        }
    }
    fn emit(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let line = scrub(&String::from_utf8_lossy(&self.buf));
        self.buf.clear();
        self.inner.write_all(line.as_bytes())?;
        self.inner.flush()
    }
}

impl<W: std::io::Write> std::io::Write for ScrubbingWriter<W> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.emit()
    }
}

impl<W: std::io::Write> Drop for ScrubbingWriter<W> {
    fn drop(&mut self) {
        let _ = self.emit();
    }
}

/// A value signed or exported verbatim, recognised by its structure, never by the key it sits
/// under: a Safe Transaction Builder file (an object whose `transactions` is a non-empty array of
/// `{to, value, data, …}`), EIP-712 typed data (`{domain, types, primaryType, message}`), or either
/// of those held as JSON text. An exit never rewrites one: it checks it, and withholds the answer
/// if a known secret is inside.
pub fn is_verbatim_payload(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Object(o) => {
            let tx_builder = o
                .get("transactions")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|txs| {
                    !txs.is_empty()
                        && txs.iter().all(|t| {
                            t.as_object().is_some_and(|t| {
                                ["to", "value", "data"].iter().all(|k| t.contains_key(*k))
                            })
                        })
                });
            let typed_data = ["domain", "types", "primaryType", "message"]
                .iter()
                .all(|k| o.contains_key(*k));
            tx_builder || typed_data
        }
        serde_json::Value::String(s) => {
            let t = s.trim_start();
            t.starts_with('{')
                && serde_json::from_str::<serde_json::Value>(t)
                    .is_ok_and(|v| v.is_object() && is_verbatim_payload(&v))
        }
        _ => false,
    }
}

/// `0x` and hex digits only: a hash, calldata, an address or a signature. It
/// cannot carry an endpoint, and a known secret that happens to be hex must
/// never alter one.
pub fn is_pure_hex(s: &str) -> bool {
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Why an answer was withheld instead of scrubbed: a verbatim payload (named
/// by where it sat) carries a known secret, or the answer could not be
/// cleaned without changing its data. A payload is never rewritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadCarriesSecret(pub String);

impl PayloadCarriesSecret {
    /// The plain refusal the caller sees. It says only what is true whatever
    /// the tool did before answering: the ANSWER was withheld; the action
    /// may already have run, and where to check.
    pub fn sentence(&self) -> String {
        let what = if self.0 == ANSWER {
            "it could not be shown without changing its data".to_string()
        } else {
            format!(
                "its transaction file or signing request (`{}`) would have shown part of a \
                 configured network connection address, and Orbit never alters those",
                self.0
            )
        };
        format!(
            "This answer was withheld: {what}. The action itself may already have run. Check \
             its status (list_operations, get_onboarding_status or the Safe app) before trying \
             again, and check the network connection settings."
        )
    }
}

impl PayloadCarriesSecret {
    /// The owner page's version: quiet, plain, and true after a send.
    pub fn owner_sentence(&self) -> String {
        "This page could not be shown safely. Anything you already approved may \
         have gone through, so check your Safe app before trying again."
            .to_string()
    }
}

/// The name a whole answer is withheld under.
const ANSWER: &str = "answer";

/// A withheld answer is a defect upstream: logged, never a panic (a debug
/// build must not crash the server mid-action).
pub fn payload_secret_found(p: &PayloadCarriesSecret) {
    tracing::error!(field = %p.0, "an answer carried a configured secret in a verbatim payload; withheld");
}

/// THE exit walk, for a JSON value: every string is scrubbed, except pure
/// hex and verbatim payloads (by structure), which are checked; a known
/// secret in one withholds the whole answer.
pub fn scrub_strings(
    v: &mut serde_json::Value,
    scrub: fn(&str) -> String,
) -> Result<(), PayloadCarriesSecret> {
    walk(v, "answer", scrub, &[])
}

/// The fields of an owner-page answer the owner's wallet signs byte for byte (the question's text
/// and its deactivation twin) and the link that carries the same text. Orbit verifies the text it
/// builds itself, so a rewritten one could never be signed: the owner page's exit checks these like
/// a payload and never rewrites them. With a known secret inside, the answer is withheld.
pub const OWNER_SIGNED_TEXTS: &[&str] = &[
    "message_to_sign",
    "deactivation_message_to_sign",
    "signing_link",
];

fn walk(
    v: &mut serde_json::Value,
    at: &str,
    scrub: fn(&str) -> String,
    signed: &[&str],
) -> Result<(), PayloadCarriesSecret> {
    /// The verbatim check is stricter than the scrub on purpose: no shown-link exception (a
    /// checkout or residence link that the scrub keeps whole still withholds a payload or signed
    /// text when a known secret is inside it), and only the exact-secrets layer, also on error
    /// answers, where the scrub runs the generic endpoint detector as well.
    fn check(v: &serde_json::Value, at: &str) -> Result<(), PayloadCarriesSecret> {
        match v {
            serde_json::Value::String(s) if !is_pure_hex(s) && known::contains(s) => {
                Err(PayloadCarriesSecret(at.to_string()))
            }
            serde_json::Value::Array(a) => a.iter().try_for_each(|x| check(x, at)),
            serde_json::Value::Object(o) => o.values().try_for_each(|x| check(x, at)),
            _ => Ok(()),
        }
    }
    if is_verbatim_payload(v) {
        return check(v, at);
    }
    match v {
        serde_json::Value::String(s) if !is_pure_hex(s) => *s = scrub(s),
        serde_json::Value::Array(a) => {
            for x in a.iter_mut() {
                walk(x, at, scrub, signed)?;
            }
        }
        serde_json::Value::Object(o) => {
            for (k, x) in o.iter_mut() {
                if signed.contains(&k.as_str()) {
                    check(x, k)?;
                } else {
                    walk(x, k, scrub, signed)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// The same walk over an answer held as text, WITHOUT re-serializing it: the
/// changed strings are replaced as JSON string literals, so every other byte
/// (numbers of any size, calldata, formatting) is identical. Text that is
/// not JSON is scrubbed whole.
pub fn scrub_answer_text(
    text: &str,
    scrub: fn(&str) -> String,
) -> Result<String, PayloadCarriesSecret> {
    scrub_text_keeping(text, scrub, &[])
}

/// [`scrub_answer_text`] for an owner-page answer: the texts the owner signs
/// ([`OWNER_SIGNED_TEXTS`]) are checked, never rewritten.
pub fn scrub_owner_answer_text(
    text: &str,
    scrub: fn(&str) -> String,
) -> Result<String, PayloadCarriesSecret> {
    scrub_text_keeping(text, scrub, OWNER_SIGNED_TEXTS)
}

fn scrub_text_keeping(
    text: &str,
    scrub: fn(&str) -> String,
    signed: &[&str],
) -> Result<String, PayloadCarriesSecret> {
    let Ok(original) = serde_json::from_str::<serde_json::Value>(text) else {
        return Ok(scrub(text));
    };
    let mut scrubbed = original.clone();
    walk(&mut scrubbed, "answer", scrub, signed)?;
    if scrubbed == original {
        return Ok(text.to_string());
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    fn diff(a: &serde_json::Value, b: &serde_json::Value, out: &mut Vec<(String, String)>) {
        match (a, b) {
            (serde_json::Value::String(x), serde_json::Value::String(y)) if x != y => {
                out.push((x.clone(), y.clone()))
            }
            (serde_json::Value::Array(x), serde_json::Value::Array(y)) => {
                x.iter().zip(y).for_each(|(x, y)| diff(x, y, out))
            }
            (serde_json::Value::Object(x), serde_json::Value::Object(y)) => {
                for (k, xv) in x {
                    if let Some(yv) = y.get(k) {
                        diff(xv, yv, out);
                    }
                }
            }
            _ => {}
        }
    }
    diff(&original, &scrubbed, &mut pairs);
    // Longest first, so a string that contains another is replaced whole.
    pairs.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
    let mut out = text.to_string();
    for (old, new) in pairs {
        if let (Ok(old), Ok(new)) = (serde_json::to_string(&old), serde_json::to_string(&new)) {
            out = out.replace(&old, &new);
        }
    }
    // What is sent must parse to what was scrubbed. If patching the text cannot achieve that, the
    // answer is withheld: re-serializing would change its data (digits of large integers,
    // formatting).
    match serde_json::from_str::<serde_json::Value>(&out) {
        Ok(v) if v == scrubbed => Ok(out),
        _ => Err(PayloadCarriesSecret(ANSWER.into())),
    }
}

// ── Layer 2: the one detector ───────────────────────────────────────────────

#[derive(Clone, Copy)]
enum Render {
    /// `scheme://host[:port]` for a host safe to show, else a label.
    Host,
    /// "the network endpoint", always.
    Phrase,
}

/// Characters that end a token: only whitespace and the quotes that wrap a string, since a URL can
/// legitimately carry `( ) , ; ' |` (reqwest prints them unescaped).
fn is_delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '`')
}

/// What wraps an endpoint in prose, kept outside the replacement. `[` is not
/// here: it opens an IPv6 host.
const LEAD: &[char] = &['(', '{', '<', '\''];
const TRAIL: &[char] = &[')', ']', '}', '>', '\'', '.', ',', ':', ';', '!', '?', '\\'];

fn render_endpoints(raw: &str, how: Render) -> String {
    let raw = debug_url_fields(raw);
    let mut out = String::with_capacity(raw.len());
    let mut token = String::new();
    for c in raw.chars() {
        if is_delimiter(c) {
            out.push_str(&redact_token(&token, how));
            token.clear();
            out.push(c);
        } else {
            token.push(c);
        }
    }
    out.push_str(&redact_token(&token, how));
    out
}

/// `url::Url`'s Debug form spells each part as its own quoted string, so a
/// path or a password would pass as an ordinary word.
fn debug_url_fields(raw: &str) -> std::borrow::Cow<'_, str> {
    static FIELD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r#"\b(username|password|path|query|fragment|host): (Some\()?(Domain\()?"[^"]*""#,
        )
        .expect("static pattern")
    });
    if raw.contains("Url {") {
        FIELD.replace_all(raw, format!("$1: $2$3\"{ENDPOINT}\""))
    } else {
        std::borrow::Cow::Borrowed(raw)
    }
}

/// One token: unchanged unless it could be an endpoint.
fn redact_token(token: &str, how: Render) -> String {
    if token.is_empty() {
        return String::new();
    }
    let (start, end) = core_span(token);
    let (lead, core, trail) = (&token[..start], &token[start..end], &token[end..]);
    if core.is_empty() || !is_candidate(core) || shown_link(core) {
        return token.to_string();
    }
    let shown = match how {
        Render::Phrase => PHRASE.to_string(),
        Render::Host => host_label(core).unwrap_or_else(|| ENDPOINT.to_string()),
    };
    format!("{lead}{shown}{trail}")
}

/// Where the endpoint candidate sits inside a token, without the prose that wraps it.
fn core_span(token: &str) -> (usize, usize) {
    // `backend(https://…)`: a plain word glued on by a bracket stays. Only
    // letters and `_` (a key has digits), and only when an endpoint follows.
    let ident = token
        .find(['(', '[', '{', '<'])
        .filter(|&i| {
            i > 0
                && i <= 32
                && token[..i]
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c == '_')
                && clean_scheme(&token[i + 1..])
        })
        .map_or(0, |i| i + 1);
    let rest = token[ident..].trim_start_matches(LEAD);
    let lead = &token[..token.len() - rest.len()];
    let mut core = rest.trim_end_matches(TRAIL);
    // An IPv6 host keeps its closing bracket.
    if core.contains('[') && !core.contains(']') && rest[core.len()..].starts_with(']') {
        core = &rest[..core.len() + 1];
    }
    (lead.len(), lead.len() + core.len())
}

/// The byte ranges of `text` that spell a shown origin at the start of a link to it.
fn shown_link_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut check = |from: usize, to: usize| {
        let (a, b) = core_span(&text[from..to]);
        let core = &text[from + a..from + b];
        if let Some(origin) = shown_link_origin(core) {
            out.push((from + a, from + a + origin + 1));
        }
    };
    for (i, c) in text.char_indices() {
        if is_delimiter(c) {
            check(start, i);
            start = i + c.len_utf8();
        }
    }
    check(start, text.len());
    out
}

/// `\/` (JSON-escaped) read as `/`, then `%XX` decoded until stable (at most
/// three rounds: double encoding is common, deeper is not).
fn normalized(t: &str) -> String {
    let mut s = t.replace("\\/", "/");
    for _ in 0..3 {
        let d = percent_decode_once(&s);
        if d == s {
            break;
        }
        s = d;
    }
    s
}

/// Schemes that name a network endpoint even without `//`.
const NETWORK_SCHEMES: &[&str] = &["http:", "https:", "ws:", "wss:", "ftp:", "ftps:"];

/// Could `t` be an endpoint? Generous on purpose: a false positive only
/// shortens a message; a false negative leaks.
fn is_candidate(t: &str) -> bool {
    let raw_lower = t.to_ascii_lowercase();
    if ["%3a", "%2f", "%40", "%5c", "%25"]
        .iter()
        .any(|e| raw_lower.contains(e))
    {
        return true;
    }
    let n = normalized(t).to_ascii_lowercase();
    if n.contains("://") || n.contains(":\\\\") || n.contains(":/\\") || n.contains(":\\/") {
        return true;
    }
    if NETWORK_SCHEMES.iter().any(|s| n.starts_with(s)) || n.starts_with("//") {
        return true;
    }
    // Anything before an `@` that is not a path: `user[:pass]@host`.
    if let Some((user, host)) = n.split_once('@')
        && !user.is_empty()
        && !user.contains('/')
        && host
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '[')
    {
        return true;
    }
    // A JSON or C escape glued to an endpoint (`error:\nhost.tld/KEY`).
    if n.contains('\\')
        && n.split('\\').skip(1).any(|part| {
            let mut chars = part.chars();
            chars.next().is_some() && is_candidate(chars.as_str())
        })
    {
        return true;
    }
    let head = n.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let has_tail = head.len() < n.len();
    let (host, port) = match head.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => (h, true),
        _ => (head, false),
    };
    // `label:port/…`, any label (`localhost`, `rpc-node`, `::1`).
    if port && has_tail && !host.is_empty() {
        return true;
    }
    (has_tail || port) && looks_like_host(host)
}

/// A DNS name with a dot and a non-numeric last label, or an IP address.
fn looks_like_host(h: &str) -> bool {
    if h.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    let labels: Vec<&str> = h.split('.').collect();
    labels.len() >= 2
        && labels
            .iter()
            .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'))
        && labels
            .last()
            .is_some_and(|tld| tld.chars().count() >= 2 && tld.chars().all(char::is_alphabetic))
}

/// A clean scheme at the very start: `scheme:` then `//`, `\\`, `/\` or `\/`.
fn clean_scheme(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    lower.find(':').is_some_and(|i| {
        i > 0
            && lower.as_bytes()[0].is_ascii_alphabetic()
            && lower[..i]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
            && ["//", "\\\\", "/\\", "\\/"]
                .iter()
                .any(|sep| lower[i + 1..].starts_with(sep))
    })
}

/// The safe rendering of one candidate, or `None` to fail closed.
fn host_label(core: &str) -> Option<String> {
    let t = core.replace("\\/", "/");
    let decoded = normalized(&t);
    let has_scheme = clean_scheme(&t);
    if !has_scheme {
        // `://` anywhere but at a clean start (`apikey=K&next=https://…`,
        // `K@https://…`, `https%3A//…`): the text around it is unknown.
        let d = decoded.to_ascii_lowercase();
        if d.contains("://")
            || d.contains(":\\")
            || NETWORK_SCHEMES.iter().any(|s| d.starts_with(s))
            || decoded != t
        {
            return None;
        }
    }
    let candidate = if has_scheme {
        t.clone()
    } else {
        format!("http://{}", t.trim_start_matches('/'))
    };
    let parsed = url::Url::parse(&candidate).ok()?;
    let host = parsed.host_str().filter(|h| !h.is_empty())?;
    if !shown_host(host) {
        return Some(known::label_for(host).unwrap_or_else(|| ENDPOINT.to_string()));
    }
    let port = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(if has_scheme {
        format!("{}://{host}{port}", parsed.scheme())
    } else {
        format!("{host}{port}")
    })
}

/// A host that identifies nothing private: loopback, or a public endpoint
/// Orbit itself measured (`kit_chain`). Any other host can name a private
/// node, and a QuickNode host can be the credential itself.
fn shown_host(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    {
        return true;
    }
    public_hosts().iter().any(|h| h.eq_ignore_ascii_case(host))
}

/// Whether `host` is one of the free public connections Orbit ships with.
pub(crate) fn is_public_host(host: &str) -> bool {
    public_hosts().iter().any(|h| h.eq_ignore_ascii_case(host))
}

/// Whether a configured endpoint's host may be shown on its own (no scheme, port, path or query)
/// in a text the owner reads or signs: exactly the hosts Layer 1 never remembers as secret
/// (loopback, a measured public RPC, Orbit's own, or a name too short to be a credential). A
/// private host (it can be the credential, or name a private node) or an IP address never is.
pub fn host_shown_alone(host: &str) -> bool {
    let ip = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .is_ok();
    shown_host(host) || orbit_origin(host) || !(known::worth_keeping(host) || ip)
}

/// Orbit's own public origins, named in plain copy: the owner signing page and the curator feed.
/// Never secrets.
fn orbit_origin(host: &str) -> bool {
    orbit_hosts().any(|h| h.eq_ignore_ascii_case(host))
}

/// Whether `host` is the start of one of Orbit's own public hosts (`orbit.dialectic.`, half-typed):
/// it names nothing private, and remembered it would be part of every signing link.
fn starts_orbit_origin(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    orbit_hosts().any(|h| h.starts_with(&host))
}

/// Whether `u` is a link to the owner signing page and nothing else: no user, password or query.
fn signing_page_link(u: &url::Url) -> bool {
    url::Url::parse(crate::signing_page::SIGNING_PAGE_URL).is_ok_and(|page| {
        u.origin() == page.origin()
            && u.path().trim_end_matches('/') == page.path()
            && u.query().is_none()
            && u.username().is_empty()
            && u.password().is_none()
    })
}

fn orbit_hosts() -> impl Iterator<Item = String> {
    [
        crate::signing_page::SIGNING_PAGE_URL,
        crate::packages::catalog::DIALECTIC_FEED_ENDPOINT,
    ]
    .into_iter()
    .filter_map(|u| url::Url::parse(u).ok()?.host_str().map(str::to_string))
}

fn public_hosts() -> &'static [String] {
    static HOSTS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        crate::kit_chain::SUPPORTED
            .iter()
            .chain(crate::kit_chain::EXISTING_SAFE_NETWORKS.iter())
            // Every entry of Orbit's own free list, its fallbacks included (`mainnet.base.org`).
            .flat_map(|c| {
                c.public_rpc
                    .into_iter()
                    .chain(crate::kit_chain::public_rpcs_for(c.key))
            })
            // makinax's own public endpoints stay public hosts, so a config written before an Orbit
            // override still shows its host.
            .chain(
                makinax::ext::chains::KNOWN
                    .iter()
                    .filter_map(|c| c.public_rpc),
            )
            .filter_map(|u| url::Url::parse(u).ok()?.host_str().map(str::to_string))
            .collect()
    });
    &HOSTS
}

/// `%XX` decoded once (invalid escapes left as they are).
fn percent_decode_once(t: &str) -> String {
    let b = t.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (
                (b[i + 1] as char).to_digit(16),
                (b[i + 2] as char).to_digit(16),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ── Layer 1: the exact secrets Orbit was given ─────────────────────────────

mod known {
    use super::ENDPOINT;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{LazyLock, RwLock};

    #[derive(Default)]
    struct Known {
        /// Lower-cased forms, matched case-insensitively.
        secrets: BTreeSet<String>,
        /// Lower-cased host → the label it is shown under.
        labels: BTreeMap<String, String>,
        /// Lower-cased origins whose links are kept whole.
        shown_origins: BTreeSet<String>,
    }

    static KNOWN: LazyLock<RwLock<Known>> = LazyLock::new(Default::default);

    /// The shortest piece remembered on its own (16 characters): shorter ones (`v2`, `rpc`) are
    /// ordinary words, and replacing them would garble text. Inside their URL, layer 2 removes them
    /// anyway.
    const MIN_PIECE: usize = 16;

    /// A lower-case word (`ethereum`, `base-mainnet`) is a route, not a key;
    /// remembering it would erase the chain's name from every message.
    fn is_plain_word(p: &str) -> bool {
        p.len() < 20
            && p.chars()
                .all(|c| c.is_ascii_lowercase() || c == '-' || c == '_')
    }

    /// Public chain data is never a credential: a `0x` address or hash.
    /// (A bare hex key, Infura-style, is a credential and is kept.)
    fn is_public_datum(p: &str) -> bool {
        p.strip_prefix("0x")
            .or_else(|| p.strip_prefix("0X"))
            .is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
    }

    pub(super) fn worth_keeping(p: &str) -> bool {
        p.chars().count() >= MIN_PIECE && !is_plain_word(p) && !is_public_datum(p)
    }

    /// Only network endpoints are remembered: a `file://` catalog or rootfile
    /// is a local path, and its parts are ordinary words.
    fn is_network(raw: &str) -> bool {
        let lower = raw.trim_start().to_ascii_lowercase();
        [
            "http://", "https://", "ws://", "wss://", "ftp://", "ftps://",
        ]
        .iter()
        .any(|s| lower.starts_with(s))
    }

    /// Everything but RFC 3986 unreserved characters, percent-encoded.
    fn encode(p: &str) -> String {
        let mut out = String::with_capacity(p.len() * 3);
        for b in p.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02x}"));
            }
        }
        out
    }

    fn forms(p: &str) -> Vec<String> {
        let once = encode(p);
        let twice = once.replace('%', "%25");
        let json = p.replace('/', "\\/");
        [p.to_string(), once, twice, json]
            .into_iter()
            .map(|f| f.to_ascii_lowercase())
            .collect()
    }

    pub(super) fn show_origin(origin: String) {
        let mut k = KNOWN.write().unwrap_or_else(|e| e.into_inner());
        k.shown_origins.insert(origin);
    }

    pub(super) fn origin_shown(origin: &str) -> bool {
        let k = KNOWN.read().unwrap_or_else(|e| e.into_inner());
        k.shown_origins.contains(origin)
    }

    pub(super) fn register_text(text: &str) {
        let mut k = KNOWN.write().unwrap_or_else(|e| e.into_inner());
        for f in forms(text.trim()) {
            k.secrets.insert(f);
        }
    }

    pub(super) fn register_endpoint(raw: &str, label: Option<&str>) {
        let raw = raw.trim();
        if raw.is_empty() || !is_network(raw) {
            return;
        }
        let mut pieces: Vec<String> = Vec::new();
        let mut host_label = None;
        let Ok(u) = url::Url::parse(raw) else {
            // Nothing after the scheme (`https://`): no address at all, and part of every link, so
            // remembering it would withhold or garble each one.
            let rest = raw.split_once("://").map_or("", |(_, rest)| rest);
            if !rest.chars().any(char::is_alphanumeric) {
                return;
            }
            // Not parseable (a network scheme, then garbage): the whole
            // string is all there is to remember.
            let mut k = KNOWN.write().unwrap_or_else(|e| e.into_inner());
            for f in forms(raw) {
                k.secrets.insert(f);
            }
            return;
        };
        // A link to Orbit's own signing page, whole or cut off: everything in it is the text the
        // owner is asked to sign, and its start is part of every other signing link.
        if super::signing_page_link(&u) {
            return;
        }
        {
            for seg in u.path_segments().into_iter().flatten() {
                pieces.push(seg.to_string());
                pieces.push(super::percent_decode_once(seg));
            }
            for (_, v) in u.query_pairs() {
                pieces.push(v.into_owned());
            }
            if let Some(f) = u.fragment() {
                pieces.push(f.to_string());
            }
            let user = u.username();
            let pass = u.password().unwrap_or("");
            if !user.is_empty() || !pass.is_empty() {
                pieces.push(format!("{user}:{pass}@"));
                pieces.push(super::percent_decode_once(user));
                pieces.push(super::percent_decode_once(pass));
                pieces.push(user.to_string());
                pieces.push(pass.to_string());
            }
            pieces.retain(|p| worth_keeping(p));
            // Every configured host that is not loopback, a measured public RPC or one of Orbit's
            // own origins (the signing page, the curator feed) is remembered, labelled or not: a
            // self-hosted Safe service or RPC hostname never shows. The label only names it. An IP
            // address is a host however short (`10.77.0.5` names a private node).
            if let Some(h) = u.host_str()
                && !super::host_shown_alone(h)
                && !super::starts_orbit_origin(h)
            {
                // A private RPC host is remembered whole: it can be the
                // credential (QuickNode with token auth off) or name a
                // private node.
                host_label = Some(h.to_ascii_lowercase());
            }
            // The whole URL when something in it is secret, and always for a configured RPC (a
            // short path key on a loopback or IP endpoint is still a key). A bare loopback or
            // public endpoint (no path, query, fragment or userinfo) carries nothing to hide.
            let bare_shown = u.path().trim_matches('/').is_empty()
                && u.query().is_none()
                && u.fragment().is_none()
                && u.username().is_empty()
                && u.password().is_none()
                && u.host_str().is_some_and(super::shown_host);
            // Orbit's own pages are public whatever the path: `pieces` already holds anything in
            // the address that could be a key.
            let own_page = u.host_str().is_some_and(super::orbit_origin);
            if !pieces.is_empty()
                || host_label.is_some()
                || (label.is_some() && !bare_shown && !own_page)
            {
                pieces.push(raw.to_string());
                pieces.push(u.as_str().to_string());
                pieces.push(u.as_str().trim_end_matches('/').to_string());
            }
        }
        let mut k = KNOWN.write().unwrap_or_else(|e| e.into_inner());
        for p in &pieces {
            for f in forms(p) {
                k.secrets.insert(f);
            }
        }
        if let Some(h) = host_label {
            for f in forms(&h) {
                k.secrets.insert(f);
            }
            let shown = label.map(str::to_string);
            let entry = k.labels.entry(h).or_insert_with(|| ENDPOINT.to_string());
            if let Some(shown) = shown {
                *entry = shown;
            }
        }
    }

    /// Credential-named keys whose plain values are secrets too.
    const CREDENTIAL_KEYS: &[&str] = &[
        "access_key",
        "api_key",
        "apikey",
        "token",
        "secret",
        "password",
        "auth_token",
        "bearer",
    ];

    pub(super) fn register_value(v: &serde_json::Value, path: &mut Vec<String>) {
        match v {
            serde_json::Value::String(s) => {
                if s.contains("://") {
                    let label = endpoint_label(path);
                    register_endpoint(s, label.as_deref());
                } else if path
                    .last()
                    .is_some_and(|k| CREDENTIAL_KEYS.contains(&k.to_ascii_lowercase().as_str()))
                    && worth_keeping(s.trim())
                {
                    let mut k = KNOWN.write().unwrap_or_else(|e| e.into_inner());
                    for f in forms(s.trim()) {
                        k.secrets.insert(f);
                    }
                }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|x| register_value(x, path)),
            serde_json::Value::Object(o) => {
                for (key, x) in o {
                    path.push(key.clone());
                    register_value(x, path);
                    path.pop();
                }
            }
            _ => {}
        }
    }

    /// "your Base endpoint" for an endpoint configured per chain.
    fn endpoint_label(path: &[String]) -> Option<String> {
        let i = path
            .iter()
            .position(|k| k.ends_with("rpc_urls") || k == "source_rpc_urls")?;
        let chain = path.get(i + 1)?;
        Some(format!(
            "your {} endpoint",
            crate::kit_chain::display_name(chain)
        ))
    }

    pub(super) fn label_for(host: &str) -> Option<String> {
        let k = KNOWN.read().unwrap_or_else(|e| e.into_inner());
        k.labels.get(&host.to_ascii_lowercase()).cloned()
    }

    /// Whether `secret` (in any of its [`forms`]) is an address that ends with its host or port.
    fn ends_with_host(secret: &str) -> bool {
        ["://", "%3a%2f%2f", "%253a%252f%252f", ":\\/\\/"]
            .iter()
            .find_map(|sep| secret.split_once(sep))
            .is_some_and(|(_, rest)| {
                let rest = rest.replace("%253a", ":").replace("%3a", ":");
                !rest.is_empty()
                    && rest
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
            })
    }

    /// Where `secret` occurs in `lower` (both lower-case). An address that ends with its host
    /// matches only where the host ends too: `https://o` is not part of `https://orbit.example`.
    fn occurrences(lower: &str, secret: &str) -> Vec<(usize, usize)> {
        let host_last = ends_with_host(secret);
        let goes_on = |end: usize| {
            let mut next = lower[end..].chars();
            match next.next() {
                Some('.') => next.next().is_some_and(|c| c.is_ascii_alphanumeric()),
                Some(c) => c.is_ascii_alphanumeric() || c == '-',
                None => false,
            }
        };
        lower
            .match_indices(secret)
            .map(|(at, _)| (at, at + secret.len()))
            .filter(|(_, end)| !(host_last && goes_on(*end)))
            .collect()
    }

    /// Whether any known secret occurs in `text` (any case).
    pub(super) fn contains(text: &str) -> bool {
        let k = KNOWN.read().unwrap_or_else(|e| e.into_inner());
        let lower = text.to_ascii_lowercase();
        k.secrets.iter().any(|s| !occurrences(&lower, s).is_empty())
    }

    /// Every known secret, in any case, replaced by `[endpoint]`.
    pub(super) fn scrub(text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        // ASCII lower-casing keeps every byte offset, so ranges found in the
        // lowered text are ranges of the original.
        let lower = text.to_ascii_lowercase();
        let mut hits: Vec<(usize, usize)> = Vec::new();
        {
            let k = KNOWN.read().unwrap_or_else(|e| e.into_inner());
            for s in &k.secrets {
                hits.extend(occurrences(&lower, s));
            }
        }
        if hits.is_empty() {
            return text.to_string();
        }
        // A link at a shown origin keeps its host; a known secret further along it still goes.
        let kept = super::shown_link_ranges(text);
        hits.retain(|(start, end)| !kept.iter().any(|(a, b)| a <= start && end <= b));
        if hits.is_empty() {
            return text.to_string();
        }
        hits.sort();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in hits {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        let mut out = String::with_capacity(text.len());
        let mut pos = 0;
        for (start, end) in merged {
            out.push_str(&text[pos..start]);
            out.push_str(ENDPOINT);
            pos = end;
        }
        out.push_str(&text[pos..]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::no_urls;

    /// The HyperEVM default and the official endpoint older configs carry are both public hosts,
    /// shown by name.
    #[test]
    fn hyperevm_public_hosts_are_shown() {
        assert!(super::shown_host("hyperliquid-rpc.publicnode.com"));
        assert!(super::shown_host("rpc.hyperliquid.xyz"));
        // A fallback of Orbit's own free list is as public as its primary.
        assert!(super::shown_host("mainnet.base.org"));
        assert!(super::host_shown_alone("mainnet.base.org"));
        assert!(super::host_shown_alone("base.drpc.org"));
        assert!(!super::host_shown_alone("my-own-node.example.com"));
        assert!(!super::host_shown_alone("10.0.0.5"));
        assert!(super::host_shown_alone("127.0.0.1"));
    }

    /// Text an agent may relay names no endpoint at all: a host can identify a private endpoint and
    /// a path can hold its key.
    #[test]
    fn relayable_text_names_no_endpoint() {
        assert_eq!(
            no_urls("rpc: error sending request for url (http://127.0.0.1:28545/)); later"),
            "rpc: error sending request for url (the network endpoint)); later"
        );
        let keyed =
            no_urls("failed: https://base-mainnet.g.alchemy.com/v2/AbCdEf0123456789xyz, retry");
        assert_eq!(keyed, "failed: the network endpoint, retry");
        assert_eq!(no_urls("wss://x.example/key"), "the network endpoint");
        assert_eq!(no_urls("no endpoint here: ok."), "no endpoint here: ok.");
        // Anything with `://` is an endpoint candidate, whatever its scheme; failing closed costs a
        // word.
        assert_eq!(no_urls("mailto://not-an-endpoint"), "the network endpoint");
    }

    /// A URL with a fake key, through `no_urls` directly: the key and the host must both be gone.
    #[test]
    fn a_keyed_url_loses_both_its_key_and_its_host() {
        let out = no_urls("provider error: https://example.invalid/v2/SECRETKEY123 timed out");
        assert!(!out.contains("SECRETKEY123"), "{out}");
        assert!(!out.contains("example.invalid"), "{out}");
        assert!(!out.contains("://"), "{out}");
        assert_eq!(out, "provider error: the network endpoint timed out");
    }

    /// A real endpoint glued onto a non-URL scheme (no space between them) is still replaced:
    /// `mailto://a,https://h/KEY` is one "word" under the space-split, and its first scheme is
    /// `mailto`, not `https`.
    #[test]
    fn every_occurrence_in_a_word_is_checked_not_only_the_first() {
        let out = no_urls("mailto://a,https://h/SECRETKEY123");
        assert!(!out.contains("SECRETKEY123"), "{out}");
        assert!(!out.contains("://h"), "{out}");
        // A comma does not end a URL (reqwest prints them unescaped), so the glued pair is one
        // endpoint token, gone.
        assert_eq!(out, "the network endpoint");
    }

    /// A curator or RPC endpoint named without its scheme must lose its key just the same. Narrow:
    /// only a `host.tld/…` shape with a long opaque path segment qualifies, so ordinary prose
    /// survives.
    #[test]
    fn a_scheme_less_endpoint_also_loses_its_key() {
        let out = no_urls(
            "fetch failed for base-mainnet.g.alchemy.com/v2/ABCDEF0123456789XYZ — retrying",
        );
        assert!(!out.contains("ABCDEF0123456789XYZ"), "{out}");
        assert!(!out.contains("alchemy.com"), "{out}");
        assert_eq!(
            out, "fetch failed for the network endpoint — retrying",
            "{out}"
        );
    }

    /// The scheme-less rule stays narrow: a doc path and a version string both have a `.` before a
    /// `/`-adjacent token (or none at all), and neither is a network endpoint.
    #[test]
    fn ordinary_paths_and_version_strings_are_left_alone() {
        assert_eq!(
            no_urls("see docs/operations.md for the runbook"),
            "see docs/operations.md for the runbook"
        );
        assert_eq!(
            no_urls("shipped as 0.1.0-rc.4 today"),
            "shipped as 0.1.0-rc.4 today"
        );
    }

    /// Pins every shape `no_urls` must handle, so a refactor cannot silently narrow it.
    #[test]
    fn pinned_shapes_all_lose_their_credential() {
        // userinfo-style credentials in the authority component.
        let out = no_urls("dial https://user:pass@host.example.invalid/rpc failed");
        assert!(!out.contains("user:pass"), "{out}");
        assert!(!out.contains("host.example.invalid"), "{out}");

        // a secret carried in a query parameter.
        let out = no_urls("GET https://api.example.invalid/v1?apikey=SECRETKEY123 -> 500");
        assert!(!out.contains("apikey"), "{out}");
        assert!(!out.contains("SECRETKEY123"), "{out}");

        // the websocket scheme.
        assert_eq!(
            no_urls("subscribe wss://ws.example.invalid/SECRETKEY123 refused"),
            "subscribe the network endpoint refused"
        );

        // an uppercase scheme — matching must stay case-insensitive.
        let out = no_urls("HTTPS://API.EXAMPLE.INVALID/v2/SECRETKEY123 timed out");
        assert!(!out.contains("SECRETKEY123"), "{out}");
        assert!(!out.contains("API.EXAMPLE.INVALID"), "{out}");

        // a URL glued to surrounding punctuation with no space at all.
        assert_eq!(
            no_urls("backend(https://host.example.invalid/SECRETKEY123) unhealthy"),
            "backend(the network endpoint) unhealthy"
        );
    }
}

#[cfg(test)]
mod endpoint_tests {
    use super::url;

    /// No part of an endpoint beyond scheme and host survives, whatever the shape; a candidate that
    /// cannot be parsed is replaced whole.
    #[test]
    fn only_scheme_and_host_survive_adversarial_shapes() {
        let cases = [
            (
                "fork source: https://x.quiknode.example/SECRETPATH/",
                "SECRETPATH",
            ),
            ("https://mainnet.infura.io/v3/INFURAKEY failed", "INFURAKEY"),
            (
                "(https://eth-mainnet.g.alchemy.com/v2/ALCHEMYKEY)",
                "ALCHEMYKEY",
            ),
            (
                "rpc https://rpc.example/path?apikey=APIKEY1&x=1 down",
                "APIKEY1",
            ),
            ("https://rpc.example/#FRAGKEY", "FRAGKEY"),
            ("https://alice:PASSWORD@rpc.example:8545/x", "PASSWORD"),
            ("https://alice:PASSWORD@rpc.example:8545/x", "alice"),
            (r#"{"url":"wss://ws.example/ws/TOKEN9"}"#, "TOKEN9"),
            ("HTTPS://RPC.EXAMPLE/UPPERKEY", "UPPERKEY"),
            ("https%3A%2F%2Frpc.example%2FENCKEY", "ENCKEY"),
            ("https://rpc.example%2FPCTKEY", "PCTKEY"),
            ("https:\\\\rpc.example\\BSKEY", "BSKEY"),
            ("http://[::1]:8545/V6KEY", "V6KEY"),
            ("rpc.example.com/BARE_PATH_KEY failed", "BARE_PATH_KEY"),
            ("user:BAREPASS@rpc.example.com", "BAREPASS"),
            ("see https://rpc.example/TRAILKEY.", "TRAILKEY"),
            ("'https://rpc.example/QUOTEDKEY'", "QUOTEDKEY"),
            ("//rpc.example/SLASHKEY", "SLASHKEY"),
            ("https://@/NOHOSTKEY", "NOHOSTKEY"),
            ("ws://rpc.example:/x?k=WSPORTKEY", "WSPORTKEY"),
        ];
        for (raw, secret) in cases {
            let out = url(raw);
            assert!(!out.contains(secret), "{raw} -> {out}");
        }
        // A private host is not shown (it can be the credential, or name a
        // private node); loopback is.
        assert_eq!(
            url("fork source: https://x.quiknode.example/SECRETPATH/"),
            "fork source: [endpoint]"
        );
        assert_eq!(url("https://alice:pw@rpc.example:8545/x y"), "[endpoint] y");
        assert_eq!(url("see https://rpc.example/KEY."), "see [endpoint].");
        assert_eq!(url("http://[::1]:8545/K"), "http://[::1]:8545");
        assert_eq!(
            url("rpc: error sending request for url (http://127.0.0.1:8545/K), retry"),
            "rpc: error sending request for url (http://127.0.0.1:8545), retry"
        );
        // Ordinary text passes unchanged.
        for plain in [
            "no url here",
            "read docs/operations.md first",
            "version 0.1.1-rc.1",
            "block 52432630 at 10:42",
        ] {
            assert_eq!(url(plain), plain);
        }
    }
}

#[cfg(test)]
mod two_layer_tests {
    use super::{no_urls, register_endpoint, url};

    const KEY: &str = "K9x7Abc123Def456Ghi";
    const PASS: &str = "P4ssw0rdSecretXyz12";
    const CASES: &str = include_str!("../tests/fixtures/redact-adversarial-cases.txt");

    fn cases() -> Vec<String> {
        CASES
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| l.replace("\\n", "\n").replace("\\t", "\t"))
            .collect()
    }

    fn leaks(out: &str) -> bool {
        let lower = out.to_ascii_lowercase();
        lower.contains(&KEY.to_ascii_lowercase()) || lower.contains(&PASS.to_ascii_lowercase())
    }

    /// Adversarial vectors through the generic detector alone: no key survives in any shape where
    /// it is part of the endpoint token. The two shapes where whitespace splits the key off its URL
    /// are layer 1's, below.
    #[test]
    fn the_reviewers_cases_lose_the_key_in_the_detector_alone() {
        let split_off = [
            "https://rpc.example.com/v2/abc K9x7Abc123Def456Ghi",
            "https://rpc.example.com/v2/\nK9x7Abc123Def456Ghi",
        ];
        let all = cases();
        assert!(all.len() >= 60, "the vector file was not read");
        // Layer 2 alone: a key another test registered must not help here.
        use super::{Render, render_endpoints};
        for raw in all.iter().filter(|c| !split_off.contains(&c.as_str())) {
            for out in [
                render_endpoints(raw, Render::Host),
                render_endpoints(raw, Render::Phrase),
            ] {
                assert!(!leaks(&out), "{raw:?} -> {out:?}");
            }
        }
    }

    /// Layer 1: once the endpoint is known, the key is gone from every case, including the ones
    /// whitespace splits off its URL.
    #[test]
    fn a_known_endpoint_is_scrubbed_in_every_reviewer_case() {
        register_endpoint(&format!("https://rpc.example.com/v2/{KEY}"), None);
        register_endpoint(
            &format!("https://alice:{PASS}@rpc.example.com/?apikey={KEY}"),
            None,
        );
        for raw in cases() {
            for out in [url(&raw), no_urls(&raw), super::known_secrets(&raw)] {
                assert!(!leaks(&out), "{raw:?} -> {out:?}");
            }
        }
    }

    /// Layer 1 matches every encoding and case of each secret-bearing part.
    #[test]
    fn known_secrets_go_in_every_form() {
        let key = "Zq81LayerOneKeyAbc9";
        register_endpoint(
            &format!("https://l1-private-node.example.org/v2/{key}?token=Tok3nValue77xLongEnough"),
            Some("your Base endpoint"),
        );
        for text in [
            format!("bare {key} on its own"),
            format!("lower {}", key.to_ascii_lowercase()),
            format!("upper {}", key.to_ascii_uppercase()),
            "query value Tok3nValue77xLongEnough alone".to_string(),
            format!("json https:\\/\\/l1-private-node.example.org\\/v2\\/{key}"),
            format!("enc https%3A%2F%2Fl1-private-node.example.org%2Fv2%2F{key}"),
            format!("double https%253A%252F%252Fl1-private-node.example.org%252Fv2%252F{key}"),
            "the host l1-private-node.example.org alone".to_string(),
        ] {
            let out = super::known_secrets(&text);
            let lower = out.to_ascii_lowercase();
            assert!(
                !lower.contains(&key.to_ascii_lowercase())
                    && !lower.contains("tok3nvalue77xlongenough")
                    && !lower.contains("l1-private-node.example.org"),
                "{text} -> {out}"
            );
        }
        // A configured private host is shown under its neutral label.
        assert_eq!(
            url(&format!(
                "timeout at https://l1-private-node.example.org/v2/{key} now"
            )),
            "timeout at your Base endpoint now"
        );
    }

    /// Words a route is made of are not secrets, and a bare public or
    /// loopback endpoint hides nothing.
    #[test]
    fn routes_and_public_endpoints_are_not_secrets() {
        register_endpoint("https://words.example.net/ethereum/base-mainnet", None);
        register_endpoint("http://127.0.0.1:8545", None);
        let text = "ethereum and base-mainnet at http://127.0.0.1:8545";
        assert_eq!(super::known_secrets(text), text);
    }

    /// An address with nothing after its scheme names nothing. Remembered, it would be part of every
    /// link, and the owner page would refuse every text its owner is asked to sign. An address that
    /// doesn't parse but does say something is still a secret.
    #[test]
    fn an_address_with_nothing_after_its_scheme_is_not_a_secret() {
        for empty in ["https://", "HTTP://", " wss:// ", "https:///", "ftp://:"] {
            register_endpoint(empty, Some("your Base endpoint"));
        }
        for link in [
            "https://empty-a.invalid/x",
            "http://empty-a.invalid",
            "wss://empty-a.invalid",
            "file at https:///",
            "ftp://:",
        ] {
            assert_eq!(super::known_secrets(link), link);
            assert!(!super::known::contains(link), "{link}");
        }
        register_endpoint("https://?half-typed-key-0123456789", None);
        assert!(super::known::contains("https://?half-typed-key-0123456789"));
    }

    /// A half-typed address is the start of other links, the signing link among them. It is hidden
    /// where it stands whole, in every form, and never matches a longer address.
    #[test]
    fn a_half_typed_address_matches_only_itself() {
        let link = crate::signing_page::message_link("Orbit asks");
        for typed in [
            "https://o",
            "https://orbit",
            "https://orbit.",
            "https://orbit.dialectic.",
            "https://orbit.dialectic.c",
            "https://feed.dialectic.co",
            "https://orbit.dialectic.com",
            "https://orbit.dialectic.com/s",
            "https://orbit.dialectic.com/sign",
            "https://orbit.dialectic.com/sign#v=1&kind=message",
            "https://orbit.dialectic.com/sign#v=1&kind=message&text=",
            "https://orbit.dialectic.com/sign/#v=1&kind=message",
        ] {
            register_endpoint(typed, Some("your Base endpoint"));
        }
        assert!(link.starts_with("https://orbit.dialectic.com/"), "{link}");
        assert!(!super::known::contains(&link));
        assert_eq!(super::known_secrets(&link), link);

        register_endpoint("https://hlf.invalid", Some("your Base endpoint"));
        register_endpoint("http://hlf.invalid:85", Some("your Base endpoint"));
        for longer in [
            "https://hlf.invalidated.example",
            "https://hlf.invalid.example",
            "https://hlf.invalid-two.example",
            "https%3A%2F%2Fhlf.invalidated.example",
            "http://hlf.invalid:8545",
        ] {
            assert_eq!(super::known_secrets(longer), longer);
        }
        for whole in [
            "https://hlf.invalid",
            "HTTPS://HLF.invalid/",
            "Saved for https://hlf.invalid.",
            "(https://hlf.invalid), then",
            "https://hlf.invalid:8545",
            "https://hlf.invalid?x=1",
            "https%3A%2F%2Fhlf.invalid%2Frpc",
            "https%253A%252F%252Fhlf.invalid",
            "https:\\/\\/hlf.invalid\\/rpc",
            "http://hlf.invalid:85/",
        ] {
            assert!(super::known::contains(whole), "{whole}");
            assert!(
                !super::known_secrets(whole)
                    .to_lowercase()
                    .contains("hlf.invalid"),
                "{whole}"
            );
        }
    }

    /// Integrity by structure: every string is scrubbed, including error text inside generic
    /// `batch`/`artifact` wrappers; pure hex is byte-identical even when a configured secret is a
    /// substring of it; big numbers keep every digit; a Safe Transaction Builder file, EIP-712
    /// typed data, or either held as JSON text, is never altered: with a secret inside, the answer
    /// is withheld with a true sentence.
    #[test]
    fn payloads_are_recognised_by_structure_and_never_altered() {
        let seg = "a9059cbb00000000000000000000000c0ffee";
        register_endpoint(&format!("https://pay.example.org/v2/{seg}"), None);
        let keyed = format!("https://pay.example.org/v2/{seg}");
        let data =
            format!("0x{seg}0000000000000000000000000000000000000000000000000000000000000001");
        let hash = format!("0x{seg}11111111111111111111111111");
        let tx_builder = format!(
            r#"{{"version": "1.0", "chainId": "8453", "meta": {{"name": "Orbit"}}, "transactions": [{{"to": "0x0000000000000000000000000000000000000002", "value": "0", "data": "{data}"}}]}}"#
        );
        let doc = format!(
            r#"{{
  "file": {tx_builder},
  "safe_tx_hash": "{hash}",
  "calldata": "{data}",
  "amount": 123456789012345678901234567890,
  "batch": {{"ok": false, "error": "Safe.nonce(): error sending request for url ({keyed})"}},
  "artifact": {{"note": "bare {seg} here"}}
}}"#
        );
        for f in [url as fn(&str) -> String, super::known_secrets] {
            let out = super::scrub_answer_text(&doc, f).expect("not withheld");
            assert!(
                out.contains(&tx_builder),
                "the batch is byte-identical: {out}"
            );
            assert!(out.contains(&format!(r#""calldata": "{data}""#)), "{out}");
            assert!(
                out.contains(&format!(r#""safe_tx_hash": "{hash}""#)),
                "{out}"
            );
            assert!(out.contains("123456789012345678901234567890"), "{out}");
            let v: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
            assert!(
                !v["batch"]["error"].as_str().unwrap().contains(seg),
                "{out}"
            );
            assert!(
                !v["artifact"]["note"].as_str().unwrap().contains(seg),
                "{out}"
            );
        }

        // Each verbatim shape that would carry the secret in text: withheld,
        // never altered, whatever key it sits under.
        let leaky_builder = serde_json::json!({
            "meta": {"description": format!("via {keyed}")},
            "transactions": [{"to": "0x0000000000000000000000000000000000000002", "value": "0", "data": "0x"}],
        });
        let leaky_typed = serde_json::json!({
            "domain": {"name": "Safe"}, "types": {}, "primaryType": "SafeTx",
            "message": {"note": format!("via {keyed}")},
        });
        for (key, payload) in [
            ("anything", leaky_builder.clone()),
            ("typed", leaky_typed),
            ("json", serde_json::Value::String(leaky_builder.to_string())),
        ] {
            let mut v = serde_json::json!({ key: payload.clone(), "note": "fine" });
            let text = v.to_string();
            let err = super::scrub_answer_text(&text, url).unwrap_err();
            assert_eq!(err, super::PayloadCarriesSecret(key.into()));
            assert!(super::scrub_strings(&mut v, url).is_err());
            assert_eq!(v[key], payload, "never altered");
            let sentence = err.sentence();
            assert!(sentence.contains("may already have run"), "{sentence}");
            assert!(
                !sentence.to_lowercase().contains("nothing was"),
                "{sentence}"
            );
            assert!(!sentence.contains(seg));
        }
        // Not a payload by structure: scrubbed like anything else.
        let mut lookalike =
            serde_json::json!({"tx_builder_json": {"note": format!("via {keyed}")}});
        assert!(super::scrub_strings(&mut lookalike, url).is_ok());
        assert!(!lookalike.to_string().contains(seg));
    }

    /// The owner page's signed texts are never rewritten: kept byte for byte when they carry no
    /// known secret (the rest of the answer is still scrubbed), and the whole answer withheld when
    /// one does. Other answers keep today's walk.
    #[test]
    fn owner_signed_texts_are_kept_or_the_answer_withheld() {
        register_endpoint("http://sgn.invalid", Some("your Base endpoint"));
        let configured = "http://sgn.invalid";
        let clean = serde_json::json!({
            "sentence": format!("via {configured}"),
            "message_to_sign": "Orbit will change the network connections: primary sgn.invalid",
            "signing_link": "https://orbit.dialectic.com/sign#v=1&kind=message&text=T3JiaXQ",
        })
        .to_string();
        let out = super::scrub_owner_answer_text(&clean, super::known_secrets).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let before: serde_json::Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(v["message_to_sign"], before["message_to_sign"], "{out}");
        assert_eq!(v["signing_link"], before["signing_link"], "{out}");
        assert!(
            !v["sentence"].as_str().unwrap().contains(configured),
            "{out}"
        );
        for key in super::OWNER_SIGNED_TEXTS {
            let leaky = serde_json::json!({
                "sentence": "fine",
                *key: format!("The new list: primary {configured}"),
            })
            .to_string();
            assert_eq!(
                super::scrub_owner_answer_text(&leaky, super::known_secrets),
                Err(super::PayloadCarriesSecret((*key).to_string())),
                "{key}"
            );
            // Elsewhere the same field is an ordinary string.
            let out = super::scrub_answer_text(&leaky, super::known_secrets).unwrap();
            assert!(!out.contains(configured), "{out}");
        }
    }

    /// The log writer scrubs each event before it reaches the sink.
    #[test]
    fn the_log_writer_scrubs_every_line() {
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buf = Buf(Arc::new(Mutex::new(Vec::new())));
        let sink = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(super::ScrubbingMakeWriter(move || sink.clone()))
            .with_ansi(false)
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(
                error =
                    "error sending request for url (https://log.example.org/v2/LogKey123456789)",
                "rpc failed"
            );
        });
        let out = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(out.contains("rpc failed"), "{out}");
        assert!(!out.contains("LogKey123456789"), "{out}");
    }

    /// The error type's own Display and the makinax conversion scrub: `Error::Rpc(format!("…{e}"))`
    /// sites and the makinax `Rpc` errors carry reqwest's full request URL.
    #[test]
    fn errors_render_without_the_endpoint() {
        let reqwest =
            "error sending request for url (https://err.example.org/v2/ErrKey1234567890ab)";
        let shown = [
            crate::Error::Rpc(format!("maxSwapLossBps: {reqwest}")).to_string(),
            crate::Error::Config(reqwest.into()).to_string(),
            crate::Error::from(makinax::ext::Error::Rpc(format!("exec: {reqwest}"))).to_string(),
            crate::Error::Internal(eyre::eyre!("{reqwest}")).to_string(),
        ];
        for text in shown {
            assert!(!text.contains("ErrKey1234567890ab"), "{text}");
            assert!(!text.contains("err.example.org"), "{text}");
        }
    }

    /// A log line keeps its line break (a line without one merges into the
    /// next).
    #[test]
    fn trailing_line_breaks_survive() {
        assert_eq!(url("plain line\n"), "plain line\n");
        assert_eq!(
            url("rpc down at https://nl.example.org/v2/NlKey1234567890ab\n"),
            "rpc down at [endpoint]\n"
        );
    }

    /// A public origin with nothing secret in it (Orbit's own catalog) is never remembered; an RPC
    /// host is.
    #[test]
    fn public_origins_are_not_secrets() {
        register_endpoint("https://feed.dialectic.com/v1/catalog", None);
        let text = "Orbit reads https://feed.dialectic.com/v1/catalog from feed.dialectic.com";
        assert_eq!(super::known_secrets(text), text);
        register_endpoint(
            "https://my-private-rpc-node.example.net/",
            Some("your Base endpoint"),
        );
        assert_eq!(
            super::known_secrets("node my-private-rpc-node.example.net"),
            "node [endpoint]"
        );
    }

    /// Every configured host that is not public or loopback is known (a self-hosted Safe service
    /// never shows); only Orbit's own origins (the signing page, the curator feed) are exempt.
    #[test]
    fn every_private_configured_host_is_known_except_orbits_own() {
        let config = serde_json::json!({
            "safe_service": {"url": "https://safe-svc.corp-internal.example/api"},
            "packages": {"catalog_url": "https://feed.dialectic.com/v1/catalog"},
            "signing": crate::signing_page::SIGNING_PAGE_URL,
        });
        super::known::register_value(&config, &mut Vec::new());
        assert_eq!(
            super::known_secrets("queued at safe-svc.corp-internal.example"),
            "queued at [endpoint]"
        );
        let own = "feed.dialectic.com and orbit.dialectic.com/sign";
        assert_eq!(super::known_secrets(own), own);
    }

    /// The owner page says it plainly, with no tool names, code or field names, and nothing that
    /// would be false after a send.
    #[test]
    fn the_owner_page_gets_a_plain_withheld_sentence() {
        let p = super::PayloadCarriesSecret("json".into());
        let owner = p.owner_sentence();
        assert!(owner.contains("Safe app"), "{owner}");
        for technical in [
            "`",
            "json",
            "list_operations",
            "get_",
            "payload",
            "endpoint",
        ] {
            assert!(!owner.contains(technical), "{owner}");
        }
        assert_ne!(owner, p.sentence());
    }

    /// A multi-line message keeps its line breaks when several lines reach one scrub: whitespace is
    /// kept exactly.
    #[test]
    fn whitespace_is_kept_exactly() {
        let text = "nothing was stored.\n\nType it at the prompt,\tor  pipe it in.\n";
        assert_eq!(url(text), text);
        assert_eq!(super::scrub(text), text);
    }
}

#[cfg(test)]
mod shown_origin_tests {
    use super::{known_secrets, no_urls, scrub, url};

    const HOST: &str = "billing.orbit-shown-a.example";

    fn configured() -> String {
        let mut settings: crate::settings::Settings = toml::from_str("").unwrap();
        settings.packages.billing_url = Some(format!("https://{HOST}"));
        super::register_settings(&settings);
        format!("https://{HOST}/c/Tok_en-123")
    }

    /// A link at the configured billing origin reaches the person whole, through every scrub.
    #[test]
    fn a_link_at_the_billing_origin_is_kept_whole() {
        let link = configured();
        for text in [
            link.clone(),
            format!("Open this link on your phone or computer to finish your details: {link}"),
            format!("({link})."),
            format!("{{\"link_url\": \"{link}\"}}"),
            format!(
                "{{\"link_url\":\"https://{HOST}/c/Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4\"}}"
            ),
            format!("{link}/submit"),
            format!("{{\"submit_url\":\"{link}/submit\"}}"),
        ] {
            for (name, f) in [
                ("url", url as fn(&str) -> String),
                ("scrub", scrub),
                ("known_secrets", known_secrets),
                ("no_urls", no_urls),
            ] {
                assert_eq!(f(&text), text, "{name}");
            }
        }
    }

    /// Only the exact origin and the exact link shape count: another scheme, port, host or a user
    /// name, a query, a fragment, another path or a token with other characters is scrubbed as
    /// before, and so is the host named on its own.
    #[test]
    fn anything_but_the_exact_origin_is_still_scrubbed() {
        configured();
        for bad in [
            format!("https://{HOST}.evil.example/c/tok"),
            format!("http://{HOST}/c/tok"),
            format!("https://user:pass@{HOST}/c/tok"),
            format!("https://{HOST}@evil.example/c/tok"),
            format!("https://{HOST}:8443/c/tok"),
            format!("wss://{HOST}/c/tok"),
            format!("https://{HOST}/c/tok?next=https://rpc.example/v1/KEY"),
            format!("https://{HOST}/c/tok?x=1"),
            format!("https://{HOST}/c/tok#frag"),
            format!("https://{HOST}/c/tok/"),
            format!("https://{HOST}/c/tok/other"),
            format!("https://{HOST}/c/tok/submit/more"),
            format!("https://{HOST}/c/"),
            format!("https://{HOST}/c/to.k"),
            format!("https://{HOST}/c/to~k"),
            format!("https://{HOST}/c/to=k"),
            format!("https://{HOST}/c/{}", "a".repeat(257)),
            format!("https://{HOST}/other/path"),
            format!("https://{HOST}/v1/checkout/link"),
            format!("https://{HOST}/"),
            format!("https://{HOST}"),
            format!("https://{HOST}/c/%2e%2e/tok"),
            format!("https://{HOST}\\@evil.example/"),
            format!("{HOST}/c/tok"),
            format!("billing is at {HOST}"),
        ] {
            for (name, f) in [
                ("url", url as fn(&str) -> String),
                ("known_secrets", known_secrets),
                ("no_urls", no_urls),
            ] {
                let out = f(&bad);
                assert!(!out.contains(HOST), "{name}: {bad} -> {out}");
            }
            let out = url(&bad);
            assert!(
                !out.contains("evil") && !out.contains("KEY"),
                "{bad} -> {out}"
            );
        }
    }

    /// An unrelated endpoint in the same text is scrubbed while the billing link stays.
    #[test]
    fn other_endpoints_beside_the_link_are_scrubbed() {
        let link = configured();
        super::register_endpoint(
            "https://rpc.orbit-shown-node.example/v2/abcdefKEY0123456789",
            Some("your Base endpoint"),
        );
        let text = format!(
            "{link} failed via https://rpc.orbit-shown-node.example/v2/abcdefKEY0123456789 and https://other.example/x"
        );
        let out = url(&text);
        assert!(out.starts_with(&link), "{out}");
        assert!(
            !out.contains("orbit-shown-node") && !out.contains("abcdefKEY"),
            "{out}"
        );
        assert!(!out.contains("other.example"), "{out}");
        let out = known_secrets(&text);
        assert!(out.starts_with(&link), "{out}");
        assert!(
            !out.contains("orbit-shown-node") && !out.contains("abcdefKEY"),
            "{out}"
        );
        // A known secret riding on the billing origin still goes.
        let ridden = format!("https://{HOST}/c/abcdefKEY0123456789");
        assert!(!known_secrets(&ridden).contains("abcdefKEY"));
    }

    /// The built-in billing address is shown on an install that uses it; its look-alikes get
    /// nothing.
    // The built-in billing address is a normal build's; a test build has none.
    #[cfg(not(feature = "acceptance-fixtures"))]
    #[test]
    fn the_built_in_billing_origin_is_shown() {
        let mut settings: crate::settings::Settings = toml::from_str("").unwrap();
        settings.packages.catalog_url = Some("https://feed.dialectic.com/v1/catalog".to_string());
        assert_eq!(
            settings.packages.billing_url(),
            Some(crate::settings::DEFAULT_BILLING_URL)
        );
        super::register_settings(&settings);
        let link = format!(
            "{}/c/Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4",
            crate::settings::DEFAULT_BILLING_URL
        );
        assert_eq!(url(&link), link);
        assert_eq!(no_urls(&link), link);
        assert_eq!(known_secrets(&link), link);
        for bad in [
            "https://billing.dialectic.com.evil.example/c/abc",
            "http://billing.dialectic.com/c/abc",
            "https://x:y@billing.dialectic.com/c/abc",
            "https://billing.dialectic.com:444/c/abc",
        ] {
            assert_eq!(url(bad), super::ENDPOINT, "{bad}");
        }
    }

    /// A billing address that could not be used (plain http to a public host) shows nothing.
    #[test]
    fn an_unusable_billing_address_is_never_shown() {
        super::register_shown_origin("http://billing.orbit-shown-b.example");
        let link = "http://billing.orbit-shown-b.example/c/tok";
        assert_eq!(url(link), super::ENDPOINT);
    }
}

#[cfg(test)]
mod residence_link_tests {
    use super::{known_secrets, no_urls, scrub, url};

    const LINK: &str = "https://feed.dialectic.com/residence/rt_ABC234xyz";

    /// The live configuration: the curator feed and catalog at their built-in addresses.
    fn live_settings() {
        let mut settings: crate::settings::Settings = toml::from_str("").unwrap();
        settings.packages.catalog_url = Some("https://feed.dialectic.com/v1/catalog".to_string());
        super::register_settings(&settings);
    }

    /// The owner's residence link reaches the owner whole through every scrub, alone, in the
    /// approved sentence, in prose and inside JSON.
    #[test]
    fn the_residence_link_is_kept_whole() {
        live_settings();
        for text in [
            LINK.to_string(),
            crate::residence::owner_words(LINK),
            format!("({LINK})."),
            format!("{{\"link\":\"{LINK}\"}}"),
            // The longest link Orbit relays: 128 characters after `/residence/`.
            format!(
                "https://feed.dialectic.com/residence/rt_{}",
                "A".repeat(125)
            ),
        ] {
            for (name, f) in [
                ("url", url as fn(&str) -> String),
                ("scrub", scrub),
                ("known_secrets", known_secrets),
                ("no_urls", no_urls),
            ] {
                assert_eq!(f(&text), text, "{name}");
            }
        }
    }

    /// Only that exact page with a well-formed ticket is kept: another host, scheme, port, user
    /// name, path, prefix, a query, a fragment or a ticket with other characters is scrubbed as
    /// before.
    #[test]
    fn a_lookalike_residence_link_is_still_scrubbed() {
        live_settings();
        for bad in [
            "https://feed.dialectic.com.evil.example/residence/rt_ABC234".to_string(),
            "https://evil.example/residence/rt_ABC234".to_string(),
            "https://evil.example/feed.dialectic.com/residence/rt_ABC234".to_string(),
            "http://feed.dialectic.com/residence/rt_ABC234".to_string(),
            "wss://feed.dialectic.com/residence/rt_ABC234".to_string(),
            "https://feed.dialectic.com:444/residence/rt_ABC234".to_string(),
            "https://user@feed.dialectic.com/residence/rt_ABC234".to_string(),
            "https://user:pw@feed.dialectic.com/residence/rt_ABC234".to_string(),
            "https://feed.dialectic.com@evil.example/residence/rt_ABC234".to_string(),
            "https://FEED.dialectic.com/residence/rt_ABC234".to_string(),
            "https://feed.dialectic.com/residence/rt_ABC234/more".to_string(),
            "https://feed.dialectic.com/residence/rt_ABC234/".to_string(),
            "https://feed.dialectic.com/residence/rt_ABC234?next=https://evil.example".to_string(),
            "https://feed.dialectic.com/residence/rt_ABC234?x=1".to_string(),
            "https://feed.dialectic.com/residence/rt_ABC234#frag".to_string(),
            "https://feed.dialectic.com/residences/rt_ABC234".to_string(),
            "https://feed.dialectic.com/r/rt_ABC234".to_string(),
            "https://feed.dialectic.com/v1/residence/rt_ABC234".to_string(),
            "https://feed.dialectic.com/residence/../sign/rt_ABC234".to_string(),
            "https://feed.dialectic.com/residence/%2e%2e/rt_ABC234".to_string(),
            "javascript:https://feed.dialectic.com/residence/rt_ABC234".to_string(),
            "https://feed.dialectic.com/residence/".to_string(),
            "https://feed.dialectic.com/residence/rt_".to_string(),
            "https://feed.dialectic.com/residence/ABC234".to_string(),
            "https://feed.dialectic.com/residence/xt_ABC234".to_string(),
            "https://feed.dialectic.com/residence/rt_ab.c".to_string(),
            "https://feed.dialectic.com/residence/rt_ab~c".to_string(),
            "https://feed.dialectic.com/residence/rt_ab=c".to_string(),
            "https://feed.dialectic.com/residence/rt_ab%2Fc".to_string(),
            "https://feed.dialectic.com/residence/rt_ab-c".to_string(),
            "https://feed.dialectic.com/residence/rt_ab_c".to_string(),
            format!(
                "https://feed.dialectic.com/residence/rt_{}",
                "a".repeat(126)
            ),
            "feed.dialectic.com/residence/rt_ABC234".to_string(),
        ] {
            for (name, f) in [("url", url as fn(&str) -> String), ("no_urls", no_urls)] {
                let out = f(&bad);
                assert_ne!(out, bad, "{name}: kept {bad}");
                assert!(
                    !out.contains("/residence/") && !out.contains("evil"),
                    "{name}: {bad} -> {out}"
                );
            }
        }
    }

    /// An unrelated endpoint beside the link is scrubbed while the link stays.
    #[test]
    fn other_endpoints_beside_the_residence_link_are_scrubbed() {
        live_settings();
        super::register_endpoint(
            "https://rpc.orbit-residence-node.example/v2/abcdefKEY0123456789",
            Some("your Base endpoint"),
        );
        let text = format!(
            "{LINK} via https://rpc.orbit-residence-node.example/v2/abcdefKEY0123456789 and https://other.example/x"
        );
        let out = url(&text);
        assert!(out.starts_with(LINK), "{out}");
        assert!(
            !out.contains("orbit-residence-node")
                && !out.contains("abcdefKEY")
                && !out.contains("other.example"),
            "{out}"
        );
        // A known secret riding on the residence page still goes.
        let ridden = "https://feed.dialectic.com/residence/rt_abcdefKEY0123456789";
        assert!(!known_secrets(ridden).contains("abcdefKEY"));
        assert!(!url(ridden).contains("abcdefKEY"));
    }
}
