//! shard-repos: show the state of several git repos, one line each.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use serde_json::{Map, Value};
use std::borrow::Cow;
use std::io::{self, BufRead, BufWriter, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

const NAME: &str = "shard-repos";

const HELP: &str = r#"shard-repos: show the state of several git repos, one line each.

usage:  shard-repos [-f <n>] [<dir>...]

input:  folders as arguments, or one per line on stdin when there are none.
output: one JSON Lines record per folder, in the order given:
          path                        the folder as given
          root                        only when path is inside a repo, not its top
          branch                      null when HEAD is detached
          upstream, ahead, behind     null when there's none, counts as of the
                                      last fetch
          staged, changed, untracked  file counts, an untracked folder is one
          conflicted                  only when there are merge conflicts
          commit, subject, date       the last commit, null when there's none
        A folder that can't be read gives {"path","error","message"} instead.
        Read only: never fetches, writes or takes git's index lock.

flags:  -f, --files <n>  add "files", up to n lines like git status --short
                         ("M  a.ts", " M b.ts", "?? c.ts"), and "more_files"
                         when some were left out. 0 lists them all.

exit:   0 ok, 1 a folder failed (the rest still print, one JSON error on stderr
        covers every failure), 2 bad usage.

example:
  shard-repos api
  {"path":"api","branch":"main","upstream":"origin/main","ahead":1,"behind":0,"staged":0,"changed":2,"untracked":1,"commit":"1a2b3c4","subject":"Add login","date":"2026-01-02T03:04:05+13:00"}
"#;

/// How many repos to look at together. Most of the time goes on waiting for git.
const AT_ONCE: usize = 8;

/// Set while git runs a hook, and would point every git call at that one repo.
const REPO_VARS: [&str; 7] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

struct Entry {
    path: String,
    /// The line it came from, when it came from stdin.
    line: Option<usize>,
}

/// Why a folder has no state to show. The others still print.
struct Failure {
    kind: &'static str,
    message: String,
}

impl Failure {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Failure {
            kind,
            message: message.into(),
        }
    }
}

fn main() -> ExitCode {
    let mut max_files: Option<usize> = None;
    let mut entries: Vec<Entry> = Vec::new();

    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let Some(arg) = arg.to_str() else {
            let message = format!("argument isn't valid Unicode: {}", arg.to_string_lossy());
            return fail(2, "usage", &message, None);
        };
        match arg {
            "-h" | "--help" => {
                let _ = io::stdout().write_all(HELP.as_bytes());
                return ExitCode::SUCCESS;
            }
            "-f" | "--files" => {
                let value = args.next().and_then(|v| v.to_str()?.parse().ok());
                let Some(max) = value else {
                    let message = format!("{arg} needs a whole number of files");
                    return fail(2, "usage", &message, None);
                };
                max_files = Some(if max == 0 { usize::MAX } else { max });
            }
            "" => return fail(2, "usage", "a folder can't be empty", None),
            s if s.starts_with('-') => {
                return fail(2, "usage", &format!("unknown flag {s}"), None);
            }
            s => entries.push(Entry {
                path: s.to_string(),
                line: None,
            }),
        }
    }

    if entries.is_empty() {
        for (i, line) in io::stdin().lock().lines().enumerate() {
            let line = match line {
                Ok(line) => line,
                Err(e) => return fail(1, "read", &format!("stdin: {e}"), Some(i + 1)),
            };
            // PowerShell can put a BOM at the start of what it pipes.
            let path = line.strip_prefix('\u{feff}').unwrap_or(&line).trim();
            if !path.is_empty() {
                entries.push(Entry {
                    path: path.to_string(),
                    line: Some(i + 1),
                });
            }
        }
    }

    let mut first: Option<(&'static str, Option<usize>)> = None;
    let mut messages: Vec<String> = Vec::new();
    let mut out = BufWriter::new(io::stdout().lock());

    for batch in entries.chunks(AT_ONCE) {
        for (entry, state) in batch.iter().zip(look_at(batch, max_files)) {
            let mut record = Map::new();
            record.insert("path".into(), entry.path.as_str().into());
            match state {
                Ok(state) => record.extend(state),
                Err(failure) => {
                    first.get_or_insert((failure.kind, entry.line));
                    messages.push(format!("{}: {}", entry.path, failure.message));
                    record.insert("error".into(), failure.kind.into());
                    record.insert("message".into(), failure.message.into());
                }
            }
            if let Err(e) = writeln!(out, "{}", Value::Object(record)) {
                return write_failed(&e);
            }
        }
        if let Err(e) = out.flush() {
            return write_failed(&e);
        }
    }

    match first {
        None => ExitCode::SUCCESS,
        Some((kind, line)) => fail(1, kind, &messages.join("; "), line),
    }
}

