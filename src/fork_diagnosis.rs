//! The real reason a fork simulation could not start, in plain words,
//! with only remedies that take effect. Classification reads the error text
//! makinax/alloy produce; it never changes what was or was not verified.

/// The stock anvil version the Linux release bundles and CI tests with.
pub const TESTED_ANVIL_TAG: &str = "v1.8.5";

/// The write build's operability text before any probe outcome is known. It
/// can never name the read-only build.
pub const NOT_PROBED_WRITE: &str = "NOT TESTED — the fork probe did not complete, so no \
     position's operability was checked. This is a skipped check, not a passed one; compose \
     again before you sign.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ForkCause {
    RateLimited,
    EndpointRefused,
    SimulatorMissing,
    TimedOut,
    Other,
}

/// "429" as its own number: no ASCII letter or digit touches it, so a port,
/// a block number or a hex fragment that merely contains it does not count.
pub(crate) fn has_429_token(r: &str) -> bool {
    let b = r.as_bytes();
    r.match_indices("429").any(|(i, _)| {
        let before = i == 0 || !b[i - 1].is_ascii_alphanumeric();
        let after = i + 3 >= b.len() || !b[i + 3].is_ascii_alphanumeric();
        before && after
    })
}

/// `simulator_found`: whether the backend binary for this chain resolved on
/// disk. alloy's spawn error always asks "is the node binary installed?",
/// which is a missing binary only when none was found.
pub fn classify(reason: &str, simulator_found: bool) -> ForkCause {
    let r = reason.to_ascii_lowercase();
    if has_429_token(&r)
        || r.contains("too many requests")
        || r.contains("rate limit")
        || r.contains("request limit")
        || r.contains("compute units")
    {
        ForkCause::RateLimited
    } else if r.contains("binary-resolution")
        || (!simulator_found
            && (r.contains("is the node binary installed")
                || r.contains("not found")
                || r.contains("does not exist")))
    {
        ForkCause::SimulatorMissing
    } else if r.contains("failed to create genesis") {
        ForkCause::EndpointRefused
    } else if r.contains("timed out")
        || r.contains("timeout")
        || r.contains("did not finish within")
        || r.contains("did not start within")
    {
        ForkCause::TimedOut
    } else {
        ForkCause::Other
    }
}

pub fn plain_cause(cause: ForkCause, chain: &str) -> String {
    match cause {
        ForkCause::RateLimited => format!(
            "the network endpoint for {chain} refused the simulator's start-up reads because of \
             a rate limit; a private or paid endpoint for {chain} avoids this"
        ),
        ForkCause::EndpointRefused => format!(
            "the simulator for {chain} could not read the starting state from the network \
             endpoint"
        ),
        ForkCause::SimulatorMissing => {
            format!("the simulator for {chain} isn't installed on this computer")
        }
        ForkCause::TimedOut => format!("the simulator for {chain} did not start in time"),
        ForkCause::Other => format!("the simulator for {chain} was not available"),
    }
}

pub fn operability_unavailable(reason: &str, chain: &str, simulator_found: bool) -> String {
    format!(
        "NOT TESTED — simulation is unavailable on this computer ({}). No position's \
         operability was checked. This is a skipped check, not a passed one; compose again once \
         it is available.",
        plain_cause(classify(reason, simulator_found), chain)
    )
}

/// The `compose_root` verdict when applying the batch on the fork failed for
/// infrastructure reasons: the plain cause only, never the raw reason (which
/// can carry an endpoint URL with a key).
pub fn infra_verdict(reason: &str, chain: &str, simulator_found: bool) -> String {
    format!(
        "NOT verified (simulation unavailable: {}) — the root was not proven; verify after \
         signing",
        plain_cause(classify(reason, simulator_found), chain)
    )
}

