//! shard-jfind: find a key anywhere in nested JSON.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use serde_json::{Deserializer, Map, Value};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::process::ExitCode;

const NAME: &str = "shard-jfind";

const HELP: &str = r#"shard-jfind: find a key anywhere in nested JSON.

usage:  shard-jfind [-r | -q] [-c <text>] <key> [<file>]

input:  JSON or JSON Lines, from the file or else stdin. A document can be spread
        over many lines.
output: JSON Lines, one {"line","path","value"} per match, in input order.
          line   where the match's top-level value (its record) starts
          path   for shard-jpick (items.0.id), or in jq form, starting with a ".",
                 when shard-jpick can't address it (.hosts["a.b"].id)
        No match prints nothing and exits 0.

flags:  -c, --contains <text>  only values containing this exact text. Strings are
                               searched as they are, the rest as compact JSON.
        -r, --raw              only the values, one per line, strings unquoted.
        -q, --jq               every path in jq form.
        --                     what follows is the key, even if it starts with "-".

exit:   0 ok, 1 bad input (stderr has a JSON error with the line), 2 bad usage.

example:
  echo '{"id":1,"items":[{"id":2}]}' | shard-jfind id
  {"line":1,"path":"id","value":1}
  {"line":1,"path":"items.0.id","value":2}
"#;

struct Options {
    key: String,
    contains: Option<String>,
    raw: bool,
    jq: bool,
}

/// One step of a path.
#[derive(Clone, Copy)]
enum Seg<'a> {
    Key(&'a str),
    Index(usize),
}

fn main() -> ExitCode {
    let mut contains = None;
    let mut raw = false;
    let mut jq = false;
    let mut only_names = false;
    let mut names: Vec<String> = Vec::new();

    let mut args = std::env::args_os().skip(1).map(|arg| {
        arg.into_string()
            .map_err(|arg| format!("argument isn't valid Unicode: {}", arg.to_string_lossy()))
    });
    while let Some(arg) = args.next() {
        let arg = match arg {
            Ok(arg) => arg,
            Err(message) => return fail(2, "usage", &message, None),
        };
        match arg.as_str() {
            s if only_names || !s.starts_with('-') => names.push(arg),
            "--" => only_names = true,
            "-h" | "--help" => {
                let _ = io::stdout().write_all(HELP.as_bytes());
                return ExitCode::SUCCESS;
            }
            "-r" | "--raw" => raw = true,
            "-q" | "--jq" => jq = true,
            "-c" | "--contains" => match args.next() {
                Some(Ok(text)) => contains = Some(text),
                Some(Err(message)) => return fail(2, "usage", &message, None),
                None => return fail(2, "usage", &format!("{arg} needs some text"), None),
            },
            _ => return fail(2, "usage", &format!("unknown flag {arg}"), None),
        }
    }
    if raw && jq {
        return fail(
            2,
            "usage",
            "-r prints no paths, so --jq can't go with it",
            None,
        );
    }

    let mut names = names.into_iter();
    let (key, file) = match (names.next(), names.next(), names.next()) {
        (Some(key), file, None) => (key, file),
        (None, ..) => return fail(2, "usage", "missing key, see shard-jfind --help", None),
        _ => return fail(2, "usage", "give one key and at most one file", None),
    };
    let options = Options {
        key,
        contains,
        raw,
        jq,
    };

    match file {
        None => search(io::stdin().lock(), &options),
        Some(path) => match open(&path) {
            Ok(file) => search(BufReader::with_capacity(64 * 1024, file), &options),
            Err(why) => fail(1, "read_file", &format!("{path}: {why}"), None),
        },
    }
}

fn open(path: &str) -> Result<File, String> {
    let why = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => "no such file".to_string(),
        _ => e.to_string(),
    };
    // Opening a folder fails differently on each system, so look first.
    if std::fs::metadata(path).map_err(why)?.is_dir() {
        return Err("is a folder".to_string());
    }
    File::open(path).map_err(why)
}

fn search(input: impl BufRead, options: &Options) -> ExitCode {
    let mut input = Tracked::new(input);
    let mut out = BufWriter::new(io::stdout().lock());

    loop {
        match input.skip_blank() {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                let _ = out.flush();
                return fail(1, "read", &e.to_string(), Some(input.line));
            }
        }
        let (line, column) = (input.line, input.column);
        let record = match next_value(&mut input) {
            Ok(record) => record,
            Err(e) => {
                let _ = out.flush();
                if e.is_io() {
                    return fail(1, "read", &e.to_string(), Some(input.line));
                }
                // serde_json counts from the start of this value, people from the start of the input.
                let at = format!(" at line {} column {}", e.line(), e.column());
                let bad_line = line + e.line().saturating_sub(1);
                let bad_column = e.column() + if e.line() <= 1 { column } else { 0 };
                let why = e.to_string();
                let why = why.strip_suffix(&at).unwrap_or(&why);
                let message = format!("{why} at line {bad_line} column {bad_column}");
                return fail(1, "invalid_json", &message, Some(bad_line));
            }
        };
        // After a bare number, true, false or null, serde_json has also taken the byte that follows.
        // Unless that was white space, it was the start of something we'd otherwise lose.
        let bare = record.is_number() || record.is_boolean() || record.is_null();
        if bare && input.last.is_some_and(|b| !is_blank(b)) {
            let _ = out.flush();
            let message = format!(
                "trailing characters at line {} column {}",
                input.line, input.column
            );
            return fail(1, "invalid_json", &message, Some(input.line));
        }
        if let Err(e) = walk(&mut out, &record, line, &mut Vec::new(), options) {
            return write_failed(e);
        }
    }

    match out.flush() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => write_failed(e),
    }
}

