use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A fresh folder for one test, inside cargo's own target folder.
fn dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

fn put(dir: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    fs::write(dir.join(name), bytes).expect("write test file");
}

fn get(dir: &Path, name: &str) -> Vec<u8> {
    fs::read(dir.join(name)).expect("read test file")
}

fn run(dir: &Path, args: &[&str], input: impl AsRef<[u8]>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-swap"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-swap");
    // A usage error exits without reading stdin, so this write is allowed to fail.
    let _ = child.stdin.take().expect("stdin").write_all(input.as_ref());
    child.wait_with_output().expect("wait for shard-swap")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[track_caller]
fn assert_ok(o: &Output, out: &str) {
    assert_eq!(stderr(o), "");
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(stdout(o), out);
}

#[track_caller]
fn assert_fails(o: &Output, kind: &str, line: usize) {
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stdout(o), "");
    let err = stderr(o);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.contains("\"tool\":\"shard-swap\""), "{err}");
    assert!(err.contains(&format!("\"error\":\"{kind}\"")), "{err}");
    assert!(err.contains(&format!("\"line\":{line}")), "{err}");
}

/// Runs one edit on a file with these bytes and gives back the bytes it ends up with.
fn edit(test: &str, before: &[u8], old_new: &str) -> Vec<u8> {
    let d = dir(test);
    put(&d, "f", before);
    let o = run(&d, &[], format!("{{\"file\":\"f\",{old_new}}}\n"));
    assert_eq!(stderr(&o), "");
    get(&d, "f")
}

const TOML: &str = "port = 80\nhost = \"a\"\n";
const NOTES: &str = "Runs on port 80.\n";

#[test]
fn example_dry_run_checks_and_writes_nothing() {
    for flag in ["-n", "--dry-run"] {
        let d = dir(&format!("dry{flag}"));
        put(&d, "app.toml", TOML);
        put(&d, "notes.md", NOTES);
        let edits = r#"{"file":"app.toml","old":"port = 80","new":"port = 8080"}
{"file":"notes.md","old":"port 80","new":"port 8080"}
{"file":"app.toml","old":"host = \"a\"\n","new":""}
"#;
        let records = "{\"file\":\"app.toml\",\"edits\":2,\"replacements\":2}\n{\"file\":\"notes.md\",\"edits\":1,\"replacements\":1}\n";
        assert_ok(&run(&d, &[flag], edits), records);
        assert_eq!(get(&d, "app.toml"), TOML.as_bytes());
        assert_eq!(get(&d, "notes.md"), NOTES.as_bytes());

        assert_ok(&run(&d, &[], edits), records);
        assert_eq!(get(&d, "app.toml"), b"port = 8080\n");
        assert_eq!(get(&d, "notes.md"), b"Runs on port 8080.\n");
    }
}

#[test]
fn example_count_replaces_every_match() {
    let d = dir("count");
    put(&d, "app.toml", TOML);
    let o = run(
        &d,
        &[],
        "{\"file\":\"app.toml\",\"old\":\"o\",\"new\":\"0\",\"count\":2}\n",
    );
    assert_ok(
        &o,
        "{\"file\":\"app.toml\",\"edits\":1,\"replacements\":2}\n",
    );
    assert_eq!(get(&d, "app.toml"), b"p0rt = 80\nh0st = \"a\"\n");
}

#[test]
fn example_no_match_names_the_edit() {
    let d = dir("no_match");
    put(&d, "notes.md", NOTES);
    let o = run(
        &d,
        &[],
        "{\"file\":\"notes.md\",\"old\":\"port 81\",\"new\":\"port 82\"}\n",
    );
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        stderr(&o),
        "{\"tool\":\"shard-swap\",\"error\":\"no_match\",\"message\":\"old text not found in notes.md\",\"line\":1,\"file\":\"notes.md\"}\n"
    );
}

