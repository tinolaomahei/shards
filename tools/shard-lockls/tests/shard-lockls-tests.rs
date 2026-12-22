use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-lockls"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-lockls");
    // The tool may exit without reading stdin (a file, a usage error), so a failed write is fine.
    let _ = child.stdin.take().expect("stdin").write_all(input);
    child.wait_with_output().expect("wait for shard-lockls")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Runs it, checks it went well and gives back stdout.
fn ok(args: &[&str], input: &str) -> String {
    let o = run(args, input.as_bytes());
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(text(&o.stderr), "");
    text(&o.stdout)
}

/// Runs it, checks it failed with nothing on stdout and gives back the error.
fn bad(code: i32, args: &[&str], input: &[u8]) -> serde_json::Value {
    let o = run(args, input);
    assert_eq!(o.status.code(), Some(code), "{}", text(&o.stderr));
    assert_eq!(text(&o.stdout), "");
    let error: serde_json::Value = serde_json::from_slice(&o.stderr).expect("a JSON error");
    assert_eq!(error["tool"], "shard-lockls");
    error
}

fn record(name: &str, version: &str, script: &str) -> String {
    format!("{{\"name\":\"{name}\",\"version\":\"{version}\",\"install_script\":{script}}}\n")
}

fn temp_file(name: &str, content: &str) -> String {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, content).expect("write temp file");
    path.to_str().expect("utf-8 path").to_string()
}

const NPM: &str = r#"{
  "name": "demo",
  "lockfileVersion": 3,
  "packages": {
    "": { "name": "demo", "dependencies": { "debug": "4.3.4", "esbuild": "0.21.5", "ms": "2.1.3" } },
    "node_modules/@esbuild/linux-x64": { "version": "0.21.5", "optional": true },
    "node_modules/debug": { "version": "4.3.4" },
    "node_modules/debug/node_modules/ms": { "version": "2.1.2" },
    "node_modules/esbuild": { "version": "0.21.5", "hasInstallScript": true },
    "node_modules/ms": { "version": "2.1.3" }
  }
}
"#;

const PNPM_9: &str = "lockfileVersion: '9.0'

settings:
  autoInstallPeers: true

importers:

  .:
    dependencies:
      ms:
        specifier: 2.1.3
        version: 2.1.3

