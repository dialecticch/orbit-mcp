//! The corridor's entry sequence, driven as prescribed.
//!
//! The agent backgrounds `owner-serve` and then asks `owner-url` for the tokened
//! link. Nothing in that sequence says when the server is up and the agent cannot
//! read the backgrounded stdout, so `--wait` supplies the readiness signal.

#![cfg(feature = "write")]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Reserve an unused port without listening. Keeping the bound socket prevents
/// another fixture (or a Linux self-connect source port) from claiming it during
/// the negative readiness controls. Release immediately before owner-serve.
fn reserve_port() -> (u16, tokio::net::TcpSocket) {
    let socket = tokio::net::TcpSocket::new_v4().expect("create reservation");
    socket
        .bind("127.0.0.1:0".parse().unwrap())
        .expect("bind reservation");
    (socket.local_addr().expect("addr").port(), socket)
}

struct Orbit {
    dir: tempfile::TempDir,
    port: u16,
    reservation: Option<tokio::net::TcpSocket>,
}

impl Orbit {
    fn new() -> Orbit {
        let dir = tempfile::tempdir().expect("tempdir");
        let (port, reservation) = reserve_port();
        let cfg_dir = dir.path().join("orbit");
        std::fs::create_dir_all(&cfg_dir).expect("config dir");
        std::fs::write(
            cfg_dir.join("config.toml"),
            format!(
                "[mcp]\nposition_index_db = \"{db}\"\naudit_log = \"{audit}\"\n\n\
                 [owner]\nport = {port}\nbind = \"localhost\"\ntoken_file = \"{token}\"\n\n\
                 [fork]\nprobe = \"off\"\n\n[rpc_urls]\nmainnet = \"http://127.0.0.1:1\"\n\n\
                 [safes.demo]\nchain = \"mainnet\"\n\
                 safe = \"0x0000000000000000000000000000000000000001\"\n\
                 module = \"0x0000000000000000000000000000000000000002\"\n\
                 rootfile = \"local:{rootfile}\"\ndefault_context = true\n",
                db = dir.path().join("t.db").display(),
                audit = dir.path().join("audit.jsonl").display(),
                token = dir.path().join("owner-token").display(),
                rootfile = concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/fixtures/uniswap-x-filler-20260617.toml"
                ),
            ),
        )
        .expect("write config");
        Orbit {
            dir,
            port,
            reservation: Some(reservation),
        }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_orbit-mcp"));
        c.args(args)
            .env("XDG_CONFIG_HOME", self.dir.path())
            // Hermetic: never the developer's real state directory.
            .env("HOME", self.dir.path())
            .env_remove("ORBIT__MCP__MODE");
        c
    }
}

