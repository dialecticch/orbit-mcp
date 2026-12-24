//! Internal prompt numbers must not ship in product strings. Guarded on the built binary rather
//! than a source grep, because the binary is what the agent reads.

/// One name, one binary: `orbit-mcp` is both what a person types and what an MCP host launches.
/// Neither retired name may be offered as a command: scanned on the built binary, a retired name
/// followed by a single space and a real subcommand word is an instruction to type it.
#[test]
fn no_shipped_copy_tells_a_person_to_type_a_retired_name() {
    const SUBCOMMANDS: &[&str] = &[
        "init",
        "onboard",
        "discover-module",
        "keystore-create",
        "owner-url",
        "owner-serve",
        "quick-setup",
        "register-api-key",
        "recovery-export",
        "self-update",
        "support-bundle",
        "doctor",
        "call",
        "help",
        "verify_setup",
    ];
    // Built by concatenation so this file does not itself spell the names
    // it forbids next to a subcommand.
    let retired = [concat!("makina", "x"), concat!("makina", "x-mcp")];
    let bytes = std::fs::read(env!("CARGO_BIN_EXE_orbit-mcp")).unwrap();
    let hits = retired_commands(&bytes, &retired, SUBCOMMANDS);
    assert!(
        hits.is_empty(),
        "shipped copy tells a person to type a retired command name:\n  {}",
        hits.join("\n  ")
    );
}

/// Every `<name> <subcommand>` in `bytes`, with the text around it. One pass over the binary: a
/// pass per name and subcommand took minutes in a debug build.
fn retired_commands(bytes: &[u8], names: &[&str], subcommands: &[&str]) -> Vec<String> {
    let needles: Vec<String> = names
        .iter()
        .flat_map(|name| subcommands.iter().map(move |sub| format!("{name} {sub}")))
        .collect();
    let mut starts = [false; 256];
    for needle in &needles {
        starts[usize::from(needle.as_bytes()[0])] = true;
    }
    let mut hits = Vec::new();
    for (at, b) in bytes.iter().enumerate() {
        if !starts[usize::from(*b)] {
            continue;
        }
        for needle in &needles {
            if bytes[at..].starts_with(needle.as_bytes()) {
                let ctx = &bytes[at.saturating_sub(30)..(at + needle.len() + 20).min(bytes.len())];
                hits.push(String::from_utf8_lossy(ctx).into_owned());
            }
        }
    }
    hits
}

/// Positive control: every retired name with every subcommand is found, at the start, in the
/// middle and at the end of the bytes, and nothing else is.
#[test]
fn the_retired_name_scan_finds_every_name_and_subcommand() {
    let names = [concat!("makina", "x"), concat!("makina", "x-mcp")];
    let subs = ["init", "doctor", "call"];
    for name in names {
        for sub in subs {
            let hit = format!("{name} {sub}");
            for text in [
                hit.clone(),
                format!("\0\u{e9}run {hit} now\0"),
                format!("m{hit}"),
            ] {
                let found = retired_commands(text.as_bytes(), &names, &subs);
                assert_eq!(found.len(), 1, "{text:?}: {found:?}");
                assert!(found[0].contains(&hit), "{text:?}: {found:?}");
            }
            let twice = format!("{hit}{hit}");
            assert_eq!(retired_commands(twice.as_bytes(), &names, &subs).len(), 2);
        }
        for text in [
            name.to_string(),
            format!("{name}  init"),
            format!("{name}_init"),
            format!("{name} other"),
        ] {
            assert!(
                retired_commands(text.as_bytes(), &names, &subs).is_empty(),
                "{text:?}"
            );
        }
    }
}

/// `AX-` at `i` starts an internal reference: digits, then the end of the
/// run, whitespace or prose punctuation. A digit followed by a symbol such
/// as `$` or `#` is machine code that happens to be printable (a renamed
/// binary produced `AX-5$#!A`), not a reference anyone wrote.
fn ax_ref_at(s: &str, i: usize) -> bool {
    let rest = &s.as_bytes()[i + 3..];
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0
        && rest
            .get(digits)
            .is_none_or(|b| b.is_ascii_whitespace() || b")],.;:/'\"".contains(b))
}

