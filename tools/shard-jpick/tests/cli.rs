use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-jpick"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-jpick");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait for shard-jpick")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn keeps_fields_in_the_order_given() {
    let o = run(&["c,a"], "{\"b\":2,\"a\":1,\"c\":3}\n");
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(stdout(&o), "{\"c\":3,\"a\":1}\n");
}

#[test]
fn walks_objects_and_arrays() {
    let o = run(
        &["user.name,tags.1"],
        "{\"user\":{\"name\":\"ana\"},\"tags\":[\"x\",\"y\"]}\n",
    );
    assert_eq!(stdout(&o), "{\"user.name\":\"ana\",\"tags.1\":\"y\"}\n");
}

#[test]
fn missing_paths_become_null() {
    let o = run(&["a,b,a.deeper"], "{\"a\":1}\n");
    assert_eq!(stdout(&o), "{\"a\":1,\"b\":null,\"a.deeper\":null}\n");
}

#[test]
fn raw_prints_bare_values() {
    let o = run(&["-r", "n"], "{\"n\":\"ana\"}\n{\"n\":2}\n{\"x\":1}\n");
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(stdout(&o), "ana\n2\nnull\n");
}

#[test]
fn raw_keeps_one_line_per_record() {
    let o = run(&["-r", "n"], "{\"n\":\"a\\nb\"}\n");
    assert_eq!(stdout(&o), "\"a\\nb\"\n");
}

#[test]
fn skips_blank_lines_and_handles_crlf() {
    let o = run(&["a"], "\n{\"a\":1}\r\n\n{\"a\":2}");
    assert_eq!(stdout(&o), "{\"a\":1}\n{\"a\":2}\n");
}

#[test]
fn bad_json_stops_with_the_line_number() {
    let o = run(&["a"], "{\"a\":1}\nnope\n{\"a\":3}\n");
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(stdout(&o), "{\"a\":1}\n");
    let err = stderr(&o);
    assert!(err.contains("\"error\":\"invalid_json\""), "{err}");
    assert!(err.contains("\"line\":2"), "{err}");
}

#[test]
fn usage_errors_exit_2() {
    assert_eq!(run(&[], "").status.code(), Some(2));
    assert_eq!(run(&["--nope", "a"], "").status.code(), Some(2));
    assert_eq!(run(&["-r", "a,b"], "").status.code(), Some(2));
    assert_eq!(run(&["a", "b"], "").status.code(), Some(2));
    let err = stderr(&run(&[], ""));
    assert!(err.contains("\"tool\":\"shard-jpick\""), "{err}");
    assert!(err.contains("\"error\":\"usage\""), "{err}");
}

#[test]
fn help_goes_to_stdout() {
    let o = run(&["--help"], "");
    assert_eq!(o.status.code(), Some(0));
    assert!(stdout(&o).starts_with("shard-jpick:"));
}