#[test]
fn one_bad_edit_means_no_files_change() {
    let d = dir("all_or_nothing");
    put(&d, "a", "one\n");
    put(&d, "b", "two two\n");
    let good = r#"{"file":"a","old":"one","new":"1"}"#;
    for (bad, kind) in [
        (r#"{"file":"b","old":"three","new":"3"}"#, "no_match"),
        (r#"{"file":"b","old":"two","new":"2"}"#, "wrong_count"),
        (
            r#"{"file":"b","old":"two","new":"2","count":3}"#,
            "wrong_count",
        ),
        (r#"{"file":"missing","old":"x","new":"y"}"#, "read_file"),
        ("nope", "invalid_json"),
        (r#"["b","two","2"]"#, "bad_edit"),
        (r#"{"file":"b","old":"two"}"#, "bad_edit"),
        (r#"{"file":"b","old":2,"new":"2"}"#, "bad_edit"),
        (r#"{"file":"b","old":"","new":"2"}"#, "bad_edit"),
        (r#"{"file":"b","old":"two","new":"two"}"#, "bad_edit"),
        (r#"{"file":"b","old":"a\n","new":"a\r\n"}"#, "bad_edit"),
        (
            r#"{"file":"b","old":"two","new":"2","count":0}"#,
            "bad_edit",
        ),
        (
            r#"{"file":"b","old":"two","new":"2","count":"2"}"#,
            "bad_edit",
        ),
        (
            r#"{"file":"b","old":"two","new":"2","expect":2}"#,
            "bad_edit",
        ),
    ] {
        let o = run(&d, &[], format!("{good}\n\n{bad}\n"));
        assert_fails(&o, kind, 3);
        assert_eq!(get(&d, "a"), b"one\n");
        assert_eq!(get(&d, "b"), b"two two\n");
    }
}

#[test]
fn a_file_that_cannot_be_written_means_no_files_change() {
    let d = dir("readonly");
    put(&d, "a", "one");
    put(&d, "b", "two");
    let writable = fs::metadata(d.join("b")).expect("metadata").permissions();
    let mut readonly = writable.clone();
    readonly.set_readonly(true);
    fs::set_permissions(d.join("b"), readonly).expect("set read only");
    // Root can write to read-only files, so there's nothing to test there.
    let is_enforced = fs::OpenOptions::new()
        .write(true)
        .open(d.join("b"))
        .is_err();
    let o = run(
        &d,
        &[],
        "{\"file\":\"a\",\"old\":\"one\",\"new\":\"1\"}\n{\"file\":\"b\",\"old\":\"two\",\"new\":\"2\"}\n",
    );
    fs::set_permissions(d.join("b"), writable).expect("set writable");
    if is_enforced {
        assert_fails(&o, "write_file", 2);
        assert_eq!(get(&d, "a"), b"one");
        assert_eq!(get(&d, "b"), b"two");
    }
}

#[test]
fn edits_to_one_file_apply_in_order() {
    let d = dir("in_order");
    fs::create_dir(d.join("sub")).expect("create sub");
    put(&d, "f", "a");
    // The second spelling is the same file, so it has to see the first edit.
    let o = run(
        &d,
        &[],
        "{\"file\":\"f\",\"old\":\"a\",\"new\":\"b\"}\n{\"file\":\"sub/../f\",\"old\":\"b\",\"new\":\"c\"}\n",
    );
    assert_ok(&o, "{\"file\":\"f\",\"edits\":2,\"replacements\":2}\n");
    assert_eq!(get(&d, "f"), b"c");
}

#[test]
fn edits_that_cancel_out_give_no_record() {
    let d = dir("cancel");
    put(&d, "f", "a");
    let o = run(
        &d,
        &[],
        "{\"file\":\"f\",\"old\":\"a\",\"new\":\"b\"}\n{\"file\":\"f\",\"old\":\"b\",\"new\":\"a\"}\n",
    );
    assert_ok(&o, "");
}

#[test]
fn matches_across_either_line_ending_and_keeps_the_files_own() {
    let lf = r#""old":"a\nb\n","new":"a\nx\ny\n""#;
    let crlf = r#""old":"a\r\nb\r\n","new":"a\r\nx\r\ny\r\n""#;
    for (i, e) in [lf, crlf].into_iter().enumerate() {
        assert_eq!(
            edit(&format!("eol_crlf{i}"), b"a\r\nb\r\nc\r\n", e),
            b"a\r\nx\r\ny\r\nc\r\n"
        );
        assert_eq!(
            edit(&format!("eol_lf{i}"), b"a\nb\nc\n", e),
            b"a\nx\ny\nc\n"
        );
    }
}

#[test]
fn inserted_lines_copy_the_nearest_ending() {
    let e = r#""old":"b","new":"x\ny""#;
    assert_eq!(edit("ins_next", b"a\nb\r\n", e), b"a\nx\r\ny\r\n");
    assert_eq!(edit("ins_prev", b"a\r\nb", e), b"a\r\nx\r\ny");
    assert_eq!(edit("ins_none", b"b", e), b"x\ny");
    assert_eq!(
        edit("ins_none_crlf", b"b", r#""old":"b","new":"x\r\ny""#),
        b"x\r\ny"
    );
}

#[test]
fn mixed_endings_stay_where_they_were() {
    // Shared text at both ends is left alone.
    assert_eq!(
        edit(
            "mixed_ends",
            b"a\r\nb\nc\r\nd",
            r#""old":"a\nb\nc\nd","new":"a\nB\nc\nd""#
        ),
        b"a\r\nB\nc\r\nd"
    );
    // Inside the changed part they line up in order, and extras copy the last.
    assert_eq!(
        edit(
            "mixed_middle",
            b"1\r\nmid\n2",
            r#""old":"1\nmid\n2","new":"one\nmid\ntwo\nthree""#
        ),
        b"one\r\nmid\ntwo\nthree"
    );
}

#[test]
fn a_line_break_at_the_edge_takes_the_whole_crlf() {
    assert_eq!(
        edit("edge_start", b"a\r\nb\r\n", r#""old":"\nb","new":"""#),
        b"a\r\n"
    );
    assert_eq!(
        edit(
            "edge_only",
            b"a\r\nb\r\n",
            r#""old":"\n","new":";","count":2"#
        ),
        b"a;b;"
    );
}

#[test]
fn a_lone_carriage_return_is_not_half_a_crlf() {
    let d = dir("lone_cr");
    put(&d, "f", "a\r\n");
    let o = run(&d, &[], "{\"file\":\"f\",\"old\":\"a\\r\",\"new\":\"b\"}\n");
    assert_fails(&o, "no_match", 1);
}

#[test]
fn keeps_bom_and_invalid_utf8() {
    assert_eq!(
        edit(
            "bom",
            b"\xEF\xBB\xBFfirst \xFF\x00 end",
            r#""old":"first","new":"m\u0101""#
        ),
        b"\xEF\xBB\xBFm\xC4\x81 \xFF\x00 end"
    );
}

#[test]
fn overlapping_matches_are_refused() {
    let d = dir("overlap");
    put(&d, "f", "}\n}\n}\n");
    let o = run(
        &d,
        &[],
        "{\"file\":\"f\",\"old\":\"}\\n}\\n\",\"new\":\"}\\n\"}\n",
    );
    assert_fails(&o, "overlap", 1);
    assert_eq!(get(&d, "f"), b"}\n}\n}\n");
}

#[test]
fn input_can_have_a_bom_crlf_and_no_final_line_break() {
    let d = dir("input_forms");
    put(&d, "f", "a b");
    let o = run(
        &d,
        &[],
        b"\xEF\xBB\xBF{\"file\":\"f\",\"old\":\"a\",\"new\":\"1\"}\r\n{\"file\":\"f\",\"old\":\"b\",\"new\":\"2\"}",
    );
    assert_ok(&o, "{\"file\":\"f\",\"edits\":2,\"replacements\":2}\n");
    assert_eq!(get(&d, "f"), b"1 2");
}

#[test]
fn input_that_is_not_utf8_fails() {
    let d = dir("input_not_utf8");
    assert_fails(&run(&d, &[], b"\n\xFF\n"), "read", 2);
}

#[test]
fn no_edits_is_fine() {
    assert_ok(&run(&dir("empty"), &[], ""), "");
}

#[test]
fn usage_errors_exit_2() {
    let d = dir("usage");
    for args in [&["--nope"][..], &["file.txt"], &["-"]] {
        let o = run(&d, args, "");
        assert_eq!(o.status.code(), Some(2));
        assert_eq!(stdout(&o), "");
        let err = stderr(&o);
        assert!(err.contains("\"tool\":\"shard-swap\""), "{err}");
        assert!(err.contains("\"error\":\"usage\""), "{err}");
    }
}

#[test]
fn help_goes_to_stdout() {
    for flag in ["-h", "--help"] {
        let o = run(&dir(&format!("help{flag}")), &[flag], "");
        assert_eq!(o.status.code(), Some(0));
        assert!(stdout(&o).starts_with("shard-swap:"));
    }
}
