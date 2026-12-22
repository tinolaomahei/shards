//! shard-quiet: run a command and show only what matters from its output.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const NAME: &str = "shard-quiet";

const HELP: &str = r#"shard-quiet: run a command and show only what matters from its output.

usage:  shard-quiet [--log <path>] [--errors <n>] [--tail <n>] [--] <command> [<arg>...]

input:  a program and its arguments. stdin goes straight to the command.
        For && or pipes run a shell: shard-quiet -- bash -c 'npm ci && npm test'
output: one JSON record: exit, ms, log (path to the full stdout and stderr),
        lines and tail. On failure also errors_found and errors, the first
        lines that look like errors with their line numbers in the log.
        Error lines already in tail aren't repeated in errors.

--log <path>   write the log here, replacing it. Default is a new temp file.
--errors <n>   show at most this many error lines. Default 10.
--tail <n>     show this many lines from the end. Default 10 on failure,
               2 on success.

exit:   the command's own exit code. If shard-quiet couldn't run it, stdout is empty,
        stderr has a JSON error, and the code is 1 (2 for bad usage).

example:
  shard-quiet -- bash -c 'echo "step 1"; echo "step 2"; echo "all done"'
  {"exit":0,"ms":42,"log":"/tmp/quiet-bash-1767225600000-4321.log","lines":3,"tail":["step 2","all done"]}
"#;

/// Longest line shown, in characters.
const MAX_SHOWN: usize = 300;
/// Most of a line kept in memory, in bytes. The log always has all of it.
const MAX_KEPT: usize = 64 * 1024;

struct Options {
    log: Option<PathBuf>,
    errors: usize,
    tail: Option<usize>,
    command: Vec<OsString>,
}

fn main() {
    let options = match parse(std::env::args_os().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            let _ = io::stdout().write_all(HELP.as_bytes());
            return;
        }
        Err(message) => fail(2, "usage", &message),
    };
    // Not ExitCode, which can't hold the 32-bit codes Windows uses.
    std::process::exit(run(&options));
}

/// `None` means help was asked for.
fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut options = Options {
        log: None,
        errors: 10,
        tail: None,
        command: Vec::new(),
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--") => break,
            Some("--log") => {
                let path = args.next().filter(|p| !p.is_empty());
                options.log = Some(path.ok_or("--log needs a path")?.into());
            }
            Some("--errors") => options.errors = number("--errors", args.next())?,
            Some("--tail") => options.tail = Some(number("--tail", args.next())?),
            Some(flag) if flag.starts_with('-') => return Err(format!("unknown flag {flag}")),
            _ => {
                options.command.push(arg);
                break;
            }
        }
    }
    options.command.extend(args);
    match options.command.first() {
        Some(program) if !program.is_empty() => Ok(Some(options)),
        _ => Err("missing command, see shard-quiet --help".into()),
    }
}

fn number(flag: &str, value: Option<OsString>) -> Result<usize, String> {
    value
        .and_then(|v| v.to_str()?.parse().ok())
        .ok_or_else(|| format!("{flag} needs a whole number"))
}

/// Runs the command, prints the record and returns the command's exit code.
fn run(options: &Options) -> i32 {
    let program = &options.command[0];
    let Some(resolved) = resolve(program) else {
        fail(1, "not_found", &not_found(program));
    };

    let path = match &options.log {
        Some(path) => path.clone(),
        None => default_log(program),
    };
    let path = std::path::absolute(&path).unwrap_or(path);
    let shown_path = show_path(&path);
    let log_failed = |e: io::Error| -> ! { fail(1, "log", &format!("{shown_path}: {e}")) };
    let (out, err) = match create_log(&path, options.log.is_none())
        .and_then(|file| Ok((file.try_clone()?, file)))
    {
        Ok(files) => files,
        Err(e) => log_failed(e),
    };

    keep_own_output_private();
    let start = Instant::now();
    // The command is dropped straight after spawning, which closes our side of the log.
    let spawned = Command::new(resolved)
        .args(&options.command[1..])
        .stdout(out)
        .stderr(err)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => {
            if options.log.is_none() {
                let _ = fs::remove_file(&path);
            }
            if e.kind() == io::ErrorKind::NotFound {
                fail(1, "not_found", &not_found(program));
            }
            fail(1, "spawn", &format!("{}: {e}", program.to_string_lossy()));
        }
    };
    let status = match child.wait() {
        Ok(status) => status,
        Err(e) => fail(1, "wait", &e.to_string()),
    };
    let ms = start.elapsed().as_millis() as u64;
    let code = exit_code(status);
    let failed = code != 0;

    let max_tail = options.tail.unwrap_or(if failed { 10 } else { 2 });
    let max_errors = if failed { options.errors } else { 0 };
    let summary = match summarise(&path, max_errors, max_tail) {
        Ok(summary) => summary,
        Err(e) => log_failed(e),
    };

    let mut record = Map::new();
    record.insert("exit".into(), code.into());
    record.insert("ms".into(), ms.into());
    record.insert("log".into(), shown_path.into());
    record.insert("lines".into(), summary.lines.into());
    if failed {
        record.insert("errors_found".into(), summary.errors_found.into());
        let errors = summary.errors.into_iter();
        let errors = errors.map(|(line, text)| json!({"line": line, "text": text}));
        record.insert("errors".into(), errors.collect());
    }
    let tail = summary.tail.into_iter().map(|(_, text)| text);
    record.insert("tail".into(), tail.collect());

    // One write, so a reader that has gone away only matters here. That's fine.
    match io::stdout().write_all(format!("{}\n", Value::Object(record)).as_bytes()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => fail(1, "write", &e.to_string()),
        _ => code,
    }
}

