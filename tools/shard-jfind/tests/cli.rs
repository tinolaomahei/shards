use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], input: &str) -> Output {
    run_bytes(args, input.as_bytes())
}

fn run_bytes(args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-jfind"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-jfind");
    // The tool may exit without reading stdin (a file, a usage error), so a failed write is fine.
    let _ = child.stdin.take().expect("stdin").write_all(input);
    child.wait_with_output().expect("wait for shard-jfind")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Runs it, checks it went well and gives back stdout.
fn ok(args: &[&str], input: &str) -> String {
    let o = run(args, input);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert_eq!(stderr(&o), "");
    stdout(&o)
}

fn temp_file(name: &str, content: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, content).expect("write temp file");
    path
}

const LOG: &str =
    "{\"a\":{\"msg\":\"timed out\"}}\n{\"b\":[{\"msg\":\"ok\"}]}\n{\"msg\":\"timed in\"}\n";

#[test]
fn finds_a_key_at_any_depth() {
    assert_eq!(
        ok(
            &["id"],
            r#"{"id":1,"items":[{"id":2,"owner":{"id":"ana"}}]}"#
        ),
        concat!(
            r#"{"line":1,"path":"id","value":1}"#,
            "\n",
            r#"{"line":1,"path":"items.0.id","value":2}"#,
            "\n",
            r#"{"line":1,"path":"items.0.owner.id","value":"ana"}"#,
            "\n",
        )
    );
}

#[test]
fn reads_a_file_and_filters_by_text() {
    let file = temp_file("log.jsonl", LOG);
    let expected = concat!(
        r#"{"line":1,"path":"a.msg","value":"timed out"}"#,
        "\n",
        r#"{"line":3,"path":"msg","value":"timed in"}"#,
        "\n",
    );
    let file = file.to_str().expect("utf-8 path");
    assert_eq!(ok(&["msg", file, "--contains", "timed"], ""), expected);
    assert_eq!(ok(&["-c", "timed", "msg", file], ""), expected);
}

#[test]
fn raw_prints_only_values() {
    assert_eq!(ok(&["-r", "msg"], LOG), "timed out\nok\ntimed in\n");
    assert_eq!(
        ok(
            &["--raw", "a"],
            r#"[{"a":null},{"a":{"b":[1, 2]}},{"a":"x\ny"}]"#
        ),
        "null\n{\"b\":[1,2]}\n\"x\\ny\"\n"
    );
}

#[test]
fn contains_searches_strings_bare_and_the_rest_as_compact_json() {
    let input = r#"[{"a":"say \"hi\""},{"a":{"b": 12}},{"a":true}]"#;
    assert_eq!(ok(&["-r", "-c", "\"hi\"", "a"], input), "say \"hi\"\n");
    assert_eq!(ok(&["-r", "-c", "\"b\":1", "a"], input), "{\"b\":12}\n");
    assert_eq!(ok(&["-r", "-c", "true", "a"], input), "true\n");
    assert_eq!(ok(&["-c", "HI", "a"], input), "");
}

