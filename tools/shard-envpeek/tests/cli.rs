use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A fresh folder for one test, inside cargo's own target folder.
fn dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("envpeek-{test}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

fn put(dir: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    fs::write(dir.join(name), bytes).expect("write test file");
}

fn run_in(dir: &Path, args: &[&str], input: impl AsRef<[u8]>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-envpeek"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-envpeek");
    // With files it never reads stdin, so this write is allowed to fail.
    let _ = child.stdin.take().expect("stdin").write_all(input.as_ref());
    child.wait_with_output().expect("wait for shard-envpeek")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Runs it on stdin, checks it went well and gives back stdout.
#[track_caller]
fn peek(input: impl AsRef<[u8]>) -> String {
    let o = run_in(Path::new(env!("CARGO_TARGET_TMPDIR")), &[], input);
    assert_eq!(stderr(&o), "");
    assert_eq!(o.status.code(), Some(0));
    stdout(&o)
}

#[track_caller]
fn assert_shown(key: &str, value: &str) {
    assert_eq!(
        peek(format!("{key}={value}\n")),
        format!("{{\"line\":1,\"key\":\"{key}\",\"state\":\"set\",\"value\":\"{value}\"}}\n")
    );
}

#[track_caller]
fn assert_hidden(key: &str, value: &str) {
    assert_eq!(
        peek(format!("{key}='{value}'\n")),
        format!("{{\"line\":1,\"key\":\"{key}\",\"state\":\"hidden\"}}\n"),
        "{value}"
    );
    let unquoted = peek(format!("{key}={value}\n"));
    assert!(unquoted.contains("\"state\":\"hidden\""), "{unquoted}");
    assert!(!unquoted.contains("\"value\""), "{unquoted}");
}

#[track_caller]
fn assert_fails(o: &Output, code: i32, out: &str, err: &str) {
    assert_eq!(stderr(o), format!("{err}\n"));
    assert_eq!(o.status.code(), Some(code));
    assert_eq!(stdout(o), out);
}

const APP_ENV: &str = r#"# local settings
PORT=3000
NODE_ENV=development
APP_URL=http://localhost:3000/api
DATABASE_URL=postgres://ana:hunter2@localhost:5432/app
API_KEY="not-a-real-key"
SENTRY_DSN=
PORT=4000
GREETING="hello
"#;

#[test]
fn example_whole_file() {
    let d = dir("whole");
    put(&d, "app.env", APP_ENV);
    let o = run_in(&d, &["app.env"], "");
    assert_eq!(stderr(&o), "");
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(
        stdout(&o),
        r#"{"file":"app.env","line":2,"key":"PORT","state":"set","value":"3000","problems":["duplicate_key"]}
{"file":"app.env","line":3,"key":"NODE_ENV","state":"set","value":"development"}
{"file":"app.env","line":4,"key":"APP_URL","state":"set","value":"http://localhost:3000/api"}
{"file":"app.env","line":5,"key":"DATABASE_URL","state":"hidden"}
{"file":"app.env","line":6,"key":"API_KEY","state":"hidden"}
{"file":"app.env","line":7,"key":"SENTRY_DSN","state":"empty"}
{"file":"app.env","line":8,"key":"PORT","state":"set","value":"4000","problems":["duplicate_key"]}
{"file":"app.env","line":9,"key":"GREETING","state":"hidden","problems":["unclosed_quote"]}
"#
    );
}

#[test]
fn example_key_patterns() {
    let d = dir("patterns");
    put(&d, "app.env", APP_ENV);
    let expected = r#"{"file":"app.env","line":4,"key":"APP_URL","state":"set","value":"http://localhost:3000/api"}
{"file":"app.env","line":5,"key":"DATABASE_URL","state":"hidden"}
{"file":"app.env","line":6,"key":"API_KEY","state":"hidden"}
"#;
    let long = run_in(&d, &["app.env", "--key", "*_url", "--key", "api_key"], "");
    let short = run_in(&d, &["-k", "*_URL", "-k", "A*K*Y", "app.env"], "");
    assert_eq!(stdout(&long), expected);
    assert_eq!(stdout(&short), expected);
}

#[test]
fn example_stdin() {
    assert_eq!(
        peek("DEBUG=true\nTOKEN=12345\n"),
        "{\"line\":1,\"key\":\"DEBUG\",\"state\":\"set\",\"value\":\"true\"}\n{\"line\":2,\"key\":\"TOKEN\",\"state\":\"hidden\"}\n"
    );
}

#[test]
fn example_missing_file() {
    let o = run_in(&dir("missing"), &["nope.env"], "");
    assert_fails(
        &o,
        1,
        "",
        r#"{"tool":"shard-envpeek","error":"read_file","message":"nope.env: no such file"}"#,
    );
}

#[test]
fn a_pattern_covers_the_whole_key() {
    let d = dir("glob");
    let lines = |pattern: &str| {
        let o = run_in(&d, &["-k", pattern], "ABA=1\nABAB=1\nXABA=1\n!!\n");
        assert_eq!(o.status.code(), Some(0));
        stdout(&o)
            .lines()
            .map(|l| l["{\"line\":".len()..].chars().next().expect("line"))
            .collect::<String>()
    };
    assert_eq!(lines("aba"), "1");
    assert_eq!(lines("aba*"), "12");
    assert_eq!(lines("*aba"), "13");
    assert_eq!(lines("*ab*ab*"), "2");
    // The two parts may not share a character.
    assert_eq!(lines("aba*ba"), "");
    assert_eq!(lines("nope"), "");
    // Records with no key are left out as soon as there's a pattern.
    assert_eq!(lines("*"), "123");
}

#[test]
fn shows_harmless_values() {
    for value in [
        "true",
        "FALSE",
        "yes",
        "off",
        "0",
        "3000",
        "999999",
        "0.25",
        "localhost",
        "localhost:5432",
        "127.0.0.1",
        "0.0.0.0:80",
        "[::1]:80",
        "http://localhost",
        "http://localhost:3000/",
        "https://127.0.0.1:8443/api/v1/my-app",
        "postgres://localhost:5432/app_test",
        "redis://localhost:6379/0",
        "ws://[::1]:9000",
    ] {
        assert_shown("SETTING", value);
    }
}

#[test]
fn hides_everything_else_whatever_the_key() {
    for value in [
        "hunter2",
        "changeme",
        "truest",
        "production",
        "1234567",
        "4111111111111111",
        "012345",
        "0x1F",
        "1e5",
        "-5",
        "+6421",
        "1.2.3",
        "1234.567",
        "1.",
        ".5",
        "a b",
        "true false",
        "$OTHER",
        "${OTHER}",
        "日本語",
        "me@example.com",
        "db.internal:5432",
        "localhost.example.com",
        "localhost:hunter2",
        "localhost:123456",
        "localhost:",
        "https://example.com",
        "-----BEGIN X-----abc-----END X-----",
        "{\"a\":1}",
    ] {
        assert_hidden("SETTING", value);
    }
}

#[test]
fn hides_local_urls_that_could_hold_a_secret() {
    for value in [
        "postgres://ana:hunter2@localhost:5432/app",
        "http://ana@localhost",
        "http://localhost@example.com",
        "http://localhost:hunter2@example.com",
        "http://localhost:3000/?token=abc",
        "http://localhost:3000?a",
        "http://localhost/a%40b",
        "http://localhost/hook/T0A1B2C3",
        "http://localhost/hook/a1b2c3d4",
        "http://localhost/abcdefghijklmnopqrstuvwxyz",
        "http://localhost.example.com",
        "http://localhost:3000\\\\ana",
        "http://localhost,http://ana:hunter2@db",
        "hunter2://localhost",
        "http:localhost",
        "jdbc:postgresql://localhost/app",
    ] {
        assert_hidden("SETTING", value);
    }
    let fragment = peek("U=http://localhost/#hunter2\n");
    assert_eq!(
        fragment,
        "{\"line\":1,\"key\":\"U\",\"state\":\"hidden\",\"problems\":[\"unquoted_hash\"]}\n"
    );
}

#[test]
fn hides_harmless_values_when_the_key_looks_secret() {
    for key in [
        "SECRET",
        "API_KEY",
        "apiKey",
        "apikey",
        "DB_PASSWORD",
        "dbPass",
        "DB_PASSWD",
        "MYSQL_PWD",
        "DBPW",
        "GITHUB_TOKEN",
        "MAX_TOKENS",
        "BASIC_AUTH",
        "AWS_CREDENTIALS",
        "PRIVATE_ID",
        "SENTRY_DSN",
        "SESSION_ID",
        "SLACK_WEBHOOK",
        "PIN",
        "DOOR_PIN2",
        "doorPin",
        "door.pin",
        "door-pin",
        "GH_PAT",
        "OTP",
    ] {
        for value in ["true", "1234", "localhost", "http://localhost:3000"] {
            assert_hidden(key, value);
        }
    }
}

#[test]
fn ordinary_words_do_not_make_a_key_secret() {
    for key in ["SHIPPING", "ROOT_PATH", "BOT_PORT", "PING_MS", "CLASS_NAME"] {
        assert_shown(key, "10");
    }
}

#[test]
fn shows_common_names_only_for_keys_that_hold_one() {
    assert_shown("NODE_ENV", "production");
    assert_shown("appEnv", "Test");
    assert_shown("LOG_LEVEL", "debug");
    assert_shown("RUST_LOG", "info");
    assert_hidden("ENV", "hunter2");
    assert_hidden("ENV_OWNER", "test");
    assert_hidden("SECRET_ENV", "test");
    assert_hidden("DB", "test");
}

#[test]
fn reads_the_usual_syntax() {
    assert_eq!(
        peek("\u{feff}export A=1\r\n\r\n  B = 2 # hunter2\r\nC=\"3\" # hunter2\nD='4'#x\nE=`5`\nexport\tF=6\n# G=7\nexport=8"),
        r#"{"line":1,"key":"A","state":"set","value":"1"}
{"line":3,"key":"B","state":"set","value":"2"}
{"line":4,"key":"C","state":"set","value":"3"}
{"line":5,"key":"D","state":"set","value":"4"}
{"line":6,"key":"E","state":"set","value":"5"}
{"line":7,"key":"F","state":"set","value":"6"}
{"line":9,"key":"export","state":"set","value":"8"}
"#
    );
}

#[test]
fn empty_is_not_hidden() {
    assert_eq!(
        peek("A=\nTOKEN=\"\"\nC= # note\nD=''\nE=\" \"\n"),
        r#"{"line":1,"key":"A","state":"empty"}
{"line":2,"key":"TOKEN","state":"empty"}
{"line":3,"key":"C","state":"empty"}
{"line":4,"key":"D","state":"empty"}
{"line":5,"key":"E","state":"hidden"}
"#
    );
    assert_eq!(peek(""), "");
}

#[test]
fn quoted_values_can_run_over_lines() {
    assert_eq!(
        peek("A=\"one\nINNER=1\n\\\" two\n\" # note\nB=1\n"),
        "{\"line\":1,\"key\":\"A\",\"state\":\"hidden\"}\n{\"line\":5,\"key\":\"B\",\"state\":\"set\",\"value\":\"1\"}\n"
    );
}

#[test]
fn flags_broken_quoting() {
    assert_eq!(
        peek("A=\"hunter2\nB=\"hunter2\"\nC='1'hunter2\nD=hunter2'\nE=true#hunter2\nF=#hunter2\nG='hunter2\nH=2\n"),
        r#"{"line":1,"key":"A","state":"hidden","problems":["unclosed_quote"]}
{"line":2,"key":"B","state":"hidden"}
{"line":3,"key":"C","state":"hidden","problems":["text_after_quote"]}
{"line":4,"key":"D","state":"hidden","problems":["stray_quote"]}
{"line":5,"key":"E","state":"hidden","problems":["unquoted_hash"]}
{"line":6,"key":"F","state":"hidden","problems":["unquoted_hash"]}
{"line":7,"key":"G","state":"hidden","problems":["unclosed_quote"]}
{"line":8,"key":"H","state":"set","value":"2"}
"#
    );
}

#[test]
fn a_lone_quote_is_unclosed_not_empty() {
    assert_eq!(
        peek("A=\"\n"),
        "{\"line\":1,\"key\":\"A\",\"state\":\"hidden\",\"problems\":[\"unclosed_quote\"]}\n"
    );
}

#[test]
fn duplicates_are_per_file_and_case_matters() {
    let d = dir("duplicates");
    put(&d, "a.env", "A=1\nA=hunter2\na=1\n");
    put(&d, "b.env", "A=1\n");
    let o = run_in(&d, &["a.env", "b.env"], "");
    assert_eq!(
        stdout(&o),
        r#"{"file":"a.env","line":1,"key":"A","state":"set","value":"1","problems":["duplicate_key"]}
{"file":"a.env","line":2,"key":"A","state":"hidden","problems":["duplicate_key"]}
{"file":"a.env","line":3,"key":"a","state":"set","value":"1"}
{"file":"b.env","line":1,"key":"A","state":"set","value":"1"}
"#
    );
}

#[test]
fn lines_that_are_not_settings_print_nothing_of_themselves() {
    let nothing = |line: usize| {
        format!(
            "{{\"line\":{line},\"key\":null,\"state\":\"hidden\",\"problems\":[\"not_a_setting\"]}}\n"
        )
    };
    for text in [
        "hunter2",
        "export hunter2",
        "hunter2: true",
        "hunter2 x=true",
        "\"hunter2\"=true",
        "2hunter=true",
        "=hunter2",
        "hunter2==",
        "hün=1",
    ] {
        assert_eq!(peek(text), nothing(1), "{text}");
    }
    // The tail of a base64 value looks like an empty setting.
    assert_eq!(peek("ab/cd\nhunter2=\n"), nothing(1) + &nothing(2));
    let o = peek("A=\"abc\nhunter2=\n");
    assert!(!o.contains("hunter2"), "{o}");
}

#[test]
fn a_key_that_looks_like_a_token_is_not_printed() {
    for key in [
        "ghp_abcdefghij0123456789",
        "deadbeef0123456789abcdef",
        "abcdefghijklmnopqrstuvwxyzabcdefgh",
    ] {
        assert_eq!(
            peek(format!("{key}=1\n")),
            "{\"line\":1,\"key\":null,\"state\":\"hidden\",\"problems\":[\"key_looks_secret\"]}\n"
        );
    }
    assert_shown("NEXT_PUBLIC_ENABLE_EXPERIMENTAL_S3_UPLOADS", "true");
}

#[test]
fn unquoted_pem_lines_are_skipped() {
    let pem = "K=-----BEGIN FAKE-----\nhunter2\nab=\n-----END FAKE-----\nB=1\n";
    let expected = "{\"line\":1,\"key\":\"K\",\"state\":\"hidden\",\"problems\":[\"unquoted_multiline\"]}\n{\"line\":5,\"key\":\"B\",\"state\":\"set\",\"value\":\"1\"}\n";
    assert_eq!(peek(pem), expected);

    // Without its end, only the lines that look like base64 are skipped.
    let endless = "K=-----BEGIN FAKE-----\nhunter2\nab=\n\nB=1\n";
    assert_eq!(peek(endless), expected);

    let unclosed = pem.replace("K=", "K=\"");
    assert_eq!(
        peek(unclosed),
        expected.replace("unquoted_multiline", "unclosed_quote")
    );

    let bare = pem.replace("K=", "");
    assert_eq!(
        peek(bare),
        expected
            .replace("\"K\"", "null")
            .replace("unquoted_multiline", "not_a_setting")
    );
}

#[test]
fn a_value_never_leaks_however_the_line_is_broken() {
    let secret = "Zq9hunter2";
    for before in [
        "",
        "\"",
        "'",
        "`",
        "1 ",
        "true ",
        "#",
        " ",
        "\\",
        "http://localhost/",
    ] {
        for after in [
            "",
            "\"",
            "'",
            "`",
            " #",
            "#",
            "\\\"",
            "\r",
            "=",
            "\nB=\"x\"",
        ] {
            for key in ["A", "NODE_ENV", "API_KEY", "export A", "A B", ""] {
                let input = format!("{key}={before}{secret}{after}\nC=1\n");
                let out = peek(&input);
                assert!(!out.contains("hunter2"), "{input:?} gave {out}");
            }
        }
    }
}

#[test]
fn invalid_utf8_is_hidden_and_does_not_stop_it() {
    assert_eq!(
        peek(b"A=\xff\xfe\nB=1\n"),
        "{\"line\":1,\"key\":\"A\",\"state\":\"hidden\"}\n{\"line\":2,\"key\":\"B\",\"state\":\"set\",\"value\":\"1\"}\n"
    );
}

#[test]
fn failed_files_do_not_stop_the_others() {
    let d = dir("failures");
    put(&d, "a.env", "A=1\n");
    put(&d, "wide.env", b"A\0=\0h\0u\0n\0");
    fs::create_dir(d.join("folder")).expect("create folder");
    let o = run_in(&d, &["nope.env", "wide.env", "folder", "a.env"], "");
    assert_fails(
        &o,
        1,
        "{\"file\":\"a.env\",\"line\":1,\"key\":\"A\",\"state\":\"set\",\"value\":\"1\"}\n",
        r#"{"tool":"shard-envpeek","error":"read_file","message":"nope.env: no such file; wide.env: has NUL bytes, so it isn't UTF-8 text; folder: is a folder"}"#,
    );
    let o = run_in(&d, &[], b"A\0=\0");
    assert_fails(
        &o,
        1,
        "",
        r#"{"tool":"shard-envpeek","error":"not_text","message":"stdin: has NUL bytes, so it isn't UTF-8 text"}"#,
    );
}

#[test]
fn errors_do_not_repeat_a_pasted_secret() {
    let d = dir("pasted");
    let o = run_in(&d, &["TOKEN=hunter2"], "");
    assert_fails(
        &o,
        1,
        "",
        r#"{"tool":"shard-envpeek","error":"read_file","message":"file 1: no such file"}"#,
    );
    let o = run_in(&d, &["a.env", "--password=hunter2"], "");
    assert_fails(
        &o,
        2,
        "",
        r#"{"tool":"shard-envpeek","error":"usage","message":"argument 2 is an unknown flag, see shard-envpeek --help"}"#,
    );
}

#[test]
fn bad_usage() {
    let d = dir("usage");
    for args in [&["--key"][..], &["-k", ""], &["--reveal"], &["-"], &[""]] {
        let o = run_in(&d, args, "A=1\n");
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert_eq!(stdout(&o), "");
        assert!(stderr(&o).starts_with(r#"{"tool":"shard-envpeek","error":"usage","message":""#));
    }
}

#[test]
fn help() {
    for flag in ["-h", "--help"] {
        let o = run_in(&dir("help"), &[flag], "");
        assert_eq!(o.status.code(), Some(0));
        assert!(stdout(&o).starts_with("shard-envpeek: "));
        assert_eq!(stderr(&o), "");
    }
}

#[test]
fn quiet_when_the_pipe_closes() {
    let d = dir("pipe");
    put(&d, "big.env", "A=1\n".repeat(200_000));
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-envpeek"))
        .arg("big.env")
        .current_dir(&d)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-envpeek");
    let mut first = String::new();
    // The reader is dropped at the end of this statement, which closes the pipe.
    BufReader::new(child.stdout.take().expect("stdout"))
        .read_line(&mut first)
        .expect("read a line");
    let o = child.wait_with_output().expect("wait for shard-envpeek");
    assert!(first.contains("\"line\":1,"));
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(stderr(&o), "");
}