fn not_found(program: &OsStr) -> String {
    let program = program.to_string_lossy();
    let hint = if program.contains(' ') {
        ". shard-quiet runs one program, for a shell line use: shard-quiet -- bash -c '...'"
    } else {
        ""
    };
    format!("can't find {program}{hint}")
}

#[cfg(unix)]
fn exit_code(status: ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    let signal = status.signal().unwrap_or(0);
    status.code().unwrap_or(128 + signal)
}

#[cfg(not(unix))]
fn exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

/// Unix finds programs by itself.
#[cfg(not(windows))]
fn resolve(program: &OsStr) -> Option<PathBuf> {
    Some(program.into())
}

/// Windows only finds `.exe` files by itself, and npm, pnpm and npx are `.cmd` files.
#[cfg(windows)]
fn resolve(program: &OsStr) -> Option<PathBuf> {
    const RUNNABLE: [&str; 4] = ["com", "exe", "bat", "cmd"];
    let find = |base: &Path| -> Option<PathBuf> {
        let runnable = base
            .extension()
            .is_some_and(|ext| RUNNABLE.iter().any(|r| ext.eq_ignore_ascii_case(r)));
        if runnable && base.is_file() {
            return Some(base.into());
        }
        RUNNABLE.iter().find_map(|ext| {
            let mut name = base.as_os_str().to_owned();
            name.push(".");
            name.push(ext);
            let path = PathBuf::from(name);
            path.is_file().then_some(path)
        })
    };
    if program.to_string_lossy().contains(['/', '\\', ':']) {
        return find(&std::path::absolute(program).ok()?);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .find_map(|dir| find(&dir.join(program)))
}

/// On Windows a child gets every inheritable handle, not just the ones meant for it. Without
/// this, a background process the command leaves behind would hold our stdout open, and
/// whoever is reading it would wait for that process too.
#[cfg(windows)]
fn keep_own_output_private() {
    use std::os::windows::io::{AsRawHandle, RawHandle};
    const HANDLE_FLAG_INHERIT: u32 = 1;
    #[link(name = "kernel32")]
    extern "system" {
        fn SetHandleInformation(handle: RawHandle, mask: u32, flags: u32) -> i32;
    }
    for handle in [io::stdout().as_raw_handle(), io::stderr().as_raw_handle()] {
        // SAFETY: only changes a flag on a handle this process owns. A bad handle just fails.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

#[cfg(not(windows))]
fn keep_own_output_private() {}

fn default_log(program: &OsStr) -> PathBuf {
    let stem = Path::new(program).file_stem().unwrap_or(program);
    let stem: String = stem
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let ms = now.map_or(0, |d| d.as_millis());
    std::env::temp_dir().join(format!("quiet-{stem}-{ms}-{}.log", std::process::id()))
}

fn create_log(path: &Path, new: bool) -> io::Result<File> {
    let mut open = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Output can hold secrets and the temp folder can be shared, so only the owner reads it.
        open.mode(0o600);
    }
    if new {
        open.write(true).create_new(true);
    } else {
        open.write(true).create(true).truncate(true);
    }
    let file = open.open(path)?;
    if cfg!(unix) {
        // Appending keeps output in order even if the command opens the log again.
        drop(file);
        return OpenOptions::new().append(true).open(path);
    }
    Ok(file)
}

fn show_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    }
}

