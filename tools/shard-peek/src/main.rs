//! shard-peek: print chosen line ranges from several files.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use serde_json::{Map, Value};
use std::borrow::Cow;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::process::ExitCode;

const NAME: &str = "shard-peek";

const HELP: &str = r#"shard-peek: print chosen line ranges from several files.

usage:  shard-peek [-j] [-m <n>] [<file>:<range>...]

input:  specs as arguments, or one per line on stdin when there are none.
          a.ts:10-40  lines 10 to 40    a.ts:10  just line 10
          a.ts:10-    10 to the end     C:\x\a.ts:10-40 works too
output: for each spec, a header "== <spec>", then each line as its number, a tab
        and its text without the line ending. If the range goes past the end,
        "-- file ends at line N" follows. A long line ends with
        " [cut, 500 of 12034 bytes]".

flags:  -j, --json           JSON Lines: {"file","line","text"}, with "cut_from"
                             (full length) on a cut line, and {"file","ends_at"}
                             when a range goes past the end.
        -m, --max-bytes <n>  cut lines longer than n bytes, default 500, 0 never.

exit:   0 ok, 1 a spec failed (the rest still print, one JSON error on stderr
        covers every failure), 2 bad usage.

example:
  shard-peek src/a.ts:10-11 README.md:1
  == src/a.ts:10-11
  10	const a = 1;
  11	const b = 2;
  == README.md:1
  1	# My project
"#;

const DEFAULT_MAX: usize = 500;

struct Spec<'a> {
    text: &'a str,
    file: &'a str,
    start: u64,
    /// The last line wanted, or `None` for the rest of the file.
    end: Option<u64>,
}

impl<'a> Spec<'a> {
    fn parse(text: &'a str) -> Result<Self, String> {
        let bad = || format!("{text}: not <file>:<start>-<end>, <file>:<line> or <file>:<start>-");
        let (file, range) = text.rsplit_once(':').ok_or_else(bad)?;
        let (start, end) = match range.split_once('-') {
            None => (range, Some(range)),
            Some((start, "")) => (start, None),
            Some((start, end)) => (start, Some(end)),
        };
        let start = line_number(start).ok_or_else(bad)?;
        let end = match end {
            Some(end) => Some(line_number(end).ok_or_else(bad)?),
            None => None,
        };
        if file.is_empty() {
            return Err(bad());
        }
        if start == 0 {
            return Err(format!("{text}: lines count from 1"));
        }
        if end.is_some_and(|end| end < start) {
            return Err(format!("{text}: the range ends before it starts"));
        }
        Ok(Spec {
            text,
            file,
            start,
            end,
        })
    }
}

/// Digits only, because `parse` alone would also take `+5`.
fn line_number(s: &str) -> Option<u64> {
    if s.bytes().all(|b| b.is_ascii_digit()) {
        s.parse().ok()
    } else {
        None
    }
}

struct Options {
    json: bool,
    max: usize,
}

/// Why a spec couldn't be printed. The other specs still are.
struct Failure {
    kind: &'static str,
    message: String,
}

enum Stop {
    Spec(Failure),
    Write(io::Error),
}

impl From<io::Error> for Stop {
    fn from(e: io::Error) -> Self {
        Stop::Write(e)
    }
}

