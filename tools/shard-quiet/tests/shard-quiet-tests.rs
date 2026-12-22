use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A fresh folder for one test, inside cargo's own target folder.
fn dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("quiet")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

/// The stand-in command from examples/fake.rs, which cargo builds next to shard-quiet.
fn fake() -> String {
    let quiet = Path::new(env!("CARGO_BIN_EXE_shard-quiet"));
    let name = format!("fake{}", std::env::consts::EXE_SUFFIX);
    let path = quiet.with_file_name("examples").join(name);
    assert!(
        path.exists(),
        "{path:?} is missing, run cargo test -p shard-quiet"
    );
    path.to_str().expect("utf-8 path").to_string()
}

/// shard-quiet set up to run in `dir`, with its default logs going there too.
fn quiet(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shard-quiet"));
    command
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("TMPDIR", dir)
        .env("TMP", dir)
        .env("TEMP", dir);
    command
}

/// Runs `shard-quiet <options> -- fake <actions>`.
fn run(dir: &Path, options: &[&str], actions: &[&str]) -> Output {
    quiet(dir)
        .args(options)
        .arg("--")
        .arg(fake())
        .args(actions)
        .output()
        .expect("run shard-quiet")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// The record, after checking it's the only thing printed and has the exit code shard-quiet gave.
#[track_caller]
fn record(o: &Output) -> Value {
    assert_eq!(stderr(o), "");
    let out = String::from_utf8(o.stdout.clone()).expect("utf-8");
    assert_eq!(out.lines().count(), 1, "{out}");
    let record: Value = serde_json::from_str(&out).expect("a JSON record");
    assert!(record["ms"].is_u64(), "{out}");
    assert_eq!(record["exit"].as_i64(), o.status.code().map(i64::from));
    record
}

fn log(record: &Value) -> String {
    fs::read_to_string(record["log"].as_str().expect("log path")).expect("read log")
}

#[track_caller]
fn assert_fails(o: &Output, code: i32, kind: &str, message: &str) {
    assert_eq!(o.status.code(), Some(code));
    assert!(o.stdout.is_empty());
    let err: Value = serde_json::from_str(&stderr(o)).expect("a JSON error");
    assert_eq!(err["tool"], "shard-quiet");
    assert_eq!(err["error"], kind);
    let text = err["message"].as_str().expect("message");
    assert!(text.contains(message), "{text}");
}

fn files(dir: &Path) -> usize {
    fs::read_dir(dir).expect("list folder").count()
}

#[test]
fn success_example() {
    let dir = dir("success");
    let o = run(&dir, &[], &["out", "step 1\nstep 2\nall done\n"]);
    let r = record(&o);
    let keys: Vec<_> = r.as_object().expect("object").keys().collect();
    assert_eq!(keys, ["exit", "ms", "log", "lines", "tail"]);
    assert_eq!(r["exit"], 0);
    assert_eq!(r["lines"], 3);
    assert_eq!(r["tail"], json!(["step 2", "all done"]));
    assert_eq!(log(&r), "step 1\nstep 2\nall done\n");
    let path = r["log"].as_str().expect("log path");
    assert!(path.contains("/quiet-fake-") && path.ends_with(".log"));
    assert!(!path.contains('\\'), "{path}");
}

#[test]
fn failure_example() {
    let dir = dir("failure");
    let error = "a.ts(3,7): error TS2322: wrong type";
    let o = run(
        &dir,
        &["--log", "build.log", "--tail", "1"],
        &[
            "out",
            "building\n",
            "err",
            &format!("{error}\n"),
            "out",
            "stopped\n",
            "exit",
            "2",
        ],
    );
    let r = record(&o);
    let keys: Vec<_> = r.as_object().expect("object").keys().collect();
    assert_eq!(
        keys,
        [
            "exit",
            "ms",
            "log",
            "lines",
            "errors_found",
            "errors",
            "tail"
        ]
    );
    assert_eq!(r["exit"], 2);
    assert_eq!(r["lines"], 3);
    assert_eq!(r["errors_found"], 1);
    assert_eq!(r["errors"], json!([{"line": 2, "text": error}]));
    assert_eq!(r["tail"], json!(["stopped"]));
    assert!(Path::new(r["log"].as_str().expect("path")).is_absolute());
    let saved = fs::read_to_string(dir.join("build.log")).expect("read log");
    assert_eq!(saved, format!("building\n{error}\nstopped\n"));
}

#[test]
fn missing_program_example() {
    let dir = dir("missing");
    let o = quiet(&dir)
        .args(["--", "no-such-program"])
        .output()
        .expect("run shard-quiet");
    assert_fails(&o, 1, "not_found", "can't find no-such-program");
    let o = quiet(&dir)
        .arg("npm ci && x")
        .output()
        .expect("run shard-quiet");
    assert_fails(&o, 1, "not_found", "bash -c");
    assert_eq!(files(&dir), 0, "no log left behind");
}

#[test]
fn output_stays_small() {
    let dir = dir("caps");
    let mut input = "error 1\n".to_string();
    input.extend((1..=50).map(|n| format!("error {n}\n")));
    input.push_str(&"x".repeat(200_000));
    // Too long for a Windows command line, so send it through stdin.
    let mut child = quiet(&dir)
        .arg(fake())
        .args(["stdin", "exit", "1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-quiet");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(input.as_bytes()).expect("write stdin");
    drop(stdin);
    let r = record(&child.wait_with_output().expect("wait for shard-quiet"));

    assert_eq!(r["lines"], 52);
    assert_eq!(r["errors_found"], 51);
    let errors = r["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 10);
    assert_eq!(errors[0], json!({"line": 1, "text": "error 1"}));
    // Line 2 is the same text again, so it's skipped.
    assert_eq!(errors[1], json!({"line": 3, "text": "error 2"}));
    let tail = r["tail"].as_array().expect("tail");
    assert_eq!(tail.len(), 10);
    assert_eq!(tail[9], format!("{}...", "x".repeat(300)));
    assert_eq!(log(&r), input);
}

#[test]
fn errors_and_tail_flags() {
    let dir = dir("flags");
    let actions = ["out", "error a\nerror b\nerror c\n", "exit", "1"];
    let r = record(&run(&dir, &["--errors", "1", "--tail", "0"], &actions));
    assert_eq!(r["errors_found"], 3);
    assert_eq!(r["errors"], json!([{"line": 1, "text": "error a"}]));
    assert_eq!(r["tail"], json!([]));

    let r = record(&run(&dir, &["--tail", "3"], &["count", "5"]));
    assert_eq!(r["tail"], json!(["line 3", "line 4", "line 5"]));
}

#[test]
fn log_flag_replaces_the_file() {
    let dir = dir("replace");
    fs::write(dir.join("a.log"), "old text that is longer\n").expect("write");
    record(&run(&dir, &["--log", "a.log"], &["out", "new\n"]));
    let saved = fs::read_to_string(dir.join("a.log")).expect("read log");
    assert_eq!(saved, "new\n");
}

#[test]
fn log_that_cannot_be_created() {
    let dir = dir("bad-log");
    let o = run(&dir, &["--log", "missing/a.log"], &["out", "x"]);
    assert_fails(&o, 1, "log", "missing/a.log");
}

#[test]
fn strips_colour_and_progress_but_not_from_the_log() {
    let dir = dir("ansi");
    let text = "1%\r99%\r\x1b[32m100%\x1b[0m\n\x1b[1;31merror\x1b[0m: bad\r\n --> src/a.rs:1:2\n\n";
    let r = record(&run(&dir, &["--tail", "0"], &["out", text, "exit", "1"]));
    assert_eq!(r["lines"], 4);
    assert_eq!(
        r["errors"],
        json!([{"line": 2, "text": "error: bad"}, {"line": 3, "text": " --> src/a.rs:1:2"}])
    );
    assert_eq!(log(&r), text);

    let r = record(&run(&dir, &[], &["out", text, "exit", "1"]));
    assert_eq!(
        r["tail"],
        json!(["100%", "error: bad", " --> src/a.rs:1:2"])
    );
}

#[test]
fn errors_leaves_out_lines_already_in_tail() {
    let dir = dir("overlap");
    let actions = ["out", "error a\nerror b\nend\n", "exit", "1"];
    let r = record(&run(&dir, &["--tail", "2"], &actions));
    assert_eq!(r["errors_found"], 2);
    assert_eq!(r["errors"], json!([{"line": 1, "text": "error a"}]));
    assert_eq!(r["tail"], json!(["error b", "end"]));
}

#[test]
fn no_output() {
    let dir = dir("silent");
    let r = record(&run(&dir, &[], &["exit", "3"]));
    assert_eq!(r["exit"], 3);
    assert_eq!(r["lines"], 0);
    assert_eq!(r["errors"], json!([]));
    assert_eq!(r["tail"], json!([]));
}

#[test]
fn arguments_reach_the_command_unchanged() {
    let dir = dir("args");
    let given = ["args", "--tail", "a b", "", "--", "-h", "\"q\"", "é"];
    let r = record(&run(&dir, &[], &given));
    assert_eq!(log(&r), "<--tail>\n<a b>\n<>\n<-->\n<-h>\n<\"q\">\n<é>\n");
}

#[test]
fn background_process_does_not_hold_it_up() {
    let dir = dir("background");
    let stop = dir.join("stop");
    let stop_arg = stop.to_str().expect("utf-8 path");
    // output() also waits for stdout to close, so this checks nothing else holds it open.
    let o = run(&dir, &[], &["background", stop_arg, "out", "started\n"]);
    let gave_up = dir.join("stop.gave-up").exists();
    fs::write(&stop, "").expect("write stop file");
    assert!(!gave_up, "quiet waited for the background process");
    assert_eq!(record(&o)["tail"], json!(["started"]));
}

#[test]
fn help_goes_to_stdout() {
    let dir = dir("help");
    for flag in ["-h", "--help"] {
        let o = quiet(&dir).arg(flag).output().expect("run shard-quiet");
        assert_eq!(o.status.code(), Some(0));
        assert!(o.stdout.starts_with(b"shard-quiet: run a command"));
        assert_eq!(stderr(&o), "");
    }
}

#[test]
fn usage_errors() {
    let dir = dir("usage");
    for (args, message) in [
        (&[][..], "missing command"),
        (&["--"], "missing command"),
        (&["--tail", "1"], "missing command"),
        (&["--nope", "x"], "unknown flag --nope"),
        (&["--tail"], "--tail needs"),
        (&["--tail", "x", "y"], "--tail needs"),
        (&["--errors", "-1", "y"], "--errors needs"),
        (&["--log"], "--log needs"),
    ] {
        let o = quiet(&dir).args(args).output().expect("run shard-quiet");
        assert_fails(&o, 2, "usage", message);
    }
    assert_eq!(files(&dir), 0);
}

#[test]
fn closed_reader_keeps_the_exit_code() {
    let dir = dir("closed");
    let (reader, writer) = std::io::pipe().expect("make pipe");
    drop(reader);
    let o = quiet(&dir)
        .arg(fake())
        .args(["out", "x\n", "exit", "4"])
        .stdout(writer)
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|child| child.wait_with_output())
        .expect("run shard-quiet");
    assert_eq!(o.status.code(), Some(4));
    assert_eq!(stderr(&o), "");
}

#[cfg(unix)]
#[test]
fn killed_by_a_signal() {
    let dir = dir("signal");
    let r = record(&run(&dir, &[], &["out", "x\n", "abort"]));
    assert_eq!(r["exit"], 134);
}

#[cfg(unix)]
#[test]
fn log_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = dir("private");
    let r = record(&run(&dir, &[], &["out", "x\n"]));
    let meta = fs::metadata(r["log"].as_str().expect("path")).expect("stat log");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
}

#[cfg(windows)]
#[test]
fn wide_exit_codes() {
    let dir = dir("wide");
    let r = record(&run(&dir, &[], &["exit", "-1073741819"]));
    assert_eq!(r["exit"], -1073741819);
}

/// npm, pnpm and npx are `.cmd` files with a shell script of the same name beside them.
#[cfg(windows)]
#[test]
fn runs_cmd_shims() {
    let dir = dir("shims");
    let bin = dir.join("my bin");
    fs::create_dir(&bin).expect("create bin");
    let shim = format!("@echo off\r\n\"{}\" %*\r\n", fake());
    fs::write(bin.join("shim.cmd"), shim).expect("write shim");
    fs::write(bin.join("shim"), "#!/bin/sh\nexit 9\n").expect("write script");

    for program in ["shim", "shim.cmd", "./my bin/shim", "my bin\\shim.cmd"] {
        let o = quiet(&dir)
            .env("PATH", &bin)
            .args(["--", program, "err", "a & b | 100% done\n", "exit", "7"])
            .output()
            .expect("run shard-quiet");
        // A line break can't be passed to a batch file, so this can't be started.
        assert_fails(&o, 1, "spawn", program);

        let o = quiet(&dir)
            .env("PATH", &bin)
            .args(["--", program, "err", "a & b | 100% done", "exit", "7"])
            .output()
            .expect("run shard-quiet");
        let r = record(&o);
        assert_eq!(r["exit"], 7);
        assert_eq!(r["tail"], json!(["a & b | 100% done"]));
    }
}