struct Summary {
    lines: usize,
    errors_found: usize,
    errors: Vec<(usize, String)>,
    tail: VecDeque<(usize, String)>,
}

fn summarise(path: &Path, max_errors: usize, max_tail: usize) -> io::Result<Summary> {
    let file = File::open(path)?;
    // Stop at the size it is now, in case something in the background is still writing.
    let size = file.metadata()?.len();
    let mut input = BufReader::new(file.take(size));
    let mut summary = Summary {
        lines: 0,
        errors_found: 0,
        errors: Vec::new(),
        tail: VecDeque::new(),
    };
    let mut buf = Vec::new();
    let mut after_error = false;

    while read_line(&mut input, &mut buf)? {
        summary.lines += 1;
        let line = clean(&String::from_utf8_lossy(&buf));
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        let shown = clip(line);
        // Rust puts the place on the line after the error.
        let place = after_error && line.trim_start().starts_with("--> ");
        after_error = looks_like_error(line);
        if after_error || place {
            summary.errors_found += 1;
            if summary.errors.len() < max_errors && !summary.errors.iter().any(|e| e.1 == shown) {
                summary.errors.push((summary.lines, shown.clone()));
            }
        }
        if max_tail > 0 {
            if summary.tail.len() == max_tail {
                summary.tail.pop_front();
            }
            summary.tail.push_back((summary.lines, shown));
        }
    }
    // Short failures would otherwise show every line twice.
    if let Some(&(start, _)) = summary.tail.front() {
        summary.errors.retain(|&(line, _)| line < start);
    }
    Ok(summary)
}

/// Reads one line into `buf` the way a terminal would leave it: text after a lone `\r`
/// replaces what came before. Keeps at most MAX_KEPT bytes. False at the end of the input.
fn read_line(input: &mut impl BufRead, buf: &mut Vec<u8>) -> io::Result<bool> {
    buf.clear();
    let mut any = false;
    let mut returned = false;
    loop {
        let chunk = match input.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            return Ok(any);
        }
        any = true;
        for (i, &byte) in chunk.iter().enumerate() {
            match byte {
                b'\n' => {
                    input.consume(i + 1);
                    return Ok(true);
                }
                b'\r' => returned = true,
                _ => {
                    if returned {
                        buf.clear();
                        returned = false;
                    }
                    if buf.len() < MAX_KEPT {
                        buf.push(byte);
                    }
                }
            }
        }
        let used = chunk.len();
        input.consume(used);
    }
}

/// Removes ANSI escape sequences and every other control character except tabs.
fn clean(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            if c == '\t' || !c.is_control() {
                out.push(c);
            }
            continue;
        }
        match chars.next() {
            // Colours and cursor moves: ESC [ ... letter
            Some('[') => {
                chars.find(|c| ('@'..='~').contains(c));
            }
            // Titles and links: ESC ] ... ended by BEL or ESC \
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            // Character sets and the like: ESC ( B
            Some(' '..='/') => {
                chars.find(|c| ('0'..='~').contains(c));
            }
            _ => {}
        }
    }
    out
}

fn clip(line: &str) -> String {
    match line.char_indices().nth(MAX_SHOWN) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.to_string(),
    }
}

fn looks_like_error(line: &str) -> bool {
    const PASSED: [&str; 4] = ["✓", "✔", "√", "ok "];
    const MARKERS: [&str; 7] = ["✕", "✖", "✗", "×", "not ok ", "*** ", "E   "];
    const PHRASES: [&str; 10] = [
        "command not found",
        "no such file or directory",
        "is not recognized as",
        "cannot find",
        "could not find",
        "module not found",
        "permission denied",
        "access is denied",
        "undefined reference",
        "segmentation fault",
    ];
    let text = line.trim_start();
    if PASSED.iter().any(|p| text.starts_with(p)) || text.ends_with("... ok") {
        return false;
    }
    if MARKERS.iter().any(|m| text.starts_with(m)) {
        return true;
    }
    let lower = text.to_lowercase();
    PHRASES.iter().any(|p| lower.contains(p)) || has_error_word(text)
}