/// Everything that failed, folded into the one error object a shard may print.
#[derive(Default)]
struct Failures {
    first: Option<(&'static str, Option<usize>)>,
    messages: Vec<String>,
}

impl Failures {
    fn add(&mut self, failure: Failure, line: Option<usize>) {
        self.first.get_or_insert((failure.kind, line));
        self.messages.push(failure.message);
    }
}

fn main() -> ExitCode {
    let mut options = Options {
        json: false,
        max: DEFAULT_MAX,
    };
    let mut texts: Vec<String> = Vec::new();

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
            "-j" | "--json" => options.json = true,
            "-m" | "--max-bytes" => {
                let value = args.next().and_then(|v| v.to_str()?.parse().ok());
                let Some(max) = value else {
                    let message = format!("{arg} needs a whole number of bytes");
                    return fail(2, "usage", &message, None);
                };
                options.max = if max == 0 { usize::MAX } else { max };
            }
            s if s.starts_with('-') => {
                return fail(2, "usage", &format!("unknown flag {s}"), None);
            }
            s => texts.push(s.to_string()),
        }
    }

    let mut specs = Vec::with_capacity(texts.len());
    for text in &texts {
        match Spec::parse(text) {
            Ok(spec) => specs.push(spec),
            Err(message) => return fail(2, "usage", &message, None),
        }
    }

    let mut out = BufWriter::new(io::stdout().lock());
    let mut failures = Failures::default();
    let printed = if specs.is_empty() {
        peek_stdin(&mut out, &options, &mut failures)
    } else {
        peek_all(&mut out, &specs, &options, &mut failures)
    };

    match printed.and_then(|()| out.flush()) {
        Ok(()) => {}
        // The reader on the other end of the pipe went away. That's fine.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return ExitCode::SUCCESS,
        Err(e) => return fail(1, "write", &e.to_string(), None),
    }
    match failures.first {
        None => ExitCode::SUCCESS,
        Some((kind, line)) => fail(1, kind, &failures.messages.join("; "), line),
    }
}

fn peek_all(
    out: &mut impl Write,
    specs: &[Spec],
    options: &Options,
    failures: &mut Failures,
) -> io::Result<()> {
    for spec in specs {
        match peek(out, spec, options) {
            Ok(()) => {}
            Err(Stop::Spec(failure)) => failures.add(failure, None),
            Err(Stop::Write(e)) => return Err(e),
        }
    }
    Ok(())
}

fn peek_stdin(out: &mut impl Write, options: &Options, failures: &mut Failures) -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut buf = String::new();
    let mut line_no = 0usize;

    loop {
        buf.clear();
        line_no += 1;
        match input.read_line(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) => {
                let message = format!("stdin: {e}");
                failures.add(
                    Failure {
                        kind: "read",
                        message,
                    },
                    Some(line_no),
                );
                return Ok(());
            }
        }
        // PowerShell can put a BOM at the start of what it pipes.
        let text = buf.strip_prefix('\u{feff}').unwrap_or(&buf).trim();
        if text.is_empty() {
            continue;
        }
        let printed = Spec::parse(text)
            .map_err(|message| {
                Stop::Spec(Failure {
                    kind: "bad_spec",
                    message,
                })
            })
            .and_then(|spec| peek(out, &spec, options));
        match printed {
            Ok(()) => {}
            Err(Stop::Spec(failure)) => failures.add(failure, Some(line_no)),
            Err(Stop::Write(e)) => return Err(e),
        }
    }
}

fn peek(out: &mut impl Write, spec: &Spec, options: &Options) -> Result<(), Stop> {
    let failed = |kind, why: &str| {
        Stop::Spec(Failure {
            kind,
            message: format!("{}: {why}", spec.file),
        })
    };
    let read_failed = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => failed("read_file", "no such file"),
        _ => failed("read_file", &e.to_string()),
    };

    let path = native_path(spec.file);
    // Opening a folder fails differently on each system, so look first.
    if std::fs::metadata(&*path).map_err(read_failed)?.is_dir() {
        return Err(failed("read_file", "is a folder"));
    }
    let mut input = BufReader::with_capacity(64 * 1024, File::open(&*path).map_err(read_failed)?);
    let head = input.fill_buf().map_err(read_failed)?;
    if head.contains(&0) {
        return Err(failed("not_text", "has NUL bytes, so it isn't UTF-8 text"));
    }
    if head.starts_with(b"\xef\xbb\xbf") {
        input.consume(3);
    }

    if !options.json {
        writeln!(out, "== {}", spec.text)?;
    }

    // `line_no` is the last line read, so at the end of the file it's the line count.
    let mut line_no = 0u64;
    while line_no + 1 < spec.start {
        if input.skip_until(b'\n').map_err(read_failed)? == 0 {
            return Ok(past_end(out, spec, options, line_no)?);
        }
        line_no += 1;
    }
    let mut kept = Vec::new();
    while spec.end.is_none_or(|end| line_no < end) {
        match read_capped(&mut input, &mut kept, options.max).map_err(read_failed)? {
            Some(full_len) => {
                line_no += 1;
                write_line(out, spec, options, line_no, &kept, full_len)?;
            }
            None if spec.end.is_some() || line_no < spec.start => {
                return Ok(past_end(out, spec, options, line_no)?);
            }
            None => break,
        }
    }
    Ok(())
}