/// The byte range of a 64-bit Mach-O binary's code signature, if any.
///
/// The ad-hoc signature is mostly SHA-256 page hashes, random bytes whose printable runs can spell
/// `cc-2` by chance, so the scan skips that range. Only a range that is the code signature is
/// skipped: it must sit inside `__LINKEDIT` and end at the end of the file; anything else fails.
fn macho_code_signature(bytes: &[u8]) -> Option<std::ops::Range<usize>> {
    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const LC_SEGMENT_64: u32 = 0x19;
    const LC_CODE_SIGNATURE: u32 = 0x1d;
    let u32_at = |o: usize| -> Option<u32> {
        Some(u32::from_le_bytes(bytes.get(o..o + 4)?.try_into().ok()?))
    };
    let u64_at = |o: usize| -> Option<u64> {
        Some(u64::from_le_bytes(bytes.get(o..o + 8)?.try_into().ok()?))
    };
    if u32_at(0)? != MH_MAGIC_64 {
        return None;
    }
    let ncmds = u32_at(16)? as usize;
    let mut at = 32;
    let mut linkedit: Option<std::ops::Range<usize>> = None;
    let mut signature: Option<std::ops::Range<usize>> = None;
    for _ in 0..ncmds {
        let (cmd, size) = (u32_at(at)?, u32_at(at + 4)? as usize);
        if cmd == LC_SEGMENT_64 && bytes.get(at + 8..at + 24)?.starts_with(b"__LINKEDIT\0") {
            let (off, len) = (u64_at(at + 40)? as usize, u64_at(at + 48)? as usize);
            linkedit = Some(off..off.checked_add(len)?);
        }
        if cmd == LC_CODE_SIGNATURE {
            let (off, len) = (u32_at(at + 8)? as usize, u32_at(at + 12)? as usize);
            signature = Some(off..off.checked_add(len)?);
        }
        at = at.checked_add(size.max(8))?;
    }
    let signature = signature?;
    let linkedit = linkedit.expect("a signed Mach-O binary has a __LINKEDIT segment");
    assert!(
        linkedit.start <= signature.start && signature.end <= linkedit.end,
        "the code signature {signature:?} is not inside __LINKEDIT {linkedit:?}"
    );
    assert_eq!(
        signature.end,
        bytes.len(),
        "the code signature must end at the end of the file"
    );
    Some(signature)
}

