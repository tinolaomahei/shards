//! Runs the tool against a small fake browser, so no real one is needed.

use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really";
const PNG_BASE64: &str = "iVBORw0KGgpub3QgcmVhbGx5";

/// A fresh folder for one test, inside cargo's own target folder.
fn dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("pagerun")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

/// How the fake browser reacts to one command.
enum Reply {
    Result(Value),
    Error(&'static str),
    /// Bytes to send just as they are.
    Raw(Vec<u8>),
    Silence,
    HangUp,
}

type Answer = fn(&str, &Value) -> Reply;

struct Browser {
    port: u16,
    /// The path of each connection to a page, then each command it was sent.
    seen: Arc<Mutex<Vec<Value>>>,
}

impl Browser {
    fn start(pages: Value, answer: Answer) -> Browser {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("address").port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (pages, log) = (pages.to_string(), log.clone());
                // A client that goes away early is fine.
                thread::spawn(move || serve(stream, &pages, answer, &log));
            }
        });
        Browser { port, seen }
    }

    fn command(&self, args: &[&str]) -> Command {
        let port = self.port.to_string();
        let mut command = pagerun(&["--port", &port]);
        command.args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run shard-pagerun")
    }

    fn run_stdin(&self, args: &[&str], input: &[u8]) -> Output {
        run_stdin(self.command(args), input)
    }

    fn seen(&self) -> Vec<Value> {
        self.seen.lock().expect("log").clone()
    }
}

fn serve(
    mut stream: TcpStream,
    pages: &str,
    answer: Answer,
    log: &Mutex<Vec<Value>>,
) -> Option<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(byte(&mut stream)?);
    }
    let head = String::from_utf8(head).ok()?;
    let path = head.split(' ').nth(1)?;
    // Chrome turns away a Host that's a name, and an Origin it wasn't told about.
    assert!(head.contains("\r\nHost: 127.0.0.1:") && !head.contains("Origin"));
    if path == "/json/list" {
        let length = pages.len();
        // Left open afterwards, like Chrome does.
        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length:{length}\r\n\r\n{pages}");
        stream.write_all(answer.as_bytes()).ok()?;
        let _ = byte(&mut stream);
        return None;
    }
    log.lock().ok()?.push(path.into());
    if path.ends_with("/refused") {
        let answer = b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n";
        return stream.write_all(answer).ok();
    }
    // The answer that goes with the key in RFC 6455.
    assert!(head.contains("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n"));
    let answer_head = "HTTP/1.1 101 WebSocket Protocol Handshake\r\nUpgrade: WebSocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\r\n";
    stream.write_all(answer_head.as_bytes()).ok()?;

    loop {
        let (kind, payload) = read_frame(&mut stream)?;
        assert_eq!(kind, 1);
        let message: Value = serde_json::from_slice(&payload).expect("a JSON command");
        let method = message["method"].as_str().expect("method");
        log.lock().ok()?.push(message.clone());
        let id = &message["id"];
        let bytes = match answer(method, &message["params"]) {
            Reply::Result(result) => frame(0x81, json!({"id": id, "result": result}).to_string()),
            Reply::Error(text) => {
                let error = json!({"code": -32000, "message": text});
                frame(0x81, json!({"id": id, "error": error}).to_string())
            }
            Reply::Raw(bytes) => bytes,
            Reply::Silence => continue,
            Reply::HangUp => return None,
        };
        stream.write_all(&bytes).ok()?;
    }
}

fn byte(stream: &mut TcpStream) -> Option<u8> {
    let mut byte = [0];
    stream.read_exact(&mut byte).ok()?;
    Some(byte[0])
}

/// Reads a frame from the client, which has to be masked.
fn read_frame(stream: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let kind = byte(stream)?;
    assert_eq!(kind & 0xf0, 0x80, "whole messages only");
    let length = byte(stream)?;
    assert!(length & 0x80 != 0, "clients must mask");
    let extra = match length & 0x7f {
        126 => 2,
        127 => 8,
        _ => 0,
    };
    let mut size = u64::from(length & 0x7f);
    if extra > 0 {
        size = 0;
        for _ in 0..extra {
            size = size << 8 | u64::from(byte(stream)?);
        }
    }
    let mut mask = [0; 4];
    stream.read_exact(&mut mask).ok()?;
    let mut payload = vec![0; size as usize];
    stream.read_exact(&mut payload).ok()?;
    for (i, byte) in payload.iter_mut().enumerate() {
        *byte ^= mask[i % 4];
    }
    Some((kind & 0x0f, payload))
}

