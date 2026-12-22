//! shard-swap: make exact text replacements across files.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const NAME: &str = "shard-swap";

const HELP: &str = r#"shard-swap: make exact text replacements across files.

usage:  shard-swap [-n]

input:  JSON Lines on stdin, one edit per line:
          {"file":"a.txt","old":"exact text","new":"other text","count":1}
        count is how many matches there must be, default 1. All are replaced.
        Edits to the same file apply in order.
output: JSON Lines on stdout, one record per file changed.

Every edit is checked before anything is written. If one fails, no file changes.
\n and \r\n in old match either kind in the file. The file keeps its own line
endings, BOM and everything else.

flags:  -n, --dry-run  do every check and print the records, but write nothing.

exit:   0 ok, 1 bad edit or file problem (stderr has a JSON error with the input
        line), 2 bad usage.

example:
  echo '{"file":"notes.md","old":"port 80","new":"port 8080"}' | shard-swap
  {"file":"notes.md","edits":1,"replacements":1}
"#;

struct Edit {
    file: String,
    /// Line breaks here are always `\n`.
    old: Vec<u8>,
    /// As given, `\r\n` included.
    new: Vec<u8>,
    count: usize,
}

struct Target {
    /// The path as first given.
    file: String,
    path: PathBuf,
    /// The input line that first named it.
    line: usize,
    before: Vec<u8>,
    after: Vec<u8>,
    edits: usize,
    replacements: usize,
}

struct Failure {
    kind: &'static str,
    message: String,
    line: Option<usize>,
    file: Option<String>,
}

impl Failure {
    fn new(kind: &'static str, message: impl Into<String>, line: usize) -> Self {
        Failure {
            kind,
            message: message.into(),
            line: Some(line),
            file: None,
        }
    }

    fn file(mut self, file: &str) -> Self {
        self.file = Some(file.to_string());
        self
    }
}

fn main() -> ExitCode {
    let mut dry_run = false;

    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("-h" | "--help") => {
                let _ = io::stdout().write_all(HELP.as_bytes());
                return ExitCode::SUCCESS;
            }
            Some("-n" | "--dry-run") => dry_run = true,
            _ => {
                let message = format!(
                    "unexpected argument {}, edits go on stdin, see shard-swap --help",
                    arg.to_string_lossy()
                );
                return fail(2, "usage", &message, None, None);
            }
        }
    }

    let changed = check(io::stdin().lock()).and_then(|targets| {
        if !dry_run {
            write_all(&targets)?;
        }
        Ok(targets)
    });
    let changed = match changed {
        Ok(targets) => targets,
        Err(f) => return fail(1, f.kind, &f.message, f.line, f.file.as_deref()),
    };

    match print_records(&changed) {
        // The reader on the other end of the pipe went away. That's fine.
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
            fail(1, "write", &e.to_string(), None, None)
        }
        _ => ExitCode::SUCCESS,
    }
}

/// Applies every edit in memory and gives back the files that would change.
fn check(mut input: impl BufRead) -> Result<Vec<Target>, Failure> {
    let mut targets: Vec<Target> = Vec::new();
    let mut by_path: HashMap<PathBuf, usize> = HashMap::new();
    let mut buf = String::new();
    let mut line_no = 0usize;

    loop {
        buf.clear();
        line_no += 1;
        match input.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => return Err(Failure::new("read", e.to_string(), line_no)),
        }
        let mut line = buf.as_str();
        if line_no == 1 {
            // PowerShell can put a BOM at the start of what it pipes.
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let value: Value = serde_json::from_str(line)
            .map_err(|e| Failure::new("invalid_json", e.to_string(), line_no))?;
        let edit = parse_edit(&value).map_err(|m| Failure::new("bad_edit", m, line_no))?;

        let unreadable = |e: io::Error| {
            let message = format!("can't read {}: {e}", edit.file);
            Failure::new("read_file", message, line_no).file(&edit.file)
        };
        // Two spellings of one file have to share the same text.
        let path = fs::canonicalize(&edit.file).map_err(unreadable)?;
        let index = match by_path.get(&path) {
            Some(&i) => i,
            None => {
                let before = fs::read(&path).map_err(unreadable)?;
                targets.push(Target {
                    file: edit.file.clone(),
                    path: path.clone(),
                    line: line_no,
                    after: before.clone(),
                    before,
                    edits: 0,
                    replacements: 0,
                });
                by_path.insert(path, targets.len() - 1);
                targets.len() - 1
            }
        };

        let target = &mut targets[index];
        target.after = apply(&target.after, &edit)
            .map_err(|(kind, message)| Failure::new(kind, message, line_no).file(&edit.file))?;
        target.edits += 1;
        target.replacements += edit.count;
    }

    targets.retain(|t| t.before != t.after);
    for t in &targets {
        // Opening for writing without truncating changes nothing.
        fs::OpenOptions::new()
            .write(true)
            .open(&t.path)
            .map_err(|e| write_failure(t, &e))?;
    }
    Ok(targets)
}