#[test]
fn no_internal_prompt_numbers_in_shipped_binaries() {
    // The watchdog binary only exists in the write build (required-features).
    #[cfg(feature = "write")]
    let bins = [
        env!("CARGO_BIN_EXE_orbit-mcp"),
        env!("CARGO_BIN_EXE_orbit-watchdog"),
    ];
    #[cfg(not(feature = "write"))]
    let bins = [env!("CARGO_BIN_EXE_orbit-mcp")];
    // The general pattern: scans printable string runs (≥6 chars) so a chance byte collision in
    // code cannot false-positive, and matches the whole internal-reference family. Rust `//`
    // comments do not reach the binary, but anything inside an embedded asset does (e.g.
    // `src/owner/proposed_mandate.html`, embedded whole).
    let is_internal_ref = |s: &str| {
        // A checkout path is not a product string: debug binaries embed source-file paths, and
        // nothing the product says carries a filesystem path with `/worktrees/` in it, so such a
        // run is the compiler's and skipped.
        if s.contains("/worktrees/") {
            return false;
        }
        for (i, _) in s.match_indices("cc-") {
            // Word boundary: `gcc-13` (Linux runners embed COMPILER=gcc-13.x
            // build metadata) is not a prompt reference. `cc-` must not be
            // preceded by an alphanumeric.
            let preceded = i > 0 && s.as_bytes()[i - 1].is_ascii_alphanumeric();
            if !preceded && s.as_bytes().get(i + 3).is_some_and(u8::is_ascii_digit) {
                return true;
            }
        }
        for (i, _) in s.match_indices("AX-") {
            if ax_ref_at(s, i) {
                return true;
            }
        }
        for (i, _) in s.match_indices("Finding #") {
            if s.as_bytes().get(i + 9).is_some_and(u8::is_ascii_digit) {
                return true;
            }
        }
        // The retired product name `makina-lite` must not appear in shipped prose in any form.
        if s.contains("makina-lite") {
            return true;
        }
        false
    };
    for bin in bins {
        let mut bytes = std::fs::read(bin).unwrap();
        if let Some(signature) = macho_code_signature(&bytes) {
            bytes[signature].fill(0);
        }
        let mut hits: Vec<String> = Vec::new();
        let mut run: Vec<u8> = Vec::new();
        for &b in bytes.iter().chain(std::iter::once(&0u8)) {
            if (0x20..=0x7e).contains(&b) {
                run.push(b);
            } else {
                if run.len() >= 6
                    && let Ok(s) = std::str::from_utf8(&run)
                    && is_internal_ref(s)
                {
                    hits.push(s.chars().take(120).collect());
                }
                run.clear();
            }
        }
        assert!(
            hits.is_empty(),
            "{bin}: the shipped binary carries internal prompt references (cc-NN / AX-NN / Finding #NN) in {} string(s) — reword the source strings to explain the code, not the history:\n  {}",
            hits.len(),
            hits.join("\n  ")
        );
    }
}

/// Positive control: the scanner recognizes the reference family it guards against.
#[test]
fn the_internal_ref_scanner_recognizes_the_family() {
    // Mirror of the closure above (kept tiny; the real check is the binary
    // scan). Asserts the pattern boundaries: digit required after the prefix.
    let m = |s: &str| {
        if s.contains("/worktrees/") {
            return false;
        }
        s.match_indices("cc-").any(|(i, _)| {
            !(i > 0 && s.as_bytes()[i - 1].is_ascii_alphanumeric())
                && s.as_bytes().get(i + 3).is_some_and(u8::is_ascii_digit)
        }) || s.match_indices("AX-").any(|(i, _)| ax_ref_at(s, i))
            || s.match_indices("Finding #")
                .any(|(i, _)| s.as_bytes().get(i + 9).is_some_and(u8::is_ascii_digit))
            || s.contains("makina-lite")
    };
    assert!(m("fixed in cc-115 earlier"));
    assert!(m("per AX-12"));
    assert!(m("see Finding #31 for detail"));
    assert!(!m("0xcc-suffix"), "cc- with no digit is not a reference");
    assert!(
        !m("COMPILER=gcc-13.3.0"),
        "gcc-13 is build metadata, not a prompt reference"
    );
    assert!(
        m("makina-lite GLOBAL mandate activation"),
        "the retired product name in shipped prose must trip the guard"
    );
    assert!(
        m("legacy makina-lite-mcp path honored"),
        "the pre-rebrand path name is no longer a legitimate exception — every \
         mention of it has been paraphrased out of shipped prose, so this must \
         trip like any other makina-lite occurrence"
    );
    assert!(!m("MAX-VALUE"), "AX- with no digit is not a reference");
    assert!(m("(AX-03)"), "a reference in parentheses still trips");
    assert!(
        !m("AX-5$#!A"),
        "printable machine code is not a reference: digits must end in prose"
    );
    assert!(
        !m("/Users/x/repo/.claude/worktrees/cc-177-owner-console/src/main.rs"),
        "a checkout PATH embedded by the compiler is not a product string"
    );
    assert!(
        m("configured in cc-177 — see the console"),
        "the same reference in prose (no /worktrees/ path) still trips"
    );
    assert!(!m("erc20 CCIP bcc-x"));
}