fn frame(head: u8, payload: impl AsRef<[u8]>) -> Vec<u8> {
    let payload = payload.as_ref();
    let mut frame = vec![head];
    match payload.len() {
        n @ 0..=125 => frame.push(n as u8),
        n @ 126..=65535 => {
            frame.push(126);
            frame.extend((n as u16).to_be_bytes());
        }
        n => {
            frame.push(127);
            frame.extend((n as u64).to_be_bytes());
        }
    }
    frame.extend(payload);
    frame
}

fn page(id: &str, title: &str, url: &str) -> Value {
    // The address is wrong on purpose. Only its path may be used.
    let socket = format!("ws://192.0.2.1:1/devtools/page/{id}");
    json!({"id": id, "type": "page", "title": title, "url": url, "webSocketDebuggerUrl": socket})
}

fn one_page() -> Value {
    json!([page("5E1C", "Orders", "http://localhost:4000/orders")])
}

fn two_pages() -> Value {
    json!([
        page("5E1C", "Orders", "http://localhost:4000/orders"),
        page("9A07", "Shop", "http://localhost:4000/"),
    ])
}

/// The answer to a script whose value is a plain one.
fn value(value: Value) -> Reply {
    Reply::Result(json!({"result": {"type": "x", "value": value}}))
}

fn seven(_: &str, _: &Value) -> Reply {
    value(json!(7))
}

fn pagerun(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shard-pagerun"));
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn run_stdin(mut command: Command, input: &[u8]) -> Output {
    let mut child = command.stdin(Stdio::piped()).spawn().expect("spawn");
    // Closed early when the arguments are wrong, which is fine.
    let _ = child.stdin.take().expect("stdin").write_all(input);
    child.wait_with_output().expect("wait")
}

#[track_caller]
fn assert_ok(o: &Output, out: &str) {
    assert_eq!(String::from_utf8_lossy(&o.stderr), "");
    assert_eq!(String::from_utf8_lossy(&o.stdout), out);
    assert_eq!(o.status.code(), Some(0));
}

/// The error object, after checking the exit code and kind.
#[track_caller]
fn error(o: &Output, code: i32, kind: &str) -> Value {
    let err: Value = serde_json::from_slice(&o.stderr).expect("one JSON error");
    assert_eq!(err["tool"], "shard-pagerun");
    assert_eq!(err["error"], kind, "{err}");
    assert_eq!(o.status.code(), Some(code));
    err
}

#[track_caller]
fn assert_fails(o: &Output, code: i32, kind: &str, message: &str) {
    let err = error(o, code, kind);
    let text = err["message"].as_str().expect("message");
    assert!(text.contains(message), "{text}");
    assert!(o.stdout.is_empty());
}

#[test]
fn runs_the_script_in_the_only_page() {
    let browser = Browser::start(one_page(), seven);
    assert_ok(&browser.run(&["3 + 4"]), "7\n");
    let seen = browser.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0], "/devtools/page/5E1C");
    assert_eq!(seen[1]["method"], "Runtime.evaluate");
    let params = &seen[1]["params"];
    let expression = params["expression"].as_str().expect("expression");
    assert!(expression.starts_with("3 + 4\n//# sourceURL="));
    assert_eq!(params["replMode"], true);
    assert_eq!(params["awaitPromise"], true);
}

#[test]
fn objects_and_promises_become_json_in_the_page() {
    let browser = Browser::start(one_page(), |method, params| match method {
        "Runtime.evaluate" => {
            Reply::Result(json!({"result": {"type": "object", "objectId": "42"}}))
        }
        "Runtime.callFunctionOn" => {
            assert_eq!(params["objectId"], "42");
            assert_eq!(params["awaitPromise"], true);
            let function = params["functionDeclaration"].as_str().expect("function");
            assert!(function.contains("JSON.stringify(await this)"));
            // Kept exactly as the page wrote it, big number and all.
            value(json!(
                r#"["Tea",{"n":12345678901234567890,"cut":"\ud83d"}]"#
            ))
        }
        other => panic!("{other}"),
    });
    let out = "[\"Tea\",{\"n\":12345678901234567890,\"cut\":\"\\ufffd\"}]\n";
    assert_ok(&browser.run(&["fetch('/')"]), out);
}