/// Reads one JSON value and leaves the input just after it.
fn next_value(input: &mut Tracked<impl BufRead>) -> serde_json::Result<Value> {
    let mut values = Deserializer::from_reader(&mut *input).into_iter::<Value>();
    // `skip_blank` found something, so there is a value or an error.
    let value = values.next().unwrap_or(Ok(Value::Null));
    drop(values);
    value
}

/// White space as JSON sees it.
fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// Counts lines and columns as the input goes by.
struct Tracked<R> {
    inner: R,
    line: usize,
    /// Bytes read so far on this line.
    column: usize,
    /// What the last read gave, `None` if that was the end of the input.
    last: Option<u8>,
    started: bool,
}

impl<R: BufRead> Tracked<R> {
    fn new(inner: R) -> Self {
        Tracked {
            inner,
            line: 1,
            column: 0,
            last: None,
            started: false,
        }
    }

    /// Moves to the next byte that isn't JSON white space. False at the end of the input.
    fn skip_blank(&mut self) -> io::Result<bool> {
        if !self.started {
            self.started = true;
            // PowerShell can put a BOM at the start of what it pipes.
            if self.inner.fill_buf()?.starts_with(b"\xef\xbb\xbf") {
                self.inner.consume(3);
            }
        }
        loop {
            let byte = match self.inner.fill_buf() {
                Ok(chunk) => chunk.first().copied(),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            match byte {
                None => return Ok(false),
                Some(b) if is_blank(b) => {
                    self.inner.consume(1);
                    self.count(b);
                }
                Some(_) => return Ok(true),
            }
        }
    }

    fn count(&mut self, byte: u8) {
        if byte == b'\n' {
            self.line += 1;
            self.column = 0;
        } else {
            self.column += 1;
        }
    }
}

impl<R: BufRead> Read for Tracked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        for &byte in &buf[..n] {
            self.count(byte);
        }
        self.last = buf[..n].last().copied();
        Ok(n)
    }
}

fn walk<'a>(
    out: &mut impl Write,
    value: &'a Value,
    line: usize,
    path: &mut Vec<Seg<'a>>,
    options: &Options,
) -> io::Result<()> {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                path.push(Seg::Key(key));
                if *key == options.key && wanted(child, options) {
                    write_match(out, child, line, path, options)?;
                }
                walk(out, child, line, path, options)?;
                path.pop();
            }
        }
        Value::Array(items) => {
            for (index, child) in items.iter().enumerate() {
                path.push(Seg::Index(index));
                walk(out, child, line, path, options)?;
                path.pop();
            }
        }
        _ => {}
    }
    Ok(())
}

fn wanted(value: &Value, options: &Options) -> bool {
    match (&options.contains, value) {
        (None, _) => true,
        (Some(text), Value::String(s)) => s.contains(text),
        (Some(text), other) => other.to_string().contains(text),
    }
}

fn write_match(
    out: &mut impl Write,
    value: &Value,
    line: usize,
    path: &[Seg],
    options: &Options,
) -> io::Result<()> {
    if options.raw {
        match value {
            // A string with a line break in it stays quoted, so it's always one line per match.
            Value::String(s) if !s.contains(['\n', '\r']) => out.write_all(s.as_bytes())?,
            v => serde_json::to_writer(&mut *out, v)?,
        }
        return out.write_all(b"\n");
    }
    let path = match jpick_path(path) {
        Some(path) if !options.jq => path,
        _ => jq_path(path),
    };
    // Written by hand so a big value isn't copied just to go in a record.
    write!(out, "{{\"line\":{line},\"path\":")?;
    serde_json::to_writer(&mut *out, &path)?;
    out.write_all(b",\"value\":")?;
    serde_json::to_writer(&mut *out, value)?;
    out.write_all(b"}\n")
}

/// `items.0.id`, or `None` if shard-jpick would read the path as something else.
fn jpick_path(path: &[Seg]) -> Option<String> {
    let mut text = String::new();
    for (i, seg) in path.iter().enumerate() {
        if i > 0 {
            text.push('.');
        }
        match seg {
            Seg::Key(key) => {
                if key.is_empty() || key.contains(['.', ',']) || key.trim() != *key {
                    return None;
                }
                text.push_str(key);
            }
            Seg::Index(index) => {
                let _ = write!(text, "{index}");
            }
        }
    }
    (!text.starts_with('-')).then_some(text)
}

/// `.items[0]["a.b"].id`
fn jq_path(path: &[Seg]) -> String {
    let mut text = String::new();
    for (i, seg) in path.iter().enumerate() {
        match seg {
            Seg::Key(key) if is_identifier(key) => {
                text.push('.');
                text.push_str(key);
            }
            other => {
                // jq wants `.[0]` at the start but `.a[0]` further in.
                if i == 0 {
                    text.push('.');
                }
                let _ = match other {
                    Seg::Key(key) => write!(text, "[{}]", Value::from(*key)),
                    Seg::Index(index) => write!(text, "[{index}]"),
                };
            }
        }
    }
    text
}

fn is_identifier(key: &str) -> bool {
    !key.is_empty()
        && !key.starts_with(|c: char| c.is_ascii_digit())
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The reader on the other end of the pipe went away (`shard-jfind a | head -1`). That's fine.
fn write_failed(e: io::Error) -> ExitCode {
    if e.kind() == io::ErrorKind::BrokenPipe {
        ExitCode::SUCCESS
    } else {
        fail(1, "write", &e.to_string(), None)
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