#[test]
fn prints_matches_inside_matches() {
    assert_eq!(
        ok(&["a"], r#"{"a":{"a":1}}"#),
        concat!(
            r#"{"line":1,"path":"a","value":{"a":1}}"#,
            "\n",
            r#"{"line":1,"path":"a.a","value":1}"#,
            "\n",
        )
    );
    // The outer match not containing the text doesn't hide the inner one.
    assert_eq!(ok(&["-r", "-c", "\"", "a"], r#"{"a":[{"a":"\""}]}"#), {
        "[{\"a\":\"\\\"\"}]\n\"\n"
    });
}

#[test]
fn uses_jq_paths_where_jpick_cannot_go() {
    assert_eq!(
        ok(&["port"], r#"{"hosts":{"a.b":{"port":80}},"port":443}"#),
        concat!(
            r#"{"line":1,"path":".hosts[\"a.b\"].port","value":80}"#,
            "\n",
            r#"{"line":1,"path":"port","value":443}"#,
            "\n",
        )
    );
    for (input, path) in [
        (r#"{"a,b":{"k":1}}"#, r#".[\"a,b\"].k"#),
        (r#"{"":{"k":1}}"#, r#".[\"\"].k"#),
        (r#"{" a":{"k":1}}"#, r#".[\" a\"].k"#),
        (r#"{"-a":{"k":1}}"#, r#".[\"-a\"].k"#),
        (r#"{"b":{"-a":{"k":1}}}"#, "b.-a.k"),
        (r#"{"a b":{"0":{"k":1}}}"#, "a b.0.k"),
    ] {
        assert_eq!(
            ok(&["k"], input),
            format!("{{\"line\":1,\"path\":\"{path}\",\"value\":1}}\n")
        );
    }
}

#[test]
fn jq_flag_prints_every_path_for_jq() {
    let expected = "{\"line\":1,\"path\":\".[0].port\",\"value\":80}\n";
    assert_eq!(ok(&["--jq", "port"], r#"[{"port":80}]"#), expected);
    assert_eq!(ok(&["-q", "port"], r#"[{"port":80}]"#), expected);
    assert_eq!(
        ok(&["-q", "k"], r#"{"x_1":[[{"0":{"k":1}}]]}"#),
        "{\"line\":1,\"path\":\".x_1[0][0][\\\"0\\\"].k\",\"value\":1}\n"
    );
}

#[test]
fn reads_documents_over_many_lines() {
    let input = "\u{feff}\r\n{\r\n  \"a\": 1\r\n}\r\n\r\n[\n{\"a\": 2}]{\"a\":3}\n4\n{\"a\":5}";
    assert_eq!(
        ok(&["a"], input),
        concat!(
            r#"{"line":2,"path":"a","value":1}"#,
            "\n",
            r#"{"line":6,"path":"0.a","value":2}"#,
            "\n",
            r#"{"line":7,"path":"a","value":3}"#,
            "\n",
            r#"{"line":9,"path":"a","value":5}"#,
            "\n",
        )
    );
}

#[test]
fn no_match_is_not_an_error() {
    assert_eq!(ok(&["A"], r#"{"a":1}"#), "");
    assert_eq!(ok(&["a"], ""), "");
    assert_eq!(ok(&["a"], " \n 1 \"a\" null"), "");
}

#[test]
fn double_dash_allows_a_key_like_a_flag() {
    assert_eq!(ok(&["-r", "--", "-r"], r#"{"-r":1}"#), "1\n");
}

#[test]
fn bad_json_stops_with_the_line_number() {
    let o = run(&["a"], "{\"a\":1}\n{\"a\":nope}\n{\"a\":3}\n");
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stdout(&o), "{\"line\":1,\"path\":\"a\",\"value\":1}\n");
    let err = stderr(&o);
    assert!(err.contains("\"tool\":\"shard-jfind\""), "{err}");
    assert!(err.contains("\"error\":\"invalid_json\""), "{err}");
    assert!(err.contains("at line 2 column 7"), "{err}");
    assert!(err.ends_with("\"line\":2}\n"), "{err}");

    // Inside a document that starts further down.
    let err = stderr(&run(&["a"], "\n{\n\"a\": 1,\n!\n}"));
    assert!(err.contains("\"line\":4"), "{err}");
}

#[test]
fn broken_input_never_passes_quietly() {
    let deep = "[".repeat(100_000);
    for input in ["{\"a\":1", "1,2", "1{\"a\":1}", "{} x", "}", &deep] {
        let o = run(&["zz"], input);
        assert_eq!(o.status.code(), Some(1));
        assert!(stderr(&o).contains("\"error\":\"invalid_json\""));
    }
    let o = run_bytes(&["a"], b"{\"a\":\"\xff\"}");
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("\"error\":\"invalid_json\""));
}

#[test]
fn reads_values_127_deep() {
    let nested = |n: usize| format!("{}{{\"a\":1}}{}", "[".repeat(n), "]".repeat(n));
    assert_eq!(ok(&["-r", "a"], &nested(126)), "1\n");
    assert_eq!(run(&["a"], &nested(127)).status.code(), Some(1));
}

#[test]
fn unreadable_files_are_reported() {
    for (file, why) in [
        ("no-such-file.json", "no such file"),
        (env!("CARGO_TARGET_TMPDIR"), "is a folder"),
    ] {
        let o = run(&["a", file], "");
        assert_eq!(o.status.code(), Some(1));
        let err = stderr(&o);
        assert!(err.contains("\"error\":\"read_file\""), "{err}");
        assert!(err.contains(why), "{err}");
    }
}

#[test]
fn stops_quietly_when_the_pipe_closes() {
    let input = temp_file("many.jsonl", &"{\"a\":1}\n".repeat(200_000));
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-jfind"))
        .arg("a")
        .arg(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-jfind");
    drop(child.stdout.take());
    let o = child.wait_with_output().expect("wait for shard-jfind");
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(stderr(&o), "");
}

#[test]
fn usage_errors_exit_2() {
    for args in [
        &[][..],
        &["--nope", "a"],
        &["a", "b", "c"],
        &["a", "-c"],
        &["-r", "-q", "a"],
    ] {
        let o = run(args, "");
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert_eq!(stdout(&o), "");
        assert!(stderr(&o).contains("\"error\":\"usage\""));
    }
}

#[test]
fn help_goes_to_stdout() {
    for flag in ["-h", "--help"] {
        assert!(ok(&[flag], "").starts_with("shard-jfind:"));
    }
}