fn has_error_word(text: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut previous = "";
    let mut rest = text;
    let mut before = None;
    while let Some(start) = rest.find(is_word) {
        if start > 0 {
            before = rest[..start].chars().next_back();
        }
        rest = &rest[start..];
        let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        if is_error_word(word, before, after) {
            let none_before = ["0", "no", "No", "without"].contains(&previous);
            // "errors: 0" and "failed=0", but not "error: 0 is not a port".
            let next = after.trim_start_matches([' ', ':', '=']);
            let next = &next[..next.find(|c| !is_word(c)).unwrap_or(next.len())];
            let counted = !["error", "fatal"].contains(&word.to_lowercase().as_str());
            if !none_before && !(counted && next == "0") {
                return true;
            }
        }
        previous = word;
        before = word.chars().next_back();
        rest = after;
    }
    false
}

/// `before` is the character in front of the word, `after` is everything that follows it.
fn is_error_word(word: &str, before: Option<char>, after: &str) -> bool {
    const WORDS: [&str; 14] = [
        "error",
        "errors",
        "errored",
        "fail",
        "failed",
        "fails",
        "failure",
        "failures",
        "failing",
        "fatal",
        "panic",
        "panicked",
        "exception",
        "traceback",
    ];
    // Part of a path, a file name or a longer name: src/error.rs, fail-fast.
    let mut following = after.chars();
    let joined = match following.next() {
        Some('/' | '\\' | '-') => true,
        Some('.') => following.next().is_some_and(char::is_alphanumeric),
        _ => false,
    };
    if joined || matches!(before, Some('/' | '\\' | '-')) {
        return false;
    }
    // TypeError, java.lang.NullPointerException
    if word.ends_with("Error") || word.ends_with("Exception") {
        return true;
    }
    if before == Some('.') {
        return false;
    }
    // npm ERR!
    (word == "ERR" && after.starts_with('!')) || WORDS.contains(&word.to_lowercase().as_str())
}

/// Every shard reports errors the same way: one JSON object on stderr.
fn fail(code: i32, kind: &str, message: &str) -> ! {
    let err = json!({"tool": NAME, "error": kind, "message": message});
    let _ = writeln!(io::stderr(), "{err}");
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_lines() {
        for line in [
            "error: could not compile `app`",
            "error[E0308]: mismatched types",
            "src/a.ts(3,7): error TS2322: wrong type",
            "  3:5  error  'x' is not defined  no-undef",
            "npm ERR! code ELIFECYCLE",
            "npm error code 1",
            "TypeError: x is not a function",
            "java.lang.NullPointerException: null",
            "Traceback (most recent call last):",
            "thread 'main' panicked at src/main.rs:2:5:",
            "test it_works ... FAILED",
            "--- FAIL: TestThing (0.00s)",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored",
            "error: 0 is not a port",
            "2 errors",
            "not ok 3 - adds",
            "  ✕ adds (2 ms)",
            "E       assert 1 == 2",
            "make: *** [all] Error 1",
            "bash: nope: command not found",
            "fatal: not a git repository",
        ] {
            assert!(looks_like_error(line), "{line}");
        }
    }

    #[test]
    fn ordinary_lines() {
        for line in [
            "   Compiling thiserror v1.0.0",
            "src/error.rs",
            "src\\errors\\mod.rs",
            "error.log written",
            "running with fail-fast",
            "Found 0 errors.",
            "0 failed, 12 passed",
            "no errors",
            "errors: 0",
            "failures=0",
            "# fail 0",
            "test shows_error ... ok",
            "test error::tests::fails ... ok",
            "✓ shows an error when empty",
            "ok 2 - reports the error",
            "all good",
        ] {
            assert!(!looks_like_error(line), "{line}");
        }
    }

    #[test]
    fn cleaning() {
        for (raw, text) in [
            ("\x1b[1;31merror\x1b[0m: x", "error: x"),
            ("\x1b]0;title\x07after", "after"),
            ("\x1b]8;;http://a\x1b\\link\x1b]8;;\x1b\\", "link"),
            ("\x1b(Bplain\x08\x00", "plain"),
            ("a\tb", "a\tb"),
            ("cut \x1b[3", "cut "),
        ] {
            assert_eq!(clean(raw), text);
        }
    }

    #[test]
    fn lines_as_a_terminal_leaves_them() {
        let mut input: &[u8] = b"10%\r50%\r100%\ncrlf\r\ndouble\r\r\n\nlast\r";
        let mut buf = Vec::new();
        let mut lines = Vec::new();
        while read_line(&mut input, &mut buf).expect("read") {
            lines.push(String::from_utf8(buf.clone()).expect("utf-8"));
        }
        assert_eq!(lines, ["100%", "crlf", "double", "", "last"]);
    }
}
