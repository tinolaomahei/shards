use serde_json::Value;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::Duration;

/// A fresh folder for one test, inside cargo's own target folder.
fn dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("holdfor")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

fn holdfor(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shard-holdfor"));
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn run(args: &[&str]) -> Output {
    holdfor(args).output().expect("run shard-holdfor")
}

/// The record without `ms`, after checking it's the only thing printed.
#[track_caller]
fn record(o: &Output, code: i32) -> String {
    assert_eq!(String::from_utf8_lossy(&o.stderr), "");
    assert_eq!(o.status.code(), Some(code));
    let out = String::from_utf8(o.stdout.clone()).expect("utf-8");
    assert_eq!(out.lines().count(), 1, "{out}");
    let mut record: Value = serde_json::from_str(&out).expect("a JSON record");
    assert_eq!(record["met"], code == 0);
    let fields = record.as_object_mut().expect("an object");
    assert!(fields.shift_remove("ms").is_some_and(|ms| ms.is_u64()));
    record.to_string()
}

#[track_caller]
fn assert_fails(args: &[&str], code: i32, kind: &str, message: &str) {
    let o = run(args);
    assert_eq!(o.status.code(), Some(code), "{args:?}");
    assert!(o.stdout.is_empty());
    let err: Value = serde_json::from_slice(&o.stderr).expect("a JSON error");
    assert_eq!(err["tool"], "shard-holdfor");
    assert_eq!(err["error"], kind);
    let text = err["message"].as_str().expect("message");
    assert!(text.contains(message), "{text}");
}

/// Answers each connection with the next status, then keeps giving the last one.
fn serve(listener: TcpListener, statuses: &'static [u16]) -> u16 {
    let port = listener.local_addr().expect("address").port();
    thread::spawn(move || {
        for (i, stream) in listener.incoming().enumerate() {
            let Ok(mut stream) = stream else { continue };
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
                request.push(byte[0]);
            }
            let status = statuses[i.min(statuses.len() - 1)];
            let answer = format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n");
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    port
}

fn listen() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").expect("bind")
}

#[test]
fn url_any_answer() {
    let port = serve(listen(), &[404]);
    let o = run(&["url", &format!("http://localhost:{port}/health")]);
    assert_eq!(record(&o, 0), r#"{"met":true,"status":404}"#);
}

#[test]
fn url_waits_for_status() {
    let port = serve(listen(), &[503, 500, 200]);
    let url = format!("http://127.0.0.1:{port}/health");
    let o = run(&["url", &url, "--status", "200", "--interval", "0.02"]);
    assert_eq!(record(&o, 0), r#"{"met":true,"status":200}"#);
}

#[test]
fn url_wrong_status_times_out() {
    let port = serve(listen(), &[503]);
    let url = format!("http://127.0.0.1:{port}");
    let o = run(&["url", &url, "--status", "200", "--timeout", "2"]);
    assert_eq!(record(&o, 1), r#"{"met":false,"last":"status 503"}"#);
}

#[test]
fn url_that_never_answers_times_out() {
    // Connections are accepted by the system, but nothing ever replies.
    let listener = listen();
    let port = listener.local_addr().expect("address").port();
    let url = format!("http://127.0.0.1:{port}");
    let o = run(&["url", &url, "--timeout", "0.3"]);
    assert_eq!(record(&o, 1), r#"{"met":false,"last":"no answer"}"#);
}

#[test]
fn url_ipv6() {
    // Some machines have no IPv6.
    if let Ok(listener) = TcpListener::bind("[::1]:0") {
        let port = serve(listener, &[200]);
        let o = run(&["url", &format!("http://[::1]:{port}/")]);
        assert_eq!(record(&o, 0), r#"{"met":true,"status":200}"#);
    }
}

#[test]
fn port_open() {
    let listener = listen();
    let port = listener.local_addr().expect("address").port();
    for place in [port.to_string(), format!("127.0.0.1:{port}")] {
        assert_eq!(record(&run(&["port", &place]), 0), r#"{"met":true}"#);
    }
}

#[test]
fn port_closed() {
    // Port 1 is reserved and nothing uses it. Windows takes about 2 seconds to refuse.
    let o = run(&["port", "127.0.0.1:1", "--timeout", "6"]);
    let last = r#"{"met":false,"last":"connection refused"}"#;
    assert_eq!(record(&o, 1), last);
}

#[test]
fn line_already_there() {
    let file = dir("already").join("dev.log");
    fs::write(&file, "starting\nListening on http://localhost:3000\n").expect("write");
    let file = file.to_str().expect("utf-8 path");
    let o = run(&["line", file, "Listening on|EADDRINUSE"]);
    assert_eq!(
        record(&o, 0),
        r#"{"met":true,"line":2,"text":"Listening on http://localhost:3000"}"#
    );
}

#[test]
fn line_in_a_file_made_later() {
    let file = dir("later").join("dev.log");
    let path = file.to_str().expect("utf-8 path");
    let child = holdfor(&["line", path, "ready", "--interval", "0.02"])
        .spawn()
        .expect("start");
    thread::sleep(Duration::from_millis(200));
    let mut log = fs::File::create(&file).expect("create");
    log.write_all(b"starting\n").expect("write");
    thread::sleep(Duration::from_millis(100));
    log.write_all(b"ready\n").expect("write");
    let o = child.wait_with_output().expect("finish");
    assert_eq!(record(&o, 0), r#"{"met":true,"line":2,"text":"ready"}"#);
}

#[test]
fn line_after_the_file_starts_again() {
    let file = dir("again").join("dev.log");
    fs::write(&file, "a long line from an earlier run\n").expect("write");
    let path = file.to_str().expect("utf-8 path");
    let child = holdfor(&["line", path, "ready", "--interval", "0.02"])
        .spawn()
        .expect("start");
    thread::sleep(Duration::from_millis(300));
    fs::write(&file, "ready\n").expect("write");
    let o = child.wait_with_output().expect("finish");
    assert_eq!(record(&o, 0), r#"{"met":true,"line":1,"text":"ready"}"#);
}

#[test]
fn line_with_no_ending() {
    let file = dir("ending").join("dev.log");
    fs::write(&file, "- ready").expect("write");
    let path = file.to_str().expect("utf-8 path");
    let o = run(&["line", path, "--", "- r"]);
    assert_eq!(record(&o, 0), r#"{"met":true,"line":1,"text":"- ready"}"#);
}

#[test]
fn long_line_is_cut() {
    let file = dir("long").join("dev.log");
    fs::write(&file, format!("{}\n", "é".repeat(1001))).expect("write");
    let o = run(&["line", file.to_str().expect("utf-8 path"), "é"]);
    let text = format!("{}...", "é".repeat(1000));
    assert!(record(&o, 0).contains(&format!(r#""text":"{text}""#)));
}

#[test]
fn line_times_out() {
    let dir = dir("timeout");
    let file = dir.join("dev.log");
    fs::write(&file, "READY\n").expect("write");
    let path = file.to_str().expect("utf-8 path");
    let o = run(&["line", path, "ready", "--timeout", "0.1"]);
    assert_eq!(record(&o, 1), r#"{"met":false,"last":"no matching line"}"#);
    let o = run(&["line", path, "(?i)ready", "--timeout", "0.1"]);
    assert_eq!(record(&o, 0), r#"{"met":true,"line":1,"text":"READY"}"#);

    let missing = dir.join("missing.log");
    let missing = missing.to_str().expect("utf-8 path");
    let o = run(&["line", missing, "ready", "--timeout", "0.1"]);
    assert_eq!(record(&o, 1), r#"{"met":false,"last":"file not found"}"#);
}

#[test]
fn folder_is_an_error() {
    let dir = dir("folder");
    let path = dir.to_str().expect("utf-8 path");
    assert_fails(&["line", path, "x"], 1, "not_a_file", "isn't a file");
}

#[test]
fn closed_pipe_keeps_the_exit_code() {
    let file = dir("pipe").join("dev.log");
    fs::write(&file, "nothing\n").expect("write");
    let path = file.to_str().expect("utf-8 path");
    let mut child = holdfor(&["line", path, "ready", "--timeout", "0.3"])
        .spawn()
        .expect("start");
    drop(child.stdout.take());
    let o = child.wait_with_output().expect("finish");
    assert_eq!(o.status.code(), Some(1));
    assert!(o.stderr.is_empty());
}

#[test]
fn help() {
    for flag in ["-h", "--help"] {
        let o = run(&[flag]);
        assert_eq!(o.status.code(), Some(0));
        assert!(o.stdout.starts_with(b"shard-holdfor: wait until"));
        assert!(o.stderr.is_empty());
    }
}

#[test]
fn usage_errors() {
    for (args, message) in [
        (&[][..], "missing condition"),
        (&["file", "x"], "unknown condition file"),
        (&["url"], "url needs a URL"),
        (&["url", "localhost:3000"], "start it with http://"),
        (&["url", "ftp://a"], "ftp:// isn't supported"),
        (
            &["url", "https://example.com"],
            "https isn't supported, only http://. To check the port is open: shard-holdfor port example.com:443",
        ),
        (&["url", "http://"], "isn't a valid host"),
        (&["url", "http://me:pw@a/"], "a user name or password"),
        (&["url", "http://a", "http://b"], "one condition only"),
        (&["url", "http://a", "--status", "20"], "--status needs"),
        (&["port", "80", "--status", "200"], "only works with url"),
        (&["port"], "port needs a port"),
        (&["port", "localhost"], "has no port"),
        (&["port", "0"], "1 to 65535"),
        (&["port", "65536"], "1 to 65535"),
        (&["line", "a.log"], "a pattern after the file"),
        (&["line", "a.log", "("], "bad pattern"),
        (&["port", "80", "--timeout"], "--timeout needs"),
        (&["port", "80", "--timeout", "0"], "--timeout needs"),
        (&["port", "80", "--timeout", "NaN"], "--timeout needs"),
        (&["port", "80", "--interval", "5s"], "--interval needs"),
        (&["port", "80", "--nope"], "unknown flag --nope"),
    ] {
        assert_fails(args, 2, "usage", message);
    }
}
