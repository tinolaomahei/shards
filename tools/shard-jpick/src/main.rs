//! shard-jpick: keep only the named fields from each JSON Lines record.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use serde_json::{Map, Value};
use std::io::{self, BufRead, BufWriter, Write};
use std::process::ExitCode;

const NAME: &str = "shard-jpick";

const HELP: &str = r#"shard-jpick: keep only the named fields from each JSON Lines record.

usage:  shard-jpick [-r] <path>[,<path>...]

input:  JSON Lines on stdin, one value per line. Blank lines are skipped.
output: JSON Lines on stdout, one object per record, keys in the order given.
        With -r and a single path, the bare value per line instead.
        Strings print unquoted, everything else prints as JSON.

paths:  a.b.c walks into objects, a.0 indexes into arrays.
        A path that isn't there becomes null.

exit:   0 ok, 1 bad input (stderr has a JSON error with the line), 2 bad usage.

example:
  echo '{"id":1,"user":{"name":"ana"},"x":true}' | shard-jpick id,user.name
  {"id":1,"user.name":"ana"}
"#;

struct Path {
    key: String,
    segs: Vec<String>,
}

impl Path {
    fn parse(key: &str) -> Self {
        Path {
            key: key.to_string(),
            segs: key.split('.').map(String::from).collect(),
        }
    }
}

fn main() -> ExitCode {
    let mut raw = false;
    let mut spec: Option<String> = None;

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                let _ = io::stdout().write_all(HELP.as_bytes());
                return ExitCode::SUCCESS;
            }
            "-r" | "--raw" => raw = true,
            s if s.starts_with('-') && s.len() > 1 => {
                return fail(2, "usage", &format!("unknown flag {s}"), None);
            }
            s => {
                if spec.is_some() {
                    return fail(2, "usage", "give one comma-separated list of paths", None);
                }
                spec = Some(s.to_string());
            }
        }
    }

    let Some(spec) = spec else {
        return fail(2, "usage", "missing paths, see shard-jpick --help", None);
    };
    let paths: Vec<Path> = spec
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(Path::parse)
        .collect();
    if paths.is_empty() {
        return fail(2, "usage", "missing paths, see shard-jpick --help", None);
    }
    if raw && paths.len() != 1 {
        return fail(2, "usage", "-r takes exactly one path", None);
    }

    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut buf = String::new();
    let mut line_no = 0usize;

    loop {
        buf.clear();
        match input.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => line_no += 1,
            Err(e) => {
                let _ = out.flush();
                return fail(1, "read", &e.to_string(), Some(line_no + 1));
            }
        }
        let line = buf.trim();
        if line.is_empty() {
            continue;
        }
        let record: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                let _ = out.flush();
                return fail(1, "invalid_json", &e.to_string(), Some(line_no));
            }
        };
        let written = if raw {
            write_raw(&mut out, lookup(&record, &paths[0].segs))
        } else {
            write_picked(&mut out, &record, &paths)
        };
        if let Err(e) = written {
            return write_failed(e);
        }
    }

    match out.flush() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => write_failed(e),
    }
}

fn lookup<'a>(mut value: &'a Value, segs: &[String]) -> Option<&'a Value> {
    for seg in segs {
        value = match value {
            Value::Object(map) => map.get(seg)?,
            Value::Array(items) => items.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(value)
}

fn write_picked(out: &mut impl Write, record: &Value, paths: &[Path]) -> io::Result<()> {
    let mut picked = Map::with_capacity(paths.len());
    for path in paths {
        let value = lookup(record, &path.segs).cloned().unwrap_or(Value::Null);
        picked.insert(path.key.clone(), value);
    }
    serde_json::to_writer(&mut *out, &Value::Object(picked))?;
    out.write_all(b"\n")
}

fn write_raw(out: &mut impl Write, value: Option<&Value>) -> io::Result<()> {
    match value {
        // A string with a line break in it stays quoted, so it's always one line per record.
        Some(Value::String(s)) if !s.contains(['\n', '\r']) => out.write_all(s.as_bytes())?,
        Some(v) => serde_json::to_writer(&mut *out, v)?,
        None => out.write_all(b"null")?,
    }
    out.write_all(b"\n")
}

/// The reader on the other end of the pipe went away (`shard-jpick a | head -1`). That's fine.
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
