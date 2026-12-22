use std::io::Write;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

fn run(args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-portwho"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-portwho");
    // With arguments it never reads stdin, so this write is allowed to fail.
    let _ = child.stdin.take().expect("stdin").write_all(input);
    child.wait_with_output().expect("wait for shard-portwho")
}

#[track_caller]
fn records(o: &Output) -> Vec<Value> {
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert!(o.stderr.is_empty(), "{o:?}");
    String::from_utf8(o.stdout.clone())
        .expect("UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("JSON"))
        .collect()
}

#[track_caller]
fn error(o: &Output, code: i32) -> Value {
    assert_eq!(o.status.code(), Some(code), "{o:?}");
    assert!(o.stdout.is_empty(), "{o:?}");
    serde_json::from_slice(&o.stderr).expect("one JSON error")
}

/// What the tool should say about a socket this test process has open.
fn mine(port: u16, protocol: &str, address: &str) -> Value {
    let exe = std::env::current_exe().expect("test program");
    let name = exe.file_name().expect("name").to_string_lossy();
    json!({
        "port": port,
        "free": false,
        "protocol": protocol,
        "address": address,
        "pid": std::process::id(),
        "process": name,
    })
}

fn listen(address: &str) -> (TcpListener, u16) {
    let listener = TcpListener::bind((address, 0)).expect("listen");
    let port = listener.local_addr().expect("address").port();
    (listener, port)
}

/// Another program could have the same port number for the other protocol or on another
/// address, so tests look only at the records for this process.
fn ours(records: Vec<Value>) -> Vec<Value> {
    let pid = json!(std::process::id());
    records.into_iter().filter(|r| r["pid"] == pid).collect()
}

#[test]
fn shows_who_is_listening() {
    let (_listener, port) = listen("127.0.0.1");
    let o = run(&[&port.to_string()], b"");
    let line = mine(port, "tcp", "127.0.0.1").to_string();
    assert_eq!(ours(records(&o)), [mine(port, "tcp", "127.0.0.1")]);
    // Fields keep their order.
    assert!(String::from_utf8_lossy(&o.stdout).contains(&line));
}

#[test]
fn shows_every_address() {
    // Listening beyond this computer makes the firewall ask the person about it, so only CI does.
    if std::env::var_os("GITHUB_ACTIONS").is_none() {
        return;
    }
    let (_listener, port) = listen("0.0.0.0");
    let found = ours(records(&run(&[&port.to_string()], b"")));
    assert_eq!(found, [mine(port, "tcp", "0.0.0.0")]);
}

#[test]
fn shows_ipv6() {
    // Some machines have no IPv6 to test with.
    let Ok(listener) = TcpListener::bind(("::1", 0)) else {
        return;
    };
    let port = listener.local_addr().expect("address").port();
    let found = ours(records(&run(&[&port.to_string()], b"")));
    assert_eq!(found, [mine(port, "tcp", "::1")]);
}

#[test]
fn shows_udp() {
    let socket = UdpSocket::bind(("127.0.0.1", 0)).expect("bind");
    let port = socket.local_addr().expect("address").port();
    let found = ours(records(&run(&[&port.to_string()], b"")));
    assert_eq!(found, [mine(port, "udp", "127.0.0.1")]);
}

#[test]
fn a_port_nobody_listens_on_is_free() {
    // This end of a connection holds its port, so nothing else takes it, without listening.
    let (listener, server) = listen("127.0.0.1");
    let client = TcpStream::connect(("127.0.0.1", server)).expect("connect");
    let _accepted = listener.accept().expect("accept");
    let port = client.local_addr().expect("address").port();

    let o = run(&[&port.to_string(), &server.to_string()], b"");
    let found = records(&o);
    assert_eq!(found[0], json!({"port": port, "free": true}));
    // The accepted connection is on the server's port too, and isn't a second record.
    assert_eq!(ours(found), [mine(server, "tcp", "127.0.0.1")]);
}

#[test]
fn keeps_the_order_given() {
    let (_a, a) = listen("127.0.0.1");
    let (_b, b) = listen("127.0.0.1");
    let (high, low) = (a.max(b), a.min(b));
    let expected = [
        mine(high, "tcp", "127.0.0.1"),
        mine(low, "tcp", "127.0.0.1"),
    ];

    let o = run(&[&high.to_string(), &low.to_string()], b"");
    assert_eq!(ours(records(&o)), expected);

    let input = format!("\u{feff}{high}\r\n\n  {low}  ");
    assert_eq!(ours(records(&run(&[], input.as_bytes()))), expected);
}

#[test]
fn no_ports_on_stdin_is_no_records() {
    assert!(records(&run(&[], b"\n")).is_empty());
}

#[test]
fn a_bad_port_on_stdin_says_which_line() {
    assert_eq!(
        error(&run(&[], b"3000\nweb\n"), 1),
        json!({
            "tool": "shard-portwho",
            "error": "invalid_port",
            "message": "a port is a number from 1 to 65535, not 'web'",
            "line": 2,
        })
    );
    assert_eq!(error(&run(&[], b"\xff\n"), 1)["error"], "read");
}

#[test]
fn bad_usage_exits_2() {
    for bad in ["web", "0", "65536", "+80", "3000-3010", ":3000", ""] {
        let e = error(&run(&["3000", bad], b""), 2);
        assert_eq!(e["error"], "usage", "{bad}");
        assert_eq!(
            e["message"],
            format!("a port is a number from 1 to 65535, not '{bad}'")
        );
    }
    let e = error(&run(&["--kill", "3000"], b""), 2);
    assert_eq!(e["message"], "unknown flag --kill");
}

#[test]
fn help_goes_to_stdout() {
    for flag in ["-h", "--help"] {
        let o = run(&[flag], b"");
        assert_eq!(o.status.code(), Some(0));
        assert!(o.stderr.is_empty());
        assert!(String::from_utf8_lossy(&o.stdout).starts_with("shard-portwho: "));
    }
}

#[test]
fn a_closed_pipe_is_fine() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-portwho"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-portwho");
    drop(child.stdout.take());
    let mut stdin = child.stdin.take().expect("stdin");
    stdin
        .write_all(&b"1\n".repeat(20_000))
        .expect("write ports");
    drop(stdin);
    let o = child.wait_with_output().expect("wait");
    assert_eq!(o.status.code(), Some(0), "{o:?}");
    assert!(o.stderr.is_empty(), "{o:?}");
}
