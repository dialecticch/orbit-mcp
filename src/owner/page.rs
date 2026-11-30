//! Owner page SPA (RainbowKit + wagmi): signature ceremonies and the
//! console. Source in `src/owner/web/`; one inlined `dist/index.html`
//! is embedded at compile time. The page loads without the bearer token;
//! the SPA sends `?token=` as `Authorization` on `/api`.

pub const PAGE: &str = include_str!("web/dist/index.html");

/// Where the page's script is served, so the page carries no inline script
/// and its Content-Security-Policy can say `script-src 'self'`.
pub const SCRIPT_ROUTE: &str = "/assets/owner.js";

/// The built page split at serve time: the HTML with its one inlined module
/// script replaced by `<script type="module" src=SCRIPT_ROUTE>`, and that
/// script's text. The build stays one file; the browser runs no inline code.
pub fn split() -> &'static (String, String) {
    static SPLIT: std::sync::OnceLock<(String, String)> = std::sync::OnceLock::new();
    SPLIT.get_or_init(|| split_page(PAGE))
}

pub fn split_page(page: &str) -> (String, String) {
    const OPEN: &str = "<script type=\"module\" crossorigin>";
    let Some(start) = page.find(OPEN) else {
        return (page.to_string(), String::new());
    };
    let body_start = start + OPEN.len();
    let Some(len) = page[body_start..].rfind("</script>") else {
        return (page.to_string(), String::new());
    };
    let script = page[body_start..body_start + len].to_string();
    let html = format!(
        "{}<script type=\"module\" src=\"{SCRIPT_ROUTE}\"></script>{}",
        &page[..start],
        &page[body_start + len + "</script>".len()..]
    );
    (html, script)
}

/// The owner page's Content-Security-Policy. `connect-src` adds the billing
/// service's origin (the browser submits checkout details straight to it)
/// and, only when the owner configured a WalletConnect project id, the
/// WalletConnect relay and its verify frame and wallet images.
pub fn csp(billing_url: Option<&str>, walletconnect: bool) -> String {
    let billing = billing_url
        .and_then(|u| reqwest::Url::parse(u.trim()).ok())
        .map(|u| u.origin().ascii_serialization())
        .filter(|o| o != "null");
    let mut connect = vec!["'self'".to_string()];
    connect.extend(billing);
    let (mut img, mut frame) = (vec!["'self'", "data:"], vec!["'self'", "blob:"]);
    if walletconnect {
        connect.extend(
            [
                "wss://relay.walletconnect.org",
                "https://*.walletconnect.org",
                "https://*.walletconnect.com",
                "https://api.web3modal.org",
            ]
            .map(String::from),
        );
        img.push("https://api.web3modal.org");
        frame.extend([
            "https://verify.walletconnect.org",
            "https://verify.walletconnect.com",
        ]);
    }
    format!(
        "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src {}; \
         font-src 'self' data:; frame-src {}; connect-src {}; frame-ancestors 'none'; \
         base-uri 'none'; object-src 'none'",
        img.join(" "),
        frame.join(" "),
        connect.join(" ")
    )
}

/// the fixed, tokenless signing page (`/proposed_mandate`).
/// Hand-written single file, NOT part of the Vite build: it must stay
/// auditable at a glance, carry no secret, and reach only the tokenless
/// surface (`/api/proposed_mandate` + the signature-gated approve).
pub const MANDATE_PAGE: &str = include_str!("proposed_mandate.html");

/// The signing page's Content-Security-Policy, the owner page's shape. The page
/// is one hand-written file with one inline script, so that script is allowed
/// by its SHA-256 (computed from the embedded page, so it cannot drift) and no
/// other script runs; it talks only to this origin and cannot be framed.
pub fn mandate_csp() -> &'static str {
    static CSP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CSP.get_or_init(|| mandate_csp_for(MANDATE_PAGE))
}

pub fn mandate_csp_for(page: &str) -> String {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    // Every inline script, each by the hash of exactly its text; none found
    // means no script may run.
    let mut scripts = Vec::new();
    let mut rest = page;
    while let Some(open) = rest.find("<script>") {
        let body = &rest[open + "<script>".len()..];
        let Some(end) = body.find("</script>") else {
            break;
        };
        scripts.push(format!(
            "'sha256-{}'",
            base64::engine::general_purpose::STANDARD.encode(Sha256::digest(&body[..end]))
        ));
        rest = &body[end..];
    }
    if scripts.is_empty() {
        scripts.push("'none'".into());
    }
    format!(
        "default-src 'self'; script-src {}; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
         connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; object-src 'none'",
        scripts.join(" ")
    )
}
