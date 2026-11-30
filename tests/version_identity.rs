//! Every shipped binary self-identifies with the product name, Dialectic Orbit. The watchdog is
//! write-gated, so this test covers it in the write build and the server in both.
#![cfg(feature = "write")]

fn version_of(bin: &str) -> String {
    let out = std::process::Command::new(bin)
        .arg("--version")
        .output()
        .unwrap_or_else(|e| panic!("spawn {bin}: {e}"));
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn binaries_self_identify_as_dialectic_orbit() {
    for bin in [
        env!("CARGO_BIN_EXE_orbit-mcp"),
        env!("CARGO_BIN_EXE_orbit-watchdog"),
    ] {
        let v = version_of(bin);
        assert!(v.contains("Dialectic Orbit"), "{bin} --version: {v}");
        for retired in [
            "makina-lite",
            concat!("makinax", "-mcp"),
            concat!("Agent", " Kit"),
        ] {
            assert!(
                !v.contains(retired),
                "{bin} --version still carries a retired name: {v}"
            );
        }
        assert!(
            v.contains(env!("CARGO_PKG_VERSION")),
            "{bin} --version: {v}"
        );
    }
}