#[test]
fn values_json_has_no_word_for() {
    let answer: Answer = |method, params| {
        if method == "Runtime.callFunctionOn" {
            return Reply::Result(json!({"result": {"type": "undefined"}}));
        }
        let script = params["expression"].as_str().unwrap_or_default();
        let script = script.lines().next().unwrap_or_default();
        Reply::Result(json!({"result": match script {
            "undefined" => json!({"type": "undefined"}),
            "() => 1" => json!({"type": "function", "objectId": "1"}),
            "text" => json!({"type": "string", "value": "a \"b\"\n"}),
            number => json!({"type": "number", "unserializableValue": number}),
        }}))
    };
    let browser = Browser::start(one_page(), answer);
    for (script, out) in [
        ("undefined", "null\n"),
        ("() => 1", "null\n"),
        ("NaN", "null\n"),
        ("-0", "0\n"),
        ("text", "\"a \\\"b\\\"\\n\"\n"),
    ] {
        assert_ok(&browser.run(&["--", script]), out);
    }
    assert_fails(&browser.run(&["10n"]), 1, "exception", "BigInt");
}

#[test]
fn script_from_stdin() {
    let browser = Browser::start(one_page(), seven);
    // Long enough for the biggest frame size, with the BOM Windows PowerShell can add.
    let script = format!("\u{feff}// {}\n\"é\"", "x".repeat(70_000));
    assert_ok(&browser.run_stdin(&[], script.as_bytes()), "7\n");
    let expression = browser.seen()[1]["params"]["expression"].clone();
    let expression = expression.as_str().expect("expression");
    assert!(expression.starts_with("// xxx"));
    assert!(expression.contains("\n\"é\"\n//# sourceURL="));
}

#[test]
fn bad_scripts() {
    let browser = Browser::start(one_page(), seven);
    let o = browser.run_stdin(&[], b" \n");
    assert_fails(&o, 1, "bad_input", "empty");
    let o = browser.run_stdin(&[], b"\xff\xfe1");
    assert_fails(&o, 1, "bad_input", "UTF-8");
    assert!(browser.seen().is_empty());
}

#[test]
fn chooses_a_page() {
    let mut pages = two_pages();
    let list = pages.as_array_mut().expect("list");
    list.push(page(
        "77AA",
        "Tea &amp; &#39;Milk&#39;",
        "https://example.com/",
    ));
    list.push(page("D0", "DevTools", "devtools://devtools/orders"));
    let mut worker = page("D1", "orders worker", "http://localhost:4000/orders.js");
    worker["type"] = "service_worker".into();
    list.push(worker);
    let browser = Browser::start(pages, seven);
    for (text, id) in [
        ("ORDERS", "5E1C"),
        ("shop", "9A07"),
        // Also the start of the other page's URL, but an exact match wins.
        ("http://localhost:4000/", "9A07"),
        ("9A07", "9A07"),
        ("Tea & 'Milk'", "77AA"),
    ] {
        assert_ok(&browser.run(&["--page", text, "1"]), "7\n");
        let seen = browser.seen();
        let path = seen[seen.len() - 2].as_str().expect("path").to_string();
        assert_eq!(path, format!("/devtools/page/{id}"), "{text}");
    }
}

#[test]
fn unclear_page_lists_the_choices() {
    let browser = Browser::start(two_pages(), seven);
    let listed = json!([
        {"id": "5E1C", "title": "Orders", "url": "http://localhost:4000/orders"},
        {"id": "9A07", "title": "Shop", "url": "http://localhost:4000/"},
    ]);
    for (args, kind, message) in [
        (
            &["--page", "localhost", "1"][..],
            "ambiguous_page",
            "2 pages match localhost, use more of the URL or title, or an id",
        ),
        (
            &["1"],
            "ambiguous_page",
            "2 pages are open, choose one with --page",
        ),
        (
            &["--page", "nope", "1"],
            "no_page",
            "no open page has nope in its URL or title",
        ),
    ] {
        let o = browser.run(args);
        let err = error(&o, 1, kind);
        assert_eq!(err["message"], message);
        assert_eq!(err["pages"], listed);
        assert!(o.stdout.is_empty());
    }
    assert!(browser.seen().is_empty(), "nothing was run");
}

#[test]
fn long_page_list_is_cut() {
    let url = format!("data:text/html,{}", "x".repeat(1000));
    let pages: Vec<Value> = (0..30).map(|i| page(&i.to_string(), "T", &url)).collect();
    let browser = Browser::start(pages.into(), seven);
    let err = error(&browser.run(&["1"]), 1, "ambiguous_page");
    let listed = err["pages"].as_array().expect("pages");
    assert_eq!(listed.len(), 20);
    assert_eq!(listed[0]["url"].as_str().map(str::len), Some(203));
}

#[test]
fn no_pages() {
    let browser = Browser::start(json!([]), seven);
    let err = error(&browser.run(&["1"]), 1, "no_page");
    assert_eq!(err["pages"], json!([]));
}