packages:

  '@babel/core@7.24.0':
    resolution: {integrity: sha512-aaaa}
    engines: {node: '>=6.9.0'}
    deprecated: |-
      Old.
      version: not this

  is-number@https://codeload.example.com/a/is-number/tar.gz/98e8:
    resolution: {tarball: https://codeload.example.com/a/is-number/tar.gz/98e8}
    version: 7.0.0

  local@file:../local (copy):
    resolution: {directory: ../local (copy), type: directory}

  ms@2.1.3: {}

snapshots:

  '@babel/core@7.24.0(ms@2.1.3)':
    dependencies:
      ms: 2.1.3

  ms@2.1.3: {}
";

const PNPM_6: &str = "lockfileVersion: '6.0'

dependencies:
  esbuild:
    specifier: 0.21.5
    version: 0.21.5

packages:

  /@scope/ui@1.0.0(react@17.0.2):
    resolution: {integrity: sha512-aaaa}
    dev: false

  /@scope/ui@1.0.0(react@18.3.1):
    resolution: {integrity: sha512-aaaa}
    dev: false

  /esbuild@0.21.5:
    resolution: {integrity: sha512-bbbb}
    requiresBuild: true
    optionalDependencies:
      '@esbuild/linux-x64': 0.21.5

  github.com/a/is-number/98e8:
    resolution: {tarball: https://codeload.example.com/a/is-number/tar.gz/98e8}
    name: is-number
    version: 7.0.0
    dev: false
";

#[test]
fn lists_every_version_of_a_name() {
    let file = temp_file("names.json", NPM);
    let expected = record("ms", "2.1.2", "false") + &record("ms", "2.1.3", "false");
    assert_eq!(ok(&[&file, "ms"], ""), expected);
}

#[test]
fn lists_everything_in_lockfile_order() {
    let expected = [
        record("@esbuild/linux-x64", "0.21.5", "false"),
        record("debug", "4.3.4", "false"),
        record("ms", "2.1.2", "false"),
        record("esbuild", "0.21.5", "true"),
        record("ms", "2.1.3", "false"),
    ]
    .concat();
    assert_eq!(ok(&[], NPM), expected);
    assert_eq!(ok(&["-"], NPM), expected);
    let v2 = NPM.replace("\"lockfileVersion\": 3", "\"lockfileVersion\": 2");
    assert_eq!(ok(&[], &v2), expected);
    let windows = format!("\u{feff}{}", NPM.replace('\n', "\r\n"));
    assert_eq!(ok(&[], &windows), expected);
}

#[test]
fn only_packages_with_install_scripts() {
    let file = temp_file("scripts.json", NPM);
    let esbuild = record("esbuild", "0.21.5", "true");
    assert_eq!(ok(&[&file, "--scripts"], ""), esbuild);
    assert_eq!(ok(&["-s", &file, "esbuild", "ms"], ""), esbuild);
    assert_eq!(ok(&["-s", &file, "ms"], ""), "");
    assert_eq!(ok(&["-s"], PNPM_6), esbuild);
}

#[test]
fn names_can_have_stars() {
    let names = |patterns: &[&str]| -> Vec<String> {
        ok(&[&["-"], patterns].concat(), NPM)
            .lines()
            .map(|l| {
                let v: serde_json::Value = serde_json::from_str(l).expect("a record");
                v["name"].as_str().expect("a name").to_string()
            })
            .collect()
    };
    assert_eq!(
        names(&["@esbuild/*", "debug"]),
        ["@esbuild/linux-x64", "debug"]
    );
    assert_eq!(names(&["*esbuild*"]), ["@esbuild/linux-x64", "esbuild"]);
    assert_eq!(names(&["*build"]), ["esbuild"]);
    assert_eq!(names(&["@*/*-*64"]), ["@esbuild/linux-x64"]);
    assert_eq!(names(&["*"]).len(), 5);
    // The text either side of a star can't overlap.
    assert!(names(&["debug*debug", "ms*s", "build", "DEBUG", "nope"]).is_empty());
}

#[test]
fn npm_aliases_links_workspaces_and_repeats() {
    let lock = r#"{"lockfileVersion":3,"packages":{
        "":{"name":"demo","version":"1.0.0"},
        "packages/ui":{"name":"@demo/ui","version":"1.0.0","hasInstallScript":true},
        "packages/ui/node_modules/ms":{"version":"2.0.0"},
        "node_modules/@demo/ui":{"resolved":"packages/ui","link":true},
        "node_modules/ms2":{"name":"ms","version":"2.0.0","hasInstallScript":true},
        "node_modules/bare":{}
    }}"#;
    assert_eq!(
        ok(&[], lock),
        record("ms", "2.0.0", "true")
            + "{\"name\":\"bare\",\"version\":null,\"install_script\":false}\n"
    );
}

#[test]
fn pnpm_9() {
    let expected = [
        record("@babel/core", "7.24.0", "null"),
        record("is-number", "7.0.0", "null"),
        record("local", "file:../local (copy)", "null"),
        record("ms", "2.1.3", "null"),
    ]
    .concat();
    assert_eq!(ok(&[], PNPM_9), expected);
    let windows = format!("\u{feff}{}", PNPM_9.replace('\n', "\r\n"));
    assert_eq!(ok(&[], &windows), expected);
}

#[test]
fn pnpm_example_from_the_contract() {
    let lock = "lockfileVersion: '9.0'\n\npackages:\n\n  '@babel/core@7.24.0':\n    engines: {node: '>=6.9.0'}\n\n  ms@2.1.3: {}\n";
    assert_eq!(
        ok(&[&temp_file("pnpm-lock.yaml", lock)], ""),
        record("@babel/core", "7.24.0", "null") + &record("ms", "2.1.3", "null")
    );
}

#[test]
fn pnpm_6() {
    assert_eq!(
        ok(&[], PNPM_6),
        [
            record("@scope/ui", "1.0.0", "false"),
            record("esbuild", "0.21.5", "true"),
            record("is-number", "7.0.0", "false"),
        ]
        .concat()
    );
}

#[test]
fn pnpm_long_keys() {
    let peers = "(react@18.3.1)".repeat(100);
    let lock = format!(
        "lockfileVersion: '6.0'\npackages:\n  ? /a@1.0.0{peers}\n  : resolution: {{integrity: x}}\n    requiresBuild: true\n  /b@1.0.0:\n    dev: true\n"
    );
    assert_eq!(
        ok(&[], &lock),
        record("a", "1.0.0", "true") + &record("b", "1.0.0", "false")
    );
}

#[test]
fn pnpm_with_two_documents() {
    let first = "---\nlockfileVersion: '9.0'\n\npackages:\n\n  pnpm@11.0.0:\n    hasBin: true\n\n  ms@2.1.3: {}\n\n---\n";
    let names = ok(&["-", "pnpm", "ms"], &format!("{first}{PNPM_9}"));
    assert_eq!(
        names,
        record("pnpm", "11.0.0", "null") + &record("ms", "2.1.3", "null")
    );
}

