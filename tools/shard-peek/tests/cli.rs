use std::fs;
use std::io::{BufRead, BufReader, Write};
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

/// A folder with the two files the TOOL.md examples use.
fn examples(test: &str) -> PathBuf {
    let d = dir(test);
    put(&d, "a.txt", "one\ntwo\nthree\nfour\n");
    put(&d, "b.txt", "red\r\ngreen\r\n");
    d
}

fn run(dir: &Path, args: &[&str], input: impl AsRef<[u8]>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-peek"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-peek");
    // With arguments it never reads stdin, so this write is allowed to fail.
    let _ = child.stdin.take().expect("stdin").write_all(input.as_ref());
    child.wait_with_output().expect("wait for shard-peek")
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
fn assert_fails(o: &Output, out: &str, err: &str) {
    assert_eq!(stderr(o), format!("{err}\n"));
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stdout(o), out);
}

#[test]
fn prints_ranges_in_the_order_given() {
    let d = examples("order");
    let o = run(&d, &["a.txt:2-3", "b.txt:2-9", "a.txt:1"], "");
    assert_ok(
        &o,
        "== a.txt:2-3\n2\ttwo\n3\tthree\n== b.txt:2-9\n2\tgreen\n-- file ends at line 2\n== a.txt:1\n1\tone\n",
    );
}

#[test]
fn reads_specs_from_stdin() {
    let d = examples("stdin");
    let o = run(&d, &["--json"], "a.txt:4\nb.txt:1\n");
    assert_ok(
        &o,
        "{\"file\":\"a.txt\",\"line\":4,\"text\":\"four\"}\n{\"file\":\"b.txt\",\"line\":1,\"text\":\"red\"}\n",
    );
    let o = run(&d, &[], "\u{feff}a.txt:4\r\n\r\n  a.txt:1  ");
    assert_ok(&o, "== a.txt:4\n4\tfour\n== a.txt:1\n1\tone\n");
    assert_ok(&run(&d, &[], ""), "");
}

#[test]
fn arguments_win_over_stdin() {
    let d = examples("args_win");
    assert_ok(&run(&d, &["a.txt:1"], "nope\n"), "== a.txt:1\n1\tone\n");
}

#[test]
fn open_ranges_run_to_the_end() {
    let d = examples("open");
    assert_ok(
        &run(&d, &["a.txt:3-"], ""),
        "== a.txt:3-\n3\tthree\n4\tfour\n",
    );
    assert_ok(
        &run(&d, &["a.txt:5-"], ""),
        "== a.txt:5-\n-- file ends at line 4\n",
    );
}

#[test]
fn says_where_the_file_ends() {
    let d = examples("past_end");
    put(&d, "empty", "");
    put(&d, "bare", "x");
    assert_ok(
        &run(&d, &["a.txt:4-4", "a.txt:90-99", "empty:1", "bare:1-2"], ""),
        "== a.txt:4-4\n4\tfour\n== a.txt:90-99\n-- file ends at line 4\n== empty:1\n-- file is empty\n== bare:1-2\n1\tx\n-- file ends at line 1\n",
    );
    assert_ok(
        &run(&d, &["-j", "a.txt:4-5"], ""),
        "{\"file\":\"a.txt\",\"line\":4,\"text\":\"four\"}\n{\"file\":\"a.txt\",\"ends_at\":4}\n",
    );
}

#[test]
fn absolute_paths_work() {
    // On Windows this is a path like C:\x\a.txt.
    let d = examples("absolute");
    let path = d.join("a.txt");
    let spec = format!("{}:1", path.display());
    let expected = format!("== {spec}\n1\tone\n");
    assert_ok(&run(&d, &[&spec], ""), &expected);
    assert_ok(&run(&d, &[], format!("{spec}\n")), &expected);
}

#[cfg(windows)]
#[test]
fn git_bash_drive_paths_work() {
    let d = examples("git_bash");
    let path = d.join("a.txt").display().to_string().replace('\\', "/");
    let (drive, rest) = path.split_once(':').expect("a drive");
    let spec = format!("/{}{rest}:1", drive.to_lowercase());
    assert_ok(&run(&d, &[&spec], ""), &format!("== {spec}\n1\tone\n"));
}

#[test]
fn cuts_long_lines_and_says_so() {
    let d = examples("cut");
    assert_ok(
        &run(&d, &["-m", "3", "a.txt:3"], ""),
        "== a.txt:3\n3\tthr [cut, 3 of 5 bytes]\n",
    );
    assert_ok(
        &run(&d, &["-m", "3", "-j", "a.txt:3"], ""),
        "{\"file\":\"a.txt\",\"line\":3,\"text\":\"thr\",\"cut_from\":5}\n",
    );

    // Longer than the read buffer, and the line after it is still right.
    let long = "x".repeat(200_000);
    put(&d, "long", format!("{long}\r\nnext\n"));
    assert_ok(
        &run(&d, &["long:1-2"], ""),
        &format!(
            "== long:1-2\n1\t{} [cut, 500 of 200000 bytes]\n2\tnext\n",
            &long[..500]
        ),
    );
    assert_ok(
        &run(&d, &["--max-bytes", "0", "long:1"], ""),
        &format!("== long:1\n1\t{long}\n"),
    );
}