fn write_failed(e: &io::Error) -> ExitCode {
    match e.kind() {
        // The reader on the other end of the pipe went away. That's fine.
        io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        _ => fail(1, "write", &e.to_string(), None),
    }
}

type State = Result<Map<String, Value>, Failure>;

/// Looks at every folder in the batch side by side. The answers keep the batch's order.
fn look_at(batch: &[Entry], max_files: Option<usize>) -> Vec<State> {
    std::thread::scope(|scope| {
        let running: Vec<_> = batch
            .iter()
            .map(|entry| scope.spawn(move || repo_state(&entry.path, max_files)))
            .collect();
        running
            .into_iter()
            .map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|_| Err(Failure::new("git", "stopped unexpectedly")))
            })
            .collect()
    })
}

fn repo_state(path: &str, max_files: Option<usize>) -> State {
    let dir = native_path(path);
    let dir = Path::new(&*dir);
    // Starting git in a missing folder looks the same as git being missing, so look first.
    match std::fs::metadata(dir) {
        Ok(found) if found.is_dir() => {}
        Ok(_) => return Err(Failure::new("read_dir", "not a folder")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(Failure::new("read_dir", "no such folder"));
        }
        Err(e) => return Err(Failure::new("read_dir", e.to_string())),
    }

    let mut record = Map::new();

    // The first line is the way down from the top of the repo, empty at the top itself.
    let place = git(dir, &["rev-parse", "--show-prefix", "--show-toplevel"])?;
    let place = String::from_utf8_lossy(&place);
    if let Some((prefix, root)) = place.split_once('\n') {
        if !prefix.is_empty() {
            record.insert("root".into(), root.trim_end_matches(['\r', '\n']).into());
        }
    }

    // Every option is spelled out so the person's git config can't change the answer.
    // Finding renames can need file contents, which a partial clone would fetch.
    let status = git(
        dir,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--ahead-behind",
            "--no-renames",
            "--untracked-files=normal",
            "-z",
        ],
    )?;
    let status = Status::parse(&status, max_files);

    record.insert("branch".into(), status.branch.into());
    record.insert("upstream".into(), status.upstream.into());
    record.insert("ahead".into(), status.ahead.into());
    record.insert("behind".into(), status.behind.into());
    record.insert("staged".into(), status.staged.into());
    record.insert("changed".into(), status.changed.into());
    record.insert("untracked".into(), status.untracked.into());
    if status.conflicted > 0 {
        record.insert("conflicted".into(), status.conflicted.into());
    }

    let (mut commit, mut subject, mut date) = (Value::Null, Value::Null, Value::Null);
    if let Some(head) = &status.head {
        let log = git(
            dir,
            &[
                "log",
                "-1",
                "--no-show-signature",
                "--no-color",
                "--encoding=UTF-8",
                "--format=%h%x00%cI%x00%s",
                head,
                "--",
            ],
        )?;
        let log = String::from_utf8_lossy(&log);
        let mut fields = log.trim_end_matches('\n').splitn(3, '\0');
        commit = fields.next().into();
        date = fields.next().into();
        subject = fields.next().into();
    }
    record.insert("commit".into(), commit);
    record.insert("subject".into(), subject);
    record.insert("date".into(), date);

    if let Some(max) = max_files {
        record.insert("files".into(), status.files.into());
        if status.listed > max {
            record.insert("more_files".into(), (status.listed - max).into());
        }
    }
    Ok(record)
}