#[test]
fn lockfiles_with_no_packages() {
    assert_eq!(ok(&[], "lockfileVersion: '9.0'\n"), "");
    assert_eq!(ok(&[], r#"{"lockfileVersion":3,"packages":{}}"#), "");
}

#[test]
fn unsupported_versions() {
    let o = run(&[], br#"{"lockfileVersion":1,"dependencies":{}}"#);
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr),
        "{\"tool\":\"shard-lockls\",\"error\":\"unsupported_version\",\"message\":\"package-lock version 1 isn't supported, only 2 and 3\"}\n"
    );
    let e = bad(1, &[], b"lockfileVersion: 5.4\n\npackages:\n");
    assert_eq!(e["error"], "unsupported_version");
    assert_eq!(
        e["message"],
        "pnpm-lock version 5.4 isn't supported, only 6.x and 9.x"
    );
}

#[test]
fn scripts_flag_needs_a_lockfile_that_records_them() {
    let e = bad(1, &["-s"], PNPM_9.as_bytes());
    assert_eq!(e["error"], "not_recorded");
}

#[test]
fn things_that_are_not_lockfiles() {
    for input in [
        "",
        "{}",
        r#"{"name":"demo"}"#,
        "# yarn lockfile v1\n\n\nms@^2.1.1:\n  version \"2.1.3\"\n",
        "__metadata:\n  version: 8\n",
        "hello there\n",
    ] {
        let e = bad(1, &[], input.as_bytes());
        assert_eq!(e["error"], "unsupported_format", "{input}");
    }
}

#[test]
fn broken_lockfiles() {
    let e = bad(1, &[], b"{\n  \"lockfileVersion\": 3,\n<<<<<<< HEAD\n");
    assert_eq!(
        (&e["error"], &e["line"]),
        (&"invalid_json".into(), &3.into())
    );

    let e = bad(1, &[], br#"{"lockfileVersion":3}"#);
    assert_eq!(e["error"], "invalid_lockfile");

    for (lock, line) in [
        ("lockfileVersion: '9.0'\npackages:\n<<<<<<< HEAD\n", 3),
        ("lockfileVersion: '9.0'\npackages:\n  ms\n", 3),
        ("lockfileVersion: '9.0'\npackages:\n  'ms: {}\n", 3),
        ("lockfileVersion: '9.0'\npackages:\n    hasBin: true\n", 3),
        ("lockfileVersion: '9.0'\npackages:\n  : hasBin: true\n", 3),
        ("lockfileVersion: '9.0'\npackages: [ms]\n", 2),
    ] {
        let e = bad(1, &[], lock.as_bytes());
        assert_eq!(e["error"], "invalid_lockfile", "{lock}");
        assert_eq!(e["line"], line, "{lock}");
    }

    let e = bad(1, &[], b"lockfileVersion: '9.0'\n\xff\n");
    assert_eq!((&e["error"], &e["line"]), (&"read".into(), &2.into()));
}

#[test]
fn files_that_cannot_be_read() {
    let e = bad(1, &["no-such-lockfile"], b"");
    assert_eq!(e["error"], "read_file");
    let e = bad(1, &[env!("CARGO_TARGET_TMPDIR")], b"");
    assert_eq!(e["error"], "read_file");
    assert!(e["message"]
        .as_str()
        .expect("text")
        .ends_with("is a folder"));
}

#[test]
fn usage_errors() {
    for args in [&["--nope"][..], &["-x", "file"], &["", "ms"], &["-", ""]] {
        assert_eq!(bad(2, args, b"")["error"], "usage", "{args:?}");
    }
}

#[test]
fn help() {
    for flag in ["-h", "--help"] {
        assert!(ok(&[flag], "").starts_with("shard-lockls: list the resolved packages"));
    }
}

#[test]
fn closed_pipe_is_fine() {
    let entries: Vec<String> = (0..50_000)
        .map(|i| format!("\"node_modules/p{i}\":{{\"version\":\"1.0.{i}\"}}"))
        .collect();
    let lock = format!(
        "{{\"lockfileVersion\":3,\"packages\":{{{}}}}}",
        entries.join(",")
    );
    let file = temp_file("big.json", &lock);
    let mut child = Command::new(env!("CARGO_BIN_EXE_shard-lockls"))
        .arg(file)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn shard-lockls");
    let mut out = child.stdout.take().expect("stdout");
    out.read_exact(&mut [0; 10]).expect("read a little");
    drop(out);
    let o = child.wait_with_output().expect("wait for shard-lockls");
    assert_eq!(o.status.code(), Some(0));
    assert_eq!(text(&o.stderr), "");
}