/// The prescribed sequence: background the server, ask in the same breath.
///
/// Prints attempts, elapsed and the deadline before asserting anything.
#[test]
fn the_corridor_sequence_gets_a_link_on_the_first_ask() {
    let mut kit = Orbit::new();

    // Positive control: nothing is listening yet, so a link now would mean the
    // test is measuring a port somebody else owns.
    assert!(
        std::net::TcpStream::connect_timeout(
            &format!("127.0.0.1:{}", kit.port).parse().expect("addr"),
            Duration::from_millis(200),
        )
        .is_err(),
        "port {} was already bound before the server started — this test would then pass \
         without exercising the wait at all",
        kit.port
    );

    // The fixture must be a config this binary accepts, or every failure below
    // says nothing about readiness.
    let sanity = kit
        .cmd(&["owner-url"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("run owner-url");
    let sane = String::from_utf8_lossy(&sanity.stderr).to_string();
    assert!(
        !sane.contains("config:"),
        "the fixture config does not load, so this test cannot be about the readiness race: {sane}"
    );

    drop(kit.reservation.take());
    let started = Instant::now();
    let mut server = kit
        .cmd(&["owner-serve"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn owner-serve");

    // …and ask, with no sleep between: an agent following the corridor has
    // nothing to wait on.
    let out = kit
        .cmd(&["owner-url", "--wait"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run owner-url --wait");
    let elapsed = started.elapsed();

    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    println!(
        "asked at +0ms, answered after {}ms (deadline 15000ms), exit {:?}",
        elapsed.as_millis(),
        out.status.code()
    );
    println!("stdout: {stdout:?}");
    println!("stderr: {stderr:?}");

    let _ = server.kill();
    let _ = server.wait();

    assert!(
        out.status.success(),
        "the prescribed sequence failed on its first ask — this is the readiness race, and it \
         is what an agent meets when it follows the corridor exactly.\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("token="),
        "no tokened link on stdout; a link without its token opens an error screen: {stdout:?}"
    );
    assert!(
        stdout.contains(&kit.port.to_string()),
        "the printed link is not for Orbit's port: {stdout:?}"
    );
}

/// `--wait` must not turn a genuinely-down page into a long silence with a
/// worse message. Nothing is ever started here.
///
/// The binary is launched once untimed (its first launch costs seconds on macOS)
/// and the port reservation is released (a bound socket that is not listening
/// is not refused on macOS).
#[test]
fn a_page_that_never_comes_up_still_says_so_and_says_it_the_same_way() {
    let mut kit = Orbit::new();
    // The token file must exist, or the refusal is about the token rather than
    // about readiness.
    std::fs::write(kit.dir.path().join("owner-token"), "deadbeef").expect("token");
    let warm = kit
        .cmd(&["--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run --version");
    assert!(warm.success(), "the binary does not start: {warm:?}");
    drop(kit.reservation.take());

    let started = Instant::now();
    let out = kit
        .cmd(&["owner-url", "--wait=2"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run owner-url --wait=2");
    let elapsed = started.elapsed();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    println!(
        "waited {}ms against a 2000ms deadline, exit {:?}",
        elapsed.as_millis(),
        out.status.code()
    );
    println!("stderr: {stderr:?}");

    assert!(
        !out.status.success(),
        "a page that is not up must not succeed"
    );
    assert!(
        elapsed >= Duration::from_secs(2),
        "it gave up before its own deadline ({}ms) — the wait is not waiting",
        elapsed.as_millis()
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "it waited far past its deadline ({}ms)",
        elapsed.as_millis()
    );
    assert!(
        stderr.contains("the owner page is NOT up"),
        "the timeout must keep the existing sentence, not invent a worse one: {stderr}"
    );
}

/// `--wait` is not the default: a human typing `owner-url` wants the immediate
/// answer and chooses the wait by asking for it.
///
/// This measures owner-url only, so costs that are not owner-url stay outside
/// the 3 s bound:
/// - the first launch of the freshly built binary (slow on macOS), so the binary
///   is launched once, untimed, first;
/// - the port reservation: a bound-but-not-listening socket is not refused on
///   macOS, so it is released and the probe is refused at once;
/// - reading the answer through a pipe another test's child had inherited (see
///   below).
#[test]
fn without_the_flag_it_answers_immediately() {
    let mut kit = Orbit::new();
    std::fs::write(kit.dir.path().join("owner-token"), "deadbeef").expect("token");
    let warm = kit
        .cmd(&["--version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run --version");
    assert!(warm.success(), "the binary does not start: {warm:?}");
    drop(kit.reservation.take());
    // The answer goes to a file, and the clock stops when the process exits: a
    // pipe's end is seen only when every holder closes it, and on macOS a child a
    // parallel test spawns at the same moment can inherit this pipe.
    let err_path = kit.dir.path().join("owner-url.stderr");
    let err_file = std::fs::File::create(&err_path).expect("stderr file");
    let started = Instant::now();
    let status = kit
        .cmd(&["owner-url"])
        .stdout(Stdio::null())
        .stderr(err_file)
        .status()
        .expect("run owner-url");
    let elapsed = started.elapsed();
    println!("bare `owner-url` returned in {}ms", elapsed.as_millis());
    assert!(!status.success());
    let stderr = std::fs::read_to_string(&err_path).expect("read stderr");
    assert!(
        stderr.contains("the owner page is NOT up"),
        "it must answer that the page is down, not something else: {stderr}"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "bare `owner-url` waited {}ms — the flag is supposed to be the opt-in",
        elapsed.as_millis()
    );
}