#[test]
fn exceptions() {
    let answer: Answer = |method, params| {
        if method == "Runtime.callFunctionOn" {
            return value(json!(r#"{"code":5}"#));
        }
        let script = params["expression"].as_str().unwrap_or_default();
        let source = script.split("sourceURL=").nth(1).unwrap_or_default();
        let error = |class: &str, text: String| json!({"type": "object", "subtype": "error", "className": class, "description": text});
        let (line, exception) = match script.lines().next().unwrap_or_default() {
            "click" => {
                let stack =
                    format!("TypeError: no\n    at boom (http://a/b.js:9:1)\n    at {source}:2:29");
                (8, error("TypeError", stack))
            }
            "syntax" => (
                4,
                error("SyntaxError", "SyntaxError: Unexpected token ';'".into()),
            ),
            "parse" => {
                let stack = "SyntaxError: bad JSON\n    at JSON.parse (<anonymous>)".into();
                (4, error("SyntaxError", stack))
            }
            "string" => (0, json!({"type": "string", "value": "oh no"})),
            _ => (
                0,
                json!({"type": "object", "description": "Object", "objectId": "3"}),
            ),
        };
        let details = json!({"text": "Uncaught", "lineNumber": line, "exception": exception});
        Reply::Result(json!({"result": exception, "exceptionDetails": details}))
    };
    let browser = Browser::start(one_page(), answer);
    for (script, message, line) in [
        ("click", "TypeError: no", json!(2)),
        ("syntax", "SyntaxError: Unexpected token ';'", json!(5)),
        ("parse", "SyntaxError: bad JSON", Value::Null),
        ("string", "oh no", Value::Null),
        ("object", r#"{"code":5}"#, Value::Null),
    ] {
        let o = browser.run(&[script]);
        let err = error(&o, 1, "exception");
        assert_eq!(err["message"], message);
        assert_eq!(err["line"], line, "{script}");
        assert!(o.stdout.is_empty());
    }
}

#[test]
fn rejected_promise() {
    let browser = Browser::start(one_page(), |method, _| {
        let promise = json!({"type": "object", "subtype": "promise", "objectId": "1"});
        if method == "Runtime.evaluate" {
            return Reply::Result(json!({"result": promise}));
        }
        let error = json!({"type": "object", "subtype": "error", "description": "Error: later"});
        Reply::Result(json!({"result": error, "exceptionDetails": {"exception": error}}))
    });
    assert_fails(&browser.run(&["x"]), 1, "exception", "Error: later");
}

#[test]
fn screenshot() {
    let answer: Answer = |method, params| match method {
        "Page.captureScreenshot" => {
            assert_eq!(params["format"], "png");
            Reply::Result(json!({"data": PNG_BASE64}))
        }
        _ => value(json!("Orders")),
    };
    let browser = Browser::start(one_page(), answer);
    let file = dir("screenshot").join("orders.png");
    fs::write(&file, "old").expect("write");
    let args = ["--screenshot", file.to_str().expect("path"), "x"];
    assert_ok(&browser.run(&args), "\"Orders\"\n");
    assert_eq!(fs::read(&file).expect("screenshot"), PNG);
    let seen = browser.seen();
    assert_eq!(seen[1]["method"], "Runtime.evaluate");
    assert_eq!(seen[2]["method"], "Page.captureScreenshot");
}

#[test]
fn failed_screenshot_keeps_the_value() {
    let browser = Browser::start(one_page(), |method, _| match method {
        "Page.captureScreenshot" => Reply::Error("Unable to capture screenshot"),
        _ => value(json!(7)),
    });
    let file = dir("failed").join("a.png");
    let o = browser.run(&["--screenshot", file.to_str().expect("path"), "x"]);
    assert_eq!(o.stdout, b"7\n");
    let err = error(&o, 1, "browser");
    let message = "Page.captureScreenshot failed: Unable to capture screenshot";
    assert_eq!(err["message"], message);
    assert!(!file.exists());
}

#[test]
fn bad_screenshot_path_stops_before_running() {
    let browser = Browser::start(one_page(), seven);
    let dir = dir("bad_path");
    for (path, message) in [
        (dir.clone(), "is a folder"),
        (dir.join("no/a.png"), "folder that doesn't exist"),
    ] {
        let o = browser.run(&["--screenshot", path.to_str().expect("path"), "x"]);
        assert_fails(&o, 1, "write", message);
    }
    assert!(browser.seen().is_empty());
}

#[test]
fn events_pings_and_pieces_before_the_answer() {
    let browser = Browser::start(one_page(), |_, _| {
        let mut bytes = frame(0x81, r#"{"method":"Runtime.consoleAPICalled","params":{}}"#);
        bytes.extend(frame(0x81, r#"{"id":99,"result":{}}"#));
        // One message in three pieces, with a pong in the middle.
        bytes.extend(frame(0x01, r#"{"id":1,"result":"#));
        bytes.extend(frame(0x8a, "hi"));
        bytes.extend(frame(0x00, r#"{"result":{"value":"#));
        let long = format!("\"{}\"", "y".repeat(70_000));
        bytes.extend(frame(0x80, long + "}}}"));
        Reply::Raw(bytes)
    });
    let out = format!("\"{}\"\n", "y".repeat(70_000));
    assert_ok(&browser.run(&["x"]), &out);
}

#[test]
fn timeout() {
    let browser = Browser::start(one_page(), |_, _| Reply::Silence);
    let o = browser.run(&["--timeout", "1.5", "new Promise(() => {})"]);
    assert_fails(&o, 1, "timeout", "didn't finish in 1.5s");
    let limit = browser.seen()[1]["params"]["timeout"].as_u64();
    assert!(
        limit.is_some_and(|ms| (1..=1501).contains(&ms)),
        "{limit:?}"
    );
}

#[test]
fn browser_trouble() {
    let refused = json!([page("refused", "T", "http://a/")]);
    let mut no_socket = one_page();
    no_socket[0]["webSocketDebuggerUrl"] = Value::Null;
    let cases: [(Value, Answer, &str); 6] = [
        (
            refused,
            seven,
            "refused to connect to the page (status 500)",
        ),
        (no_socket, seven, "no usable debugger address"),
        (one_page(), |_, _| Reply::HangUp, "the connection closed"),
        (
            one_page(),
            |_, _| Reply::Raw(frame(0x88, "")),
            "the connection closed",
        ),
        (
            one_page(),
            |_, _| Reply::Raw(frame(0x81, "{")),
            "unreadable",
        ),
        (
            one_page(),
            |_, _| Reply::Error("Inspected target navigated or closed"),
            "Runtime.evaluate failed: Inspected target navigated or closed",
        ),
    ];
    for (pages, answer, message) in cases {
        let browser = Browser::start(pages, answer);
        assert_fails(&browser.run(&["x"]), 1, "browser", message);
    }
}

#[test]
fn not_a_browser() {
    let browser = Browser::start(json!({"not": "a list"}), seven);
    assert_fails(&browser.run(&["1"]), 1, "no_browser", "isn't a browser's");

    // Something else entirely, like an SSH server.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port().to_string();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.write_all(b"SSH-2.0-x\r\n");
            // Closing with something unread could reset the connection and lose the line above.
            let _ = std::io::copy(&mut stream, &mut std::io::sink());
        }
    });
    let o = pagerun(&["--port", &port, "1"]).output().expect("run");
    assert_fails(&o, 1, "no_browser", "doesn't speak HTTP");
}

#[test]
fn nothing_listening() {
    // Port 1 needs special rights to listen on, and nothing uses it.
    let o = pagerun(&["--port", "1", "1"]).output().expect("run");
    assert_fails(&o, 1, "no_browser", "--remote-debugging-port=1");
}

#[test]
fn closed_pipe_exits_zero() {
    let browser = Browser::start(one_page(), |_, _| value("z".repeat(1_000_000).into()));
    let mut child = browser.command(&["x"]).spawn().expect("spawn");
    drop(child.stdout.take());
    let o = child.wait_with_output().expect("wait");
    assert_ok(&o, "");
}

#[test]
fn help() {
    for flag in ["-h", "--help"] {
        let o = pagerun(&[flag]).output().expect("run");
        assert_eq!(o.status.code(), Some(0));
        assert!(o.stderr.is_empty());
        let out = String::from_utf8(o.stdout).expect("utf-8");
        for flag in ["--page", "--port", "--screenshot", "--timeout"] {
            assert!(out.contains(flag));
        }
    }
}

#[test]
fn usage_errors() {
    for (args, message) in [
        (&["--nope"][..], "unknown flag --nope"),
        (&["1", "2"], "only one script"),
        (&["--page"], "--page needs"),
        (&["--page", " "], "--page needs"),
        (&["--port", "0"], "--port needs"),
        (&["--port", "example.com:9222"], "Only this computer"),
        (&["--screenshot"], "--screenshot needs"),
        (&["--timeout", "0"], "--timeout needs"),
        (&["--timeout", "soon"], "--timeout needs"),
    ] {
        let o = pagerun(args).output().expect("run");
        assert_fails(&o, 2, "usage", message);
    }
}