/// `health_check`'s `fork_readiness`, plus `cause`/`cause_note` on a failure.
pub fn readiness_view(
    mut readiness: serde_json::Value,
    chain: &str,
    simulator_found: bool,
) -> serde_json::Value {
    let failed = readiness["status"] == "fail";
    // The raw error can name the fork source endpoint; only
    // its scheme and host ever leave (the one redactor).
    if let Some(err) = readiness["error"].as_str().map(str::to_string) {
        readiness["error"] = serde_json::json!(crate::redact::url(&err));
    }
    if failed && let Some(err) = readiness["error"].as_str().map(str::to_string) {
        let cause = classify(&err, simulator_found);
        readiness["cause"] = serde_json::json!(cause);
        readiness["cause_note"] = serde_json::json!(plain_cause(cause, chain));
    }
    readiness
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A keyed fork source in the readiness error keeps only
    /// its scheme and host.
    #[test]
    fn the_readiness_error_never_carries_a_keyed_endpoint() {
        for (raw, secret) in [
            (
                "fork source: https://x.quiknode.example/SECRETPATH/ failed",
                "SECRETPATH",
            ),
            (
                "fork source: https://mainnet.infura.io/v3/INFURAKEY failed",
                "INFURAKEY",
            ),
            (
                "fork source: https://eth.g.alchemy.com/v2/ALCHEMYKEY failed",
                "ALCHEMYKEY",
            ),
            (
                "fork source: https://rpc.example/?apikey=QUERYKEY failed",
                "QUERYKEY",
            ),
            (
                "fork source: https://user:PASSWORD@rpc.example/ failed",
                "PASSWORD",
            ),
        ] {
            let view = readiness_view(
                serde_json::json!({"status": "fail", "error": raw}),
                "mainnet",
                false,
            );
            let text = view.to_string();
            assert!(!text.contains(secret), "{text}");
        }
    }

    #[test]
    fn a_rate_limit_is_named_even_when_the_spawn_hint_blames_the_binary() {
        // A debug-package shape: alloy's generic spawn hint, with a
        // 429 during genesis underneath, and anvil present on disk.
        let raw = "fork backend failed for chain `mainnet` during spawn: timed out waiting \
                   for node to spawn; is the node binary installed? failed to create genesis: \
                   HTTP error 429 Too Many Requests";
        assert_eq!(classify(raw, true), ForkCause::RateLimited);
        let text = plain_cause(ForkCause::RateLimited, "mainnet");
        assert!(text.contains("rate limit"), "{text}");
        assert!(
            !text.contains("timeout_ms"),
            "never suggest a setting that has no effect: {text}"
        );
    }

    #[test]
    fn the_spawn_hint_alone_does_not_claim_a_missing_binary_when_one_was_found() {
        let raw = "timed out waiting for node to spawn; is the node binary installed?";
        assert_eq!(classify(raw, true), ForkCause::TimedOut);
        assert_eq!(classify(raw, false), ForkCause::SimulatorMissing);
        assert_eq!(
            classify("failed to create genesis: connection reset", true),
            ForkCause::EndpointRefused
        );
        assert_eq!(
            classify(
                "fork backend failed for chain `*` during binary-resolution (fork source: -): anvil not found on $PATH",
                true
            ),
            ForkCause::SimulatorMissing
        );
        assert_eq!(classify("something else entirely", true), ForkCause::Other);
    }

    #[test]
    fn unavailable_operability_never_names_the_read_only_build_and_never_reads_as_a_pass() {
        let t = operability_unavailable("anvil not found on $PATH", "mainnet", false);
        assert!(!t.contains("READ-ONLY"), "{t}");
        assert!(
            t.contains("NOT TESTED") && t.contains("not a passed one"),
            "{t}"
        );
        assert!(t.contains("isn't installed"), "{t}");
        assert!(!t.contains("http"), "no URL or path in the cause: {t}");
        assert!(!NOT_PROBED_WRITE.contains("READ-ONLY"));
    }

    #[test]
    fn a_number_containing_429_is_not_a_rate_limit() {
        for raw in [
            "failed to create genesis: connect to 127.0.0.1:34290 refused",
            "failed to create genesis: block 4290001 not found",
            "failed to create genesis: 0xabc4294def",
        ] {
            assert_eq!(classify(raw, true), ForkCause::EndpointRefused, "{raw}");
        }
        for raw in [
            "server returned status 429",
            "error code 429: exceeded its compute units per second capacity",
            "response status: 429",
            "code: 429",
            "-32007 daily request limit reached",
            "capacity of compute units exceeded",
        ] {
            assert_eq!(classify(raw, true), ForkCause::RateLimited, "{raw}");
        }
    }

    #[test]
    fn the_infra_verdict_never_carries_an_endpoint_or_key() {
        let raw = "failed to create genesis: error sending request for url \
                   (https://eth-mainnet.example.invalid/v2/SECRETKEY123/)";
        let v = infra_verdict(raw, "mainnet", true);
        for bad in ["http", "SECRETKEY", "://", "invalid"] {
            assert!(!v.contains(bad), "{bad}: {v}");
        }
        assert!(v.starts_with("NOT verified"), "{v}");
    }

    #[test]
    fn the_readiness_view_adds_a_cause_only_to_a_failure() {
        let fail = serde_json::json!({"status":"fail","error":"HTTP error 429","cached":false});
        let v = readiness_view(fail, "base", true);
        assert_eq!(v["cause"], "rate_limited");
        assert!(v["cause_note"].as_str().unwrap().contains("base"));
        let pass = serde_json::json!({"status":"pass","cached":true});
        let v = readiness_view(pass, "base", true);
        assert!(v.get("cause").is_none());
    }

    #[test]
    fn the_tested_anvil_tag_is_the_bundled_pin() {
        let env = include_str!("../packaging/stock-anvil.env");
        assert!(
            env.lines()
                .any(|l| l == format!("STOCK_ANVIL_TAG={TESTED_ANVIL_TAG}")),
            "the install command must name the version Orbit bundles and tests"
        );
    }
}