/// Git Bash leaves `/c/work/a.ts:10-40` as it is, and Windows can't open that.
fn native_path(file: &str) -> Cow<'_, str> {
    match file.as_bytes() {
        [b'/', drive, b'/', ..] if cfg!(windows) && drive.is_ascii_alphabetic() => {
            Cow::Owned(format!("{}:{}", *drive as char, &file[2..]))
        }
        _ => Cow::Borrowed(file),
    }
}

/// Reads one line, keeping at most `max` bytes of it so a huge line costs no memory.
/// Gives back the line's full length without its ending, or `None` at the end of the file.
fn read_capped(
    input: &mut impl BufRead,
    kept: &mut Vec<u8>,
    max: usize,
) -> io::Result<Option<usize>> {
    kept.clear();
    let mut len = 0usize;
    // How many `\r` the line ends with so far. They're only part of the ending if it stops there.
    let mut returns = 0usize;
    let mut read_any = false;

    loop {
        let chunk = match input.fill_buf() {
            Ok(chunk) => chunk,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if chunk.is_empty() {
            if !read_any {
                return Ok(None);
            }
            break;
        }
        read_any = true;
        let newline = chunk.iter().position(|&b| b == b'\n');
        let part = &chunk[..newline.unwrap_or(chunk.len())];

        kept.extend_from_slice(&part[..part.len().min(max - kept.len())]);
        len += part.len();
        let trailing = part.iter().rev().take_while(|&&b| b == b'\r').count();
        returns = if trailing == part.len() {
            returns + trailing
        } else {
            trailing
        };

        let used = part.len() + usize::from(newline.is_some());
        input.consume(used);
        if newline.is_some() {
            break;
        }
    }

    len -= returns;
    kept.truncate(len);
    if kept.len() < len {
        drop_split_char(kept);
    }
    Ok(Some(len))
}

/// Drops a UTF-8 character that the cut left incomplete at the end.
fn drop_split_char(kept: &mut Vec<u8>) {
    let tail = kept.iter().rev().take(4);
    let Some(back) = tail.map(|b| b & 0xC0 != 0x80).position(|lead| lead) else {
        return;
    };
    let at = kept.len() - 1 - back;
    let width = match kept[at] {
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    };
    if at + width > kept.len() {
        kept.truncate(at);
    }
}

fn write_line(
    out: &mut impl Write,
    spec: &Spec,
    options: &Options,
    line_no: u64,
    kept: &[u8],
    full_len: usize,
) -> io::Result<()> {
    let cut = kept.len() < full_len;
    let text = String::from_utf8_lossy(kept);
    if options.json {
        let mut record = Map::new();
        record.insert("file".into(), spec.file.into());
        record.insert("line".into(), line_no.into());
        record.insert("text".into(), text.into());
        if cut {
            record.insert("cut_from".into(), full_len.into());
        }
        return writeln!(out, "{}", Value::Object(record));
    }
    write!(out, "{line_no}\t{text}")?;
    if cut {
        write!(out, " [cut, {} of {full_len} bytes]", kept.len())?;
    }
    out.write_all(b"\n")
}

fn past_end(
    out: &mut impl Write,
    spec: &Spec,
    options: &Options,
    last_line: u64,
) -> io::Result<()> {
    if options.json {
        let mut record = Map::new();
        record.insert("file".into(), spec.file.into());
        record.insert("ends_at".into(), last_line.into());
        writeln!(out, "{}", Value::Object(record))
    } else if last_line == 0 {
        writeln!(out, "-- file is empty")
    } else {
        writeln!(out, "-- file ends at line {last_line}")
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
