use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

const DATE: &str = "2026-01-02T03:04:05+13:00";
const API: &str = r#"{"path":"api","branch":"main","upstream":null,"ahead":null,"behind":null,"staged":0,"changed":0,"untracked":0,"commit":"07679b2","subject":"Add a","date":"2026-01-02T03:04:05+13:00"}"#;
const WEB: &str = r#"{"path":"web","branch":"main","upstream":"origin/main","ahead":1,"behind":0,"staged":0,"changed":1,"untracked":1,"commit":"2bbd71d","subject":"Add b","date":"2026-01-02T03:04:05+13:00"}"#;
const DOCS: &str = r#"{"path":"docs","error":"not_a_repo","message":"not a git repo"}"#;

/// A fresh folder for one test, inside cargo's own target folder.
fn dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("shard-repos")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test folder");
    dir
}

/// Keeps the machine's git config, and the repo around the target folder, out of a test.
fn isolate(command: &mut Command, dir: &Path) {
    let above = dir.parent().expect("parent folder");
    command
        .current_dir(dir)
        .env("GIT_CEILING_DIRECTORIES", above)
        .env("GIT_CONFIG_GLOBAL", above.join("no-such-config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_DEFAULT_HASH", "sha1")
        .env("GIT_AUTHOR_NAME", "Kiri")
        .env("GIT_AUTHOR_EMAIL", "kiri@example.com")
        .env("GIT_AUTHOR_DATE", DATE)
        .env("GIT_COMMITTER_NAME", "Kiri")
        .env("GIT_COMMITTER_EMAIL", "kiri@example.com")
        .env("GIT_COMMITTER_DATE", DATE);
}

fn try_git(dir: &Path, args: &[&str]) -> Output {
    // The ceiling has to sit above the repos, and `dir` may be one of them.
    let mut command = Command::new("git");
    isolate(&mut command, dir);
    command.args(args).output().expect("run git")
}

#[track_caller]
fn git(dir: &Path, args: &[&str]) -> String {
    let o = try_git(dir, args);
    assert!(o.status.success(), "git {args:?}: {}", stderr(&o));
    stdout(&o).trim().to_string()
}

fn put(dir: &Path, name: &str, text: &str) {
    fs::write(dir.join(name), text).expect("write test file");
}

/// The repos the TOOL.md examples use.
fn examples(test: &str) -> PathBuf {
    let d = dir(test);
    git(&d, &["init", "-q", "-b", "main", "api"]);
    put(&d, "api/a.txt", "one\n");
    git(&d.join("api"), &["add", "a.txt"]);
    git(&d.join("api"), &["commit", "-q", "-m", "Add a"]);
    git(&d, &["clone", "-q", "api", "web"]);
    put(&d, "web/b.txt", "two\n");
    git(&d.join("web"), &["add", "b.txt"]);
    git(&d.join("web"), &["commit", "-q", "-m", "Add b"]);
    put(&d, "web/a.txt", "one\nmore\n");
    put(&d, "web/c.txt", "new\n");
    fs::create_dir(d.join("docs")).expect("create docs");
    d
}

fn shard(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shard-repos"));
    isolate(&mut command, dir);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn run(dir: &Path, args: &[&str], input: impl AsRef<[u8]>) -> Output {
    let mut child = shard(dir).args(args).spawn().expect("spawn shard-repos");
    // With arguments it never reads stdin, so this write is allowed to fail.
    let _ = child.stdin.take().expect("stdin").write_all(input.as_ref());
    child.wait_with_output().expect("wait for shard-repos")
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

/// The record for a single folder that's expected to work.
#[track_caller]
fn state(dir: &Path, args: &[&str]) -> Value {
    let o = run(dir, args, "");
    assert_eq!(stderr(&o), "");
    assert_eq!(o.status.code(), Some(0));
    serde_json::from_slice(&o.stdout).expect("one JSON record")
}

#[test]
fn prints_one_record_per_repo() {
    let d = examples("records");
    assert_ok(&run(&d, &["api", "web"], ""), &format!("{API}\n{WEB}\n"));
}

#[test]
fn lists_files_up_to_the_cap() {
    let d = examples("files");
    let web = WEB.trim_end_matches('}');
    for flag in ["-f", "--files"] {
        assert_ok(
            &run(&d, &[flag, "1", "web"], ""),
            &format!("{web},\"files\":[\" M a.txt\"],\"more_files\":1}}\n"),
        );
    }
    for n in ["0", "2"] {
        assert_ok(
            &run(&d, &["web", "-f", n], ""),
            &format!("{web},\"files\":[\" M a.txt\",\"?? c.txt\"]}}\n"),
        );
    }
    assert_eq!(state(&d, &["-f", "5", "api"])["files"], json!([]));
}

#[test]
fn a_bad_folder_does_not_lose_the_others() {
    let d = examples("bad");
    let o = run(&d, &[], "docs\napi\n");
    assert_eq!(stdout(&o), format!("{DOCS}\n{API}\n"));
    assert_eq!(
        stderr(&o),
        "{\"tool\":\"shard-repos\",\"error\":\"not_a_repo\",\"message\":\"docs: not a git repo\",\"line\":1}\n"
    );
    assert_eq!(o.status.code(), Some(1));

    let o = run(&d, &["nope", "api", "api/a.txt", "api/.git"], "");
    assert_eq!(
        stdout(&o),
        format!(
            "{}\n{API}\n{}\n{}\n",
            r#"{"path":"nope","error":"read_dir","message":"no such folder"}"#,
            r#"{"path":"api/a.txt","error":"read_dir","message":"not a folder"}"#,
            r#"{"path":"api/.git","error":"no_work_tree","message":"a repo with no working files"}"#,
        )
    );
    assert_eq!(
        stderr(&o),
        "{\"tool\":\"shard-repos\",\"error\":\"read_dir\",\"message\":\"nope: no such folder; api/a.txt: not a folder; api/.git: a repo with no working files\"}\n"
    );
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn reads_folders_from_stdin() {
    let d = examples("stdin");
    let o = run(&d, &[], "\u{feff}api\r\n\r\n  web  ");
    assert_ok(&o, &format!("{API}\n{WEB}\n"));
    assert_ok(&run(&d, &[], ""), "");

    let o = run(&d, &[], b"api\n\xff\n");
    assert_eq!(o.status.code(), Some(1));
    let err: Value = serde_json::from_slice(&o.stderr).expect("JSON error");
    assert_eq!((&err["error"], &err["line"]), (&json!("read"), &json!(2)));
}

#[test]
fn keeps_the_order_over_many_folders() {
    let d = examples("order");
    let paths: Vec<&str> = ["api", "web", "docs"]
        .into_iter()
        .cycle()
        .take(20)
        .collect();
    let o = run(&d, &paths, "");
    let expected: String = [API, WEB, DOCS]
        .into_iter()
        .cycle()
        .take(20)
        .map(|record| format!("{record}\n"))
        .collect();
    assert_eq!(stdout(&o), expected);
    assert_eq!(o.status.code(), Some(1));
}

#[test]
fn a_repo_with_no_commits() {
    let d = dir("empty");
    git(&d, &["init", "-q", "-b", "main", "new"]);
    put(&d, "new/a.txt", "one\n");
    git(&d.join("new"), &["add", "a.txt"]);
    assert_ok(
        &run(&d, &["new"], ""),
        "{\"path\":\"new\",\"branch\":\"main\",\"upstream\":null,\"ahead\":null,\"behind\":null,\"staged\":1,\"changed\":0,\"untracked\":0,\"commit\":null,\"subject\":null,\"date\":null}\n",
    );
}

#[test]
fn counts_each_kind_of_change() {
    let d = examples("kinds");
    let api = d.join("api");
    put(&api, "a.txt", "one\ntwo\n");
    git(&api, &["add", "a.txt"]);
    put(&api, "a.txt", "one\ntwo\nthree\n");
    put(&api, "with space é.txt", "x\n");
    git(&api, &["add", "with space é.txt"]);
    fs::create_dir(api.join("new")).expect("create new");
    put(&api, "new/1.txt", "1\n");
    put(&api, "new/2.txt", "2\n");
    put(&api, ".gitignore", "*.log\n");
    put(&api, "skip.log", "x\n");

    let r = state(&d, &["api", "-f", "0"]);
    assert_eq!(
        [&r["staged"], &r["changed"], &r["untracked"]],
        [&json!(2), &json!(1), &json!(2)]
    );
    assert_eq!(
        r["files"],
        json!([
            "MM a.txt",
            "A  with space é.txt",
            "?? .gitignore",
            "?? new/"
        ])
    );
}

#[test]
fn a_rename_is_a_delete_and_an_add() {
    let d = examples("rename");
    git(&d.join("api"), &["mv", "a.txt", "z.txt"]);
    let r = state(&d, &["api", "-f", "0"]);
    assert_eq!(r["staged"], 2);
    assert_eq!(r["files"], json!(["D  a.txt", "A  z.txt"]));
}

#[test]
fn counts_conflicts_on_their_own() {
    let d = examples("conflict");
    let api = d.join("api");
    git(&api, &["switch", "-q", "-c", "other"]);
    put(&api, "a.txt", "theirs\n");
    git(&api, &["commit", "-q", "-am", "Theirs"]);
    git(&api, &["switch", "-q", "main"]);
    put(&api, "a.txt", "ours\n");
    git(&api, &["commit", "-q", "-am", "Ours"]);
    assert!(!try_git(&api, &["merge", "other"]).status.success());

    let r = state(&d, &["api", "-f", "0"]);
    assert_eq!(
        [&r["conflicted"], &r["staged"], &r["changed"]],
        [&json!(1), &json!(0), &json!(0)]
    );
    assert_eq!(r["files"], json!(["UU a.txt"]));
}

#[test]
fn ahead_and_behind() {
    let d = examples("behind");
    put(&d, "api/a.txt", "newer\n");
    git(&d.join("api"), &["commit", "-q", "-am", "Newer"]);
    // Nothing is fetched, so the new commit doesn't show until someone does.
    let r = state(&d, &["web"]);
    assert_eq!([&r["ahead"], &r["behind"]], [&json!(1), &json!(0)]);

    git(&d.join("web"), &["fetch", "-q"]);
    let r = state(&d, &["web"]);
    assert_eq!([&r["ahead"], &r["behind"]], [&json!(1), &json!(1)]);

    git(
        &d.join("web"),
        &["update-ref", "-d", "refs/remotes/origin/main"],
    );
    let r = state(&d, &["web"]);
    assert_eq!(
        [&r["upstream"], &r["ahead"], &r["behind"]],
        [&json!("origin/main"), &Value::Null, &Value::Null]
    );
}

#[test]
fn a_detached_head_has_no_branch() {
    let d = examples("detached");
    git(&d.join("api"), &["switch", "-q", "--detach"]);
    let r = state(&d, &["api"]);
    assert_eq!(r["branch"], Value::Null);
    assert_eq!(r["commit"], "07679b2");
}

#[test]
fn a_folder_inside_a_repo_names_its_root() {
    let d = examples("inside");
    fs::create_dir(d.join("api/sub")).expect("create sub");
    let r = state(&d, &["api/sub"]);
    let root = r["root"].as_str().expect("root");
    assert_eq!(
        fs::canonicalize(root).expect("root exists"),
        fs::canonicalize(d.join("api")).expect("api exists")
    );
    assert_eq!(r["branch"], "main");
}

#[test]
fn works_in_a_linked_worktree() {
    let d = examples("worktree");
    git(
        &d.join("api"),
        &["worktree", "add", "-q", "-b", "side", "../side"],
    );
    let r = state(&d, &["side"]);
    assert_eq!(r["branch"], "side");
    assert_eq!(r.get("root"), None);
}

#[test]
fn never_touches_the_index() {
    let d = examples("readonly");
    let index = d.join("api/.git/index");
    // Same content with a new time is what makes a plain `git status` rewrite the index.
    let file = fs::File::options()
        .write(true)
        .open(d.join("api/a.txt"))
        .expect("open a.txt");
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        .expect("set time");
    drop(file);
    let before = fs::read(&index).expect("read index");
    assert_ok(&run(&d, &["api"], ""), &format!("{API}\n"));
    assert!(before == fs::read(&index).expect("read index"));

    put(&d, "api/.git/index.lock", "");
    assert_ok(&run(&d, &["api"], ""), &format!("{API}\n"));
}

#[test]
fn ignores_git_config_and_hook_variables() {
    let d = examples("config");
    let web = d.join("web");
    for (key, value) in [
        ("status.showUntrackedFiles", "no"),
        ("status.aheadBehind", "false"),
        ("status.branch", "false"),
        ("log.showSignature", "true"),
        ("core.fsmonitor", "no-such-program"),
    ] {
        git(&web, &["config", key, value]);
    }
    let o = shard(&d)
        .arg("web")
        .env("GIT_DIR", d.join("api/.git"))
        .env("GIT_INDEX_FILE", d.join("nope"))
        .output()
        .expect("run shard-repos");
    assert_ok(&o, &format!("{WEB}\n"));
}

#[test]
fn says_when_git_is_missing() {
    let d = examples("no-git");
    let o = shard(&d)
        .arg("api")
        .env("PATH", d.join("docs"))
        .output()
        .expect("run shard-repos");
    assert_eq!(
        stdout(&o),
        "{\"path\":\"api\",\"error\":\"no_git\",\"message\":\"git isn't on the PATH\"}\n"
    );
    assert_eq!(o.status.code(), Some(1));
}

#[cfg(windows)]
#[test]
fn takes_git_bash_paths_on_windows() {
    let d = examples("bash-path");
    let native = d.join("api").to_string_lossy().replace('\\', "/");
    let (drive, rest) = native.split_once(':').expect("drive");
    let r = state(&d, &[&format!("/{}{rest}", drive.to_lowercase())]);
    assert_eq!(r["commit"], "07679b2");
}

#[test]
fn bad_usage_exits_2() {
    let d = dir("usage");
    for (args, message) in [
        (&["-f"][..], "-f needs a whole number of files"),
        (&["--files", "x"], "--files needs a whole number of files"),
        (&["-f", "-1", "api"], "-f needs a whole number of files"),
        (&["--nope"], "unknown flag --nope"),
        (&[""], "a folder can't be empty"),
    ] {
        let o = run(&d, args, "");
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert_eq!(stdout(&o), "");
        assert_eq!(
            stderr(&o),
            format!("{{\"tool\":\"shard-repos\",\"error\":\"usage\",\"message\":\"{message}\"}}\n")
        );
    }
}

#[test]
fn help_goes_to_stdout() {
    let d = dir("help");
    for flag in ["-h", "--help"] {
        let o = run(&d, &[flag], "");
        assert_eq!(o.status.code(), Some(0));
        assert!(stdout(&o).starts_with("shard-repos: "));
        assert_eq!(stderr(&o), "");
    }
}

#[test]
fn quiet_when_the_pipe_closes() {
    let d = examples("pipe");
    let mut child = shard(&d)
        .args(["api"; 24])
        .spawn()
        .expect("spawn shard-repos");
    let mut reader = BufReader::new(child.stdout.take().expect("stdout"));
    let mut line = String::new();
    reader.read_line(&mut line).expect("read a line");
    drop(reader);
    let o = child.wait_with_output().expect("wait for shard-repos");
    assert_eq!(line, format!("{API}\n"));
    assert_eq!(stderr(&o), "");
    assert_eq!(o.status.code(), Some(0));
}