/// Runs git in `dir` without letting it write, fetch or ask for anything.
fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, Failure> {
    let mut command = Command::new("git");
    command
        // Refreshing the index is the one thing status would write.
        .arg("--no-optional-locks")
        // A repo's config can name a program here for status to run.
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(dir)
        // Messages in English, so "not a git repository" can be recognised.
        .env("LC_ALL", "C")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    for name in REPO_VARS {
        command.env_remove(name);
    }
    let output = command.output().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Failure::new("no_git", "git isn't on the PATH"),
        _ => Failure::new("git", format!("couldn't run git: {e}")),
    })?;
    if output.status.success() {
        return Ok(output.stdout);
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("not a git repository") {
        return Err(Failure::new("not_a_repo", "not a git repo"));
    }
    if stderr.contains("must be run in a work tree") {
        return Err(Failure::new("no_work_tree", "a repo with no working files"));
    }
    let why = stderr
        .lines()
        .find_map(|line| line.strip_prefix("fatal: "))
        .or_else(|| stderr.lines().next())
        .unwrap_or("git failed without saying why");
    Err(Failure::new("git", why.trim_end()))
}

#[derive(Default)]
struct Status {
    /// The full hash of the last commit.
    head: Option<String>,
    branch: Option<String>,
    upstream: Option<String>,
    ahead: Option<u64>,
    behind: Option<u64>,
    staged: u64,
    changed: u64,
    untracked: u64,
    conflicted: u64,
    files: Vec<String>,
    /// How many files there were to list, kept or not.
    listed: usize,
}

impl Status {
    /// Reads `git status --porcelain=v2 --branch -z`.
    fn parse(bytes: &[u8], max_files: Option<usize>) -> Self {
        let mut status = Status::default();
        let max = max_files.unwrap_or(0);

        for item in bytes.split(|&b| b == 0) {
            let item = String::from_utf8_lossy(item);
            let Some((kind, rest)) = item.split_once(' ') else {
                continue;
            };
            // How many fields come before the name.
            let before_name = match kind {
                "#" => {
                    status.header(rest);
                    continue;
                }
                "?" => {
                    status.untracked += 1;
                    status.list("??", rest, max);
                    continue;
                }
                "1" => 7,
                "u" => 9,
                _ => continue,
            };
            let (Some(state), Some(name)) =
                (rest.get(..2), rest.splitn(before_name + 1, ' ').last())
            else {
                continue;
            };
            if kind == "u" {
                status.conflicted += 1;
            } else {
                status.staged += u64::from(!state.starts_with('.'));
                status.changed += u64::from(!state.ends_with('.'));
            }
            status.list(&state.replace('.', " "), name, max);
        }
        status
    }

    fn header(&mut self, header: &str) {
        let Some((key, value)) = header.split_once(' ') else {
            return;
        };
        match key {
            "branch.oid" if value != "(initial)" => self.head = Some(value.to_string()),
            "branch.head" if value != "(detached)" => self.branch = Some(value.to_string()),
            "branch.upstream" => self.upstream = Some(value.to_string()),
            "branch.ab" => {
                if let Some((ahead, behind)) = value.split_once(' ') {
                    self.ahead = ahead.trim_start_matches('+').parse().ok();
                    self.behind = behind.trim_start_matches('-').parse().ok();
                }
            }
            _ => {}
        }
    }

    fn list(&mut self, state: &str, name: &str, max: usize) {
        self.listed += 1;
        if self.files.len() < max {
            self.files.push(format!("{state} {name}"));
        }
    }
}

/// Git Bash doesn't convert paths on stdin, and Windows can't open `/c/work/api`.
fn native_path(path: &str) -> Cow<'_, str> {
    match path.as_bytes() {
        [b'/', drive, rest @ ..]
            if cfg!(windows)
                && drive.is_ascii_alphabetic()
                && (rest.is_empty() || rest[0] == b'/') =>
        {
            Cow::Owned(format!(
                "{}:/{}",
                *drive as char,
                path[2..].trim_start_matches('/')
            ))
        }
        _ => Cow::Borrowed(path),
    }
}

/// Every shard reports errors the same way: one JSON object on stderr.
fn fail(code: u8, kind: &str, message: &str, line: Option<usize>) -> ExitCode {
    let mut err = Map::new();
    err.insert("tool".into(), NAME.into());
    err.insert("error".into(), kind.into());
    err.insert("message".into(), message.into());
    if let Some(n) = line {
        err.insert("line".into(), n.into());
    }
    let _ = writeln!(io::stderr(), "{}", Value::Object(err));
    ExitCode::from(code)
}