#[test]
fn a_line_at_the_limit_is_not_cut() {
    let d = dir("limit");
    put(&d, "f", "abc\r\nabcd\n");
    assert_ok(
        &run(&d, &["-m", "3", "f:1-2"], ""),
        "== f:1-2\n1\tabc\n2\tabc [cut, 3 of 4 bytes]\n",
    );
}

#[test]
fn never_cuts_inside_a_character() {
    let d = dir("char");
    put(&d, "f", "aāb\n😀😀\n");
    assert_ok(
        &run(&d, &["-m", "2", "f:1"], ""),
        "== f:1\n1\ta [cut, 1 of 4 bytes]\n",
    );
    assert_ok(
        &run(&d, &["-m", "3", "f:1"], ""),
        "== f:1\n1\taā [cut, 3 of 4 bytes]\n",
    );
    assert_ok(
        &run(&d, &["-m", "7", "f:2"], ""),
        "== f:2\n2\t😀 [cut, 4 of 8 bytes]\n",
    );
}

#[test]
fn strips_the_bom_and_replaces_bad_bytes() {
    let d = dir("bytes");
    put(&d, "f", b"\xef\xbb\xbfone\na\xffb\nc\rd\r\n");
    assert_ok(
        &run(&d, &["f:1-3"], ""),
        "== f:1-3\n1\tone\n2\ta\u{fffd}b\n3\tc\rd\n",
    );
}

#[test]
fn a_failed_spec_does_not_stop_the_rest() {
    let d = examples("failures");
    put(&d, "bin", b"a\0b\n");
    assert_fails(
        &run(&d, &["nope.txt:1-5", "a.txt:1"], ""),
        "== a.txt:1\n1\tone\n",
        r#"{"tool":"shard-peek","error":"read_file","message":"nope.txt: no such file"}"#,
    );
    assert_fails(
        &run(&d, &[], "a.txt:1\nbin:1\nwhat\n.:1\na.txt:2\n"),
        "== a.txt:1\n1\tone\n== a.txt:2\n2\ttwo\n",
        r#"{"tool":"shard-peek","error":"not_text","message":"bin: has NUL bytes, so it isn't UTF-8 text; what: not <file>:<start>-<end>, <file>:<line> or <file>:<start>-; .: is a folder","line":2}"#,
    );
    let err = stderr(&run(&d, &[], "a.txt\n"));
    assert!(err.contains("\"error\":\"bad_spec\""), "{err}");
    assert!(err.contains("\"line\":1"), "{err}");
}

#[test]
fn unreadable_stdin_is_an_error() {
    let d = examples("bad_stdin");
    let o = run(&d, &[], b"a.txt:1\n\xff\xfe\n");
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stdout(&o), "== a.txt:1\n1\tone\n");
    let err = stderr(&o);
    assert!(err.contains("\"error\":\"read\""), "{err}");
    assert!(err.contains("\"line\":2"), "{err}");
}

#[test]
fn usage_errors_exit_2() {
    let d = examples("usage");
    for args in [
        &["--nope", "a.txt:1"][..],
        &["-m"],
        &["-m", "x", "a.txt:1"],
        &["-m", "-1", "a.txt:1"],
        &["a.txt"],
        &["a.txt:"],
        &["a.txt:-3"],
        &["a.txt:+3"],
        &["a.txt:0-3"],
        &["a.txt:3-2"],
        &["a.txt:1-2-3"],
        &["a.txt:99999999999999999999"],
        &[":1"],
        &["C:\\x\\a.txt"],
        &["a.txt:1", "bad"],
    ] {
        let o = run(&d, args, "");
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert_eq!(stdout(&o), "", "{args:?}");
        let err = stderr(&o);
        assert_eq!(err.lines().count(), 1, "{err}");
        assert!(
            err.starts_with("{\"tool\":\"shard-peek\",\"error\":\"usage\""),
            "{err}"
        );
    }
}

#[test]
fn a_closed_pipe_is_fine() {
    let d = dir("pipe");
    put(&d, "f", "some text\n".repeat(200_000));
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-peek"))
        .arg("f:1-")
        .current_dir(&d)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-peek");
    let mut first = String::new();
    BufReader::new(child.stdout.take().expect("stdout"))
        .read_line(&mut first)
        .expect("read a line");
    assert_eq!(first, "== f:1-\n");
    let o = child.wait_with_output().expect("wait for shard-peek");
    assert_eq!(stderr(&o), "");
    assert_eq!(o.status.code(), Some(0));
}

#[test]
fn help_goes_to_stdout() {
    let o = run(Path::new("."), &["--help"], "");
    assert_eq!(o.status.code(), Some(0));
    assert!(stdout(&o).starts_with("shard-peek:"));
}