fn parse_edit(value: &Value) -> Result<Edit, String> {
    let Value::Object(map) = value else {
        return Err("an edit must be an object with file, old and new".into());
    };
    if let Some(key) = map
        .keys()
        .find(|k| !matches!(k.as_str(), "file" | "old" | "new" | "count"))
    {
        return Err(format!(
            "unknown field {key}, an edit has file, old, new and count"
        ));
    }
    let text = |key: &str| match map.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("{key} must be a string")),
        None => Err(format!("missing {key}")),
    };
    let file = text("file")?;
    let old = text("old")?.replace("\r\n", "\n");
    let new = text("new")?;
    let count = match map.get("count") {
        None => 1,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or("count must be a whole number from 1")?,
    };
    if old.is_empty() {
        return Err("old can't be empty".into());
    }
    if old == new.replace("\r\n", "\n") {
        return Err("old and new are the same, apart from any line endings".into());
    }
    Ok(Edit {
        file,
        old: old.into_bytes(),
        new: new.into_bytes(),
        count,
    })
}

/// Makes one edit, or says why it can't be made.
fn apply(text: &[u8], edit: &Edit) -> Result<Vec<u8>, (&'static str, String)> {
    let mut matches: Vec<(usize, usize)> = Vec::new();
    for start in 0..text.len() {
        // The `\n` of a `\r\n` isn't a line break of its own.
        if text[start] == b'\n' && start > 0 && text[start - 1] == b'\r' {
            continue;
        }
        let Some(end) = match_at(text, start, &edit.old) else {
            continue;
        };
        if matches.last().is_some_and(|&(_, last)| start < last) {
            let message = format!(
                "matches overlap in {}, give more surrounding text",
                edit.file
            );
            return Err(("overlap", message));
        }
        matches.push((start, end));
    }
    if matches.is_empty() {
        return Err(("no_match", format!("old text not found in {}", edit.file)));
    }
    if matches.len() != edit.count {
        let message = format!(
            "expected {} but found {} in {}",
            edit.count,
            matches.len(),
            edit.file
        );
        return Err(("wrong_count", message));
    }

    // Leave alone whatever old and new share at each end.
    let new = lines_of(&edit.new);
    let old = &edit.old;
    let head = old
        .iter()
        .zip(&new.text)
        .take_while(|(a, b)| a == b)
        .count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new.text[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let old_middle = &old[head..old.len() - tail];
    let new_middle = &new.text[head..new.text.len() - tail];
    let breaks_in_head = count_breaks(&old[..head]);

    let mut out = Vec::with_capacity(text.len() + edit.new.len());
    let mut copied = 0;
    for (start, end) in matches {
        let from = match_at(text, start, &old[..head]).unwrap_or(start);
        let to = match_at(text, from, old_middle).unwrap_or(end);
        out.extend_from_slice(&text[copied..from]);

        let replaced = lines_of(&text[from..to]).crlf;
        let nearest = replaced
            .last()
            .copied()
            .or_else(|| ending_near(text, from, to));
        let mut nth = 0;
        for &byte in new_middle {
            if byte == b'\n' {
                let as_given = new.crlf.get(breaks_in_head + nth).copied();
                let crlf = replaced.get(nth).copied().or(nearest).or(as_given);
                if crlf == Some(true) {
                    out.push(b'\r');
                }
                nth += 1;
            }
            out.push(byte);
        }
        copied = to;
    }
    out.extend_from_slice(&text[copied..]);
    Ok(out)
}

/// Where `old` ends if it matches at `start`. A `\n` in `old` also matches `\r\n`.
fn match_at(text: &[u8], start: usize, old: &[u8]) -> Option<usize> {
    let mut at = start;
    for &want in old {
        let is_crlf = text.get(at) == Some(&b'\r') && text.get(at + 1) == Some(&b'\n');
        if is_crlf {
            if want != b'\n' {
                return None;
            }
            at += 2;
        } else {
            if *text.get(at)? != want {
                return None;
            }
            at += 1;
        }
    }
    Some(at)
}

struct Lines {
    /// The text with every line break as `\n`.
    text: Vec<u8>,
    /// For each line break in order, whether it was `\r\n`.
    crlf: Vec<bool>,
}

fn lines_of(raw: &[u8]) -> Lines {
    let mut text = Vec::with_capacity(raw.len());
    let mut crlf = Vec::new();
    for (i, &byte) in raw.iter().enumerate() {
        if byte == b'\r' && raw.get(i + 1) == Some(&b'\n') {
            continue;
        }
        if byte == b'\n' {
            crlf.push(i > 0 && raw[i - 1] == b'\r');
        }
        text.push(byte);
    }
    Lines { text, crlf }
}

fn count_breaks(text: &[u8]) -> usize {
    text.iter().filter(|b| **b == b'\n').count()
}

/// Whether the next line break after `to` is `\r\n`, or the last one before `from`
/// if there isn't a next. None when the file has neither.
fn ending_near(text: &[u8], from: usize, to: usize) -> Option<bool> {
    let next = text[to..].iter().position(|b| *b == b'\n').map(|i| to + i);
    let at = next.or_else(|| text[..from].iter().rposition(|b| *b == b'\n'))?;
    Some(at > 0 && text[at - 1] == b'\r')
}

/// Writes every file, putting back the ones already done if one fails.
fn write_all(targets: &[Target]) -> Result<(), Failure> {
    for (i, target) in targets.iter().enumerate() {
        let Err(e) = overwrite(&target.path, &target.after) else {
            continue;
        };
        let mut failure = write_failure(target, &e);
        for done in &targets[..=i] {
            // The failed file may never have been touched, so look before calling it lost.
            let restored = overwrite(&done.path, &done.before).is_ok()
                || fs::read(&done.path).is_ok_and(|now| now == done.before);
            if !restored {
                failure.message += &format!(", and couldn't put {} back", done.file);
            }
        }
        return Err(failure);
    }
    Ok(())
}

/// Writes in place, so permissions, links and other attributes stay as they were.
fn overwrite(path: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)?
        .write_all(bytes)
}

fn write_failure(target: &Target, e: &io::Error) -> Failure {
    let message = format!("can't write {}: {e}", target.file);
    Failure::new("write_file", message, target.line).file(&target.file)
}

fn print_records(targets: &[Target]) -> io::Result<()> {
    let mut out = BufWriter::new(io::stdout().lock());
    for t in targets {
        let mut record = Map::new();
        record.insert("file".into(), t.file.as_str().into());
        record.insert("edits".into(), t.edits.into());
        record.insert("replacements".into(), t.replacements.into());
        serde_json::to_writer(&mut out, &Value::Object(record))?;
        out.write_all(b"\n")?;
    }
    out.flush()
}

/// Every shard reports errors the same way: one JSON object on stderr.
fn fail(code: u8, kind: &str, message: &str, line: Option<usize>, file: Option<&str>) -> ExitCode {
    let mut err = Map::new();
    err.insert("tool".into(), NAME.into());
    err.insert("error".into(), kind.into());
    err.insert("message".into(), message.into());
    if let Some(n) = line {
        err.insert("line".into(), n.into());
    }
    if let Some(f) = file {
        err.insert("file".into(), f.into());
    }
    let _ = writeln!(io::stderr(), "{}", Value::Object(err));
    ExitCode::from(code)
}
