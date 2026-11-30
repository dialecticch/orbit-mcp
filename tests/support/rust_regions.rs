//! Where the test items of a Rust source are, for the guards that must tell
//! product code from test code: `tests/brand_guard.rs` and the key-sending
//! guard in `src/key_scope.rs`.
//!
//! Braces are counted only in code: a `{` or `}` inside a string, byte string, raw string, char or
//! byte literal, or a `//` or `/* */` comment is not structure.
//!
//! Included by path from `src/lib.rs` (unit tests) and from the integration
//! tests that need it; not an integration test target of its own.
#![allow(dead_code)]

/// Each line of `src` with everything that is not code blanked to spaces:
/// comments, and the contents of string, byte-string, raw-string, char and
/// byte literals (their quotes too). When `keep_strings` is true, string
/// literals are kept as written, so a guard can read a header name or a
/// query parameter while comments still say nothing.
pub fn rust_code_lines(src: &str, keep_strings: bool) -> Vec<String> {
    let chars: Vec<char> = src.chars().collect();
    let n = chars.len();
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    // Push `c` as code, or blanked; a newline always survives.
    let blank = |out: &mut String, c: char, keep: bool| {
        out.push(if c == '\n' || keep { c } else { ' ' });
    };
    while i < n {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        // `//` comment, to the end of the line.
        if c == '/' && next == Some('/') {
            while i < n && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        // `/* */` comment, nested.
        if c == '/' && next == Some('*') {
            let mut depth = 0usize;
            while i < n {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    out.push_str("  ");
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    out.push_str("  ");
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    blank(&mut out, chars[i], false);
                    i += 1;
                }
            }
            continue;
        }
        // Raw string: `r"…"`, `r#"…"#`, `br#"…"#`, `cr"…"`.
        let token_start = |at: usize| at == 0 || !is_ident(chars[at - 1]);
        if c == 'r'
            && (token_start(i)
                || (i >= 1 && matches!(chars[i - 1], 'b' | 'c') && token_start(i - 1)))
        {
            let mut j = i + 1;
            while j < n && chars[j] == '#' {
                j += 1;
            }
            if j < n && chars[j] == '"' {
                let hashes = j - i - 1;
                for &ch in &chars[i..=j] {
                    blank(&mut out, ch, keep_strings);
                }
                i = j + 1;
                while i < n {
                    if chars[i] == '"' && (1..=hashes).all(|h| chars.get(i + h) == Some(&'#')) {
                        for &ch in &chars[i..=i + hashes] {
                            blank(&mut out, ch, keep_strings);
                        }
                        i += hashes + 1;
                        break;
                    }
                    blank(&mut out, chars[i], keep_strings);
                    i += 1;
                }
                continue;
            }
        }
        // String or byte string (the `b` prefix is plain code).
        if c == '"' {
            blank(&mut out, c, keep_strings);
            i += 1;
            while i < n {
                let s = chars[i];
                if s == '\\' {
                    blank(&mut out, s, keep_strings);
                    if let Some(&e) = chars.get(i + 1) {
                        blank(&mut out, e, keep_strings);
                    }
                    i += 2;
                    continue;
                }
                blank(&mut out, s, keep_strings);
                i += 1;
                if s == '"' {
                    break;
                }
            }
            continue;
        }
        // Char or byte literal (`'{'`, `b'}'`, `'\''`, `'\u{7b}'`); a
        // lifetime or label (`'a`, `'static`) is code.
        if c == '\'' {
            let end = if next == Some('\\') {
                (i + 3..n).find(|&k| chars[k] == '\'')
            } else if chars.get(i + 2) == Some(&'\'') && next != Some('\n') {
                Some(i + 2)
            } else {
                None
            };
            if let Some(end) = end {
                for &ch in &chars[i..=end] {
                    blank(&mut out, ch, false);
                }
                i = end + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out.lines().map(str::to_string).collect()
}

/// Which lines of a Rust source are test code: a `#[cfg(test)]`,
/// `#[cfg(all(test, …))]`, `#[test]` or `#[tokio::test]` item, from its
/// attribute to the brace that closes it. A body-less item
/// (`#[cfg(test)] mod x;`, a `use`, a `static`) is only its own lines.
/// Braces, attributes and `;` are read from code only (see
/// [`rust_code_lines`]). Product code after a test module stays product code.
pub fn rust_test_lines(src: &str) -> Vec<bool> {
    let lines = rust_code_lines(src, false);
    let total = src.lines().count();
    let mut test = vec![false; total];
    let mut i = 0;
    while i < lines.len() {
        let t = lines[i].trim_start();
        if t.starts_with("#[cfg(test)]")
            || t.starts_with("#[cfg(all(test,")
            || t.starts_with("#[test]")
            || t.starts_with("#[tokio::test")
        {
            let mut depth = 0i64;
            let mut opened = false;
            let mut j = i;
            while j < lines.len() {
                for c in lines[j].chars() {
                    match c {
                        '{' => {
                            depth += 1;
                            opened = true;
                        }
                        '}' => depth -= 1,
                        _ => {}
                    }
                }
                if (opened && depth <= 0) || (!opened && lines[j].trim_end().ends_with(';')) {
                    break;
                }
                j += 1;
            }
            let end = j.min(total.saturating_sub(1));
            for flag in &mut test[i..=end] {
                *flag = true;
            }
            i = end + 1;
            continue;
        }
        i += 1;
    }
    test
}
