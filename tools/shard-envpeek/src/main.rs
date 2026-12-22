//! shard-envpeek: read .env settings with secret values hidden.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.
//!
//! Everything starts out hidden. A value is only printed when `harmless` recognises it, and a
//! key only when `Key::parse` is happy it's a name. No error may include text from a file.

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::{self, BufWriter, Read, Write};
use std::process::ExitCode;

const NAME: &str = "shard-envpeek";

const HELP: &str = r#"shard-envpeek: read .env settings with secret values hidden.

usage:  shard-envpeek [-k <pattern>]... [<file>...]

input:  .env files, or the text of one on stdin when there are none.
output: JSON Lines on stdout, one record per setting:
          {"file","line","key","state","value","problems"}
        state is "set" (value shown), "empty" or "hidden". value is only there
        when it's shown, problems only when there are any, file not for stdin.
        key is null when the line has no name that's safe to print.

shown:  true/false and the like, numbers up to 6 digits, localhost with a port,
        localhost URLs with no credentials, and names like "production" when
        the key ends in ENV, MODE, LEVEL and so on. Everything else is hidden,
        and so is any value whose key looks secret. Nothing can reveal it.

problems: duplicate_key, unclosed_quote, text_after_quote, stray_quote,
        unquoted_hash, unquoted_multiline, not_a_setting, key_looks_secret.

flags:  -k, --key <pattern>  only keys matching the whole pattern, ignoring case.
                             * stands for anything: '*url*'. Can be repeated.

exit:   0 ok (problems too), 1 a file couldn't be read (the rest still print,
        JSON error on stderr), 2 bad usage.

example:
  printf 'DEBUG=true\nTOKEN=12345\n' | shard-envpeek
  {"line":1,"key":"DEBUG","state":"set","value":"true"}
  {"line":2,"key":"TOKEN","state":"hidden"}
"#;

/// How far to look for the closing quote of a value that runs over several lines.
const MAX_VALUE_LINES: usize = 1000;

/// More digits than this could be a code, a phone number or an account number.
const MAX_DIGITS: usize = 6;

/// A key with one of these anywhere in it looks secret.
const SECRET_PARTS: &[&str] = &[
    "SECRET",
    "PASS",
    "PWD",
    "KEY",
    "TOKEN",
    "AUTH",
    "CRED",
    "PRIVATE",
    "SALT",
    "HASH",
    "SIGNATURE",
    "SIGNING",
    "COOKIE",
    "SESSION",
    "CERT",
    "DSN",
    "SEED",
    "MNEMONIC",
    "BEARER",
    "JWT",
    "LICENSE",
    "LICENCE",
    "WEBHOOK",
    "CRYPT",
    "CIPHER",
];

/// These turn up inside ordinary words (SHIPPING, PATH), so they have to be a whole word.
const SECRET_WORDS: &[&str] = &[
    "PIN", "PAT", "OTP", "MFA", "SSN", "CVV", "CVC", "SID", "PSK",
];

/// Keys that end in one of these hold a name from `COMMON_NAMES`, not something private.
const NAME_KEYS: &[&str] = &["ENV", "ENVIRONMENT", "MODE", "STAGE", "LEVEL", "LOG"];

const COMMON_NAMES: &[&str] = &[
    "development",
    "dev",
    "production",
    "prod",
    "staging",
    "preview",
    "test",
    "testing",
    "local",
    "trace",
    "debug",
    "verbose",
    "info",
    "warn",
    "warning",
    "error",
    "fatal",
    "silent",
];

const SCHEMES: &[&str] = &[
    "http",
    "https",
    "ws",
    "wss",
    "tcp",
    "grpc",
    "postgres",
    "postgresql",
    "mysql",
    "mariadb",
    "mongodb",
    "redis",
    "rediss",
    "amqp",
    "nats",
    "smtp",
];

fn main() -> ExitCode {
    let mut files: Vec<String> = Vec::new();
    let mut patterns: Vec<String> = Vec::new();

    let mut args = std::env::args_os().skip(1);
    let mut position = 0usize;
    while let Some(arg) = args.next() {
        position += 1;
        let Some(arg) = arg.to_str() else {
            let message = format!("argument {position} isn't valid Unicode");
            return fail(2, "usage", &message);
        };
        match arg {
            "-h" | "--help" => {
                let _ = io::stdout().write_all(HELP.as_bytes());
                return ExitCode::SUCCESS;
            }
            "-k" | "--key" => {
                position += 1;
                match args.next().as_deref().and_then(|p| p.to_str()) {
                    Some(p) if !p.is_empty() => patterns.push(p.to_lowercase()),
                    _ => return fail(2, "usage", "--key needs a pattern, like '*url*'"),
                }
            }
            // Not repeated back: it could be a pasted secret.
            s if s.starts_with('-') => {
                let message = format!("argument {position} is an unknown flag, see {NAME} --help");
                return fail(2, "usage", &message);
            }
            "" => return fail(2, "usage", &format!("argument {position} is empty")),
            s => files.push(s.to_string()),
        }
    }

    let mut out = BufWriter::new(io::stdout().lock());
    let mut failures: Vec<(&str, String)> = Vec::new();
    let mut printed = Ok(());

    if files.is_empty() {
        let mut bytes = Vec::new();
        match io::stdin().lock().read_to_end(&mut bytes) {
            Err(e) => failures.push(("read", format!("stdin: {e}"))),
            Ok(_) => match decode(&bytes) {
                Err(why) => failures.push(("not_text", format!("stdin: {why}"))),
                Ok(text) => printed = write_settings(&mut out, None, &text, &patterns),
            },
        }
    }
    for (i, file) in files.iter().enumerate() {
        let mut failed = |kind, why: &str| {
            // Someone may have pasted a setting where the file goes.
            let name = if file.contains('=') {
                format!("file {}", i + 1)
            } else {
                file.clone()
            };
            failures.push((kind, format!("{name}: {why}")));
        };
        // Opening a folder fails differently on each system, so look first.
        let read = match std::fs::metadata(file) {
            Ok(meta) if meta.is_dir() => {
                failed("read_file", "is a folder");
                continue;
            }
            Ok(_) => std::fs::read(file),
            Err(e) => Err(e),
        };
        match read {
            Err(e) if e.kind() == io::ErrorKind::NotFound => failed("read_file", "no such file"),
            Err(e) => failed("read_file", &e.to_string()),
            Ok(bytes) => match decode(&bytes) {
                Err(why) => failed("not_text", why),
                Ok(text) => {
                    printed = write_settings(&mut out, Some(file), &text, &patterns);
                    if printed.is_err() {
                        break;
                    }
                }
            },
        }
    }

    match printed.and_then(|()| out.flush()) {
        Ok(()) => {}
        // The reader on the other end of the pipe went away. That's fine.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return ExitCode::SUCCESS,
        Err(e) => return fail(1, "write", &e.to_string()),
    }
    match failures.first() {
        None => ExitCode::SUCCESS,
        Some((kind, _)) => {
            let messages: Vec<&str> = failures.iter().map(|(_, m)| m.as_str()).collect();
            fail(1, kind, &messages.join("; "))
        }
    }
}

fn decode(bytes: &[u8]) -> Result<String, &'static str> {
    if bytes.contains(&0) {
        return Err("has NUL bytes, so it isn't UTF-8 text");
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

fn write_settings(
    out: &mut impl Write,
    file: Option<&str>,
    text: &str,
    patterns: &[String],
) -> io::Result<()> {
    let mut settings = parse(text);

    let mut counts: HashMap<&str, usize> = HashMap::new();
    for key in settings.iter().filter_map(|s| s.key) {
        *counts.entry(key).or_default() += 1;
    }
    for setting in &mut settings {
        if setting.key.is_some_and(|key| counts[key] > 1) {
            setting.problems.push("duplicate_key");
        }
    }

    for setting in settings {
        let wanted = |key: &str| {
            let key = key.to_lowercase();
            patterns.iter().any(|p| matches(p, &key))
        };
        if !patterns.is_empty() && !setting.key.is_some_and(wanted) {
            continue;
        }
        let mut record = Map::new();
        if let Some(file) = file {
            record.insert("file".into(), file.into());
        }
        record.insert("line".into(), setting.line.into());
        record.insert("key".into(), setting.key.into());
        let (state, value) = match setting.state {
            State::Set(value) => ("set", Some(value)),
            State::Empty => ("empty", None),
            State::Hidden => ("hidden", None),
        };
        record.insert("state".into(), state.into());
        if let Some(value) = value {
            record.insert("value".into(), value.into());
        }
        if !setting.problems.is_empty() {
            record.insert("problems".into(), setting.problems.into());
        }
        writeln!(out, "{}", Value::Object(record))?;
    }
    Ok(())
}

/// Whether the whole key fits the pattern, where `*` is any run of characters.
fn matches(pattern: &str, key: &str) -> bool {
    let Some((first, rest)) = pattern.split_once('*') else {
        return pattern == key;
    };
    let Some(mut key) = key.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let last = parts.pop().unwrap_or("");
    for part in parts {
        match key.find(part) {
            Some(at) => key = &key[at + part.len()..],
            None => return false,
        }
    }
    key.ends_with(last)
}

struct Setting<'a> {
    line: usize,
    key: Option<&'a str>,
    state: State,
    problems: Vec<&'static str>,
}

enum State {
    /// Only ever made in `parse`, once `harmless` has said yes.
    Set(String),
    Empty,
    Hidden,
}

fn parse(text: &str) -> Vec<Setting<'_>> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut settings = Vec::new();
    // The line before didn't make sense, so this one could be more of the same value.
    let mut after_broken = false;
    let mut at = 0;

    while at < lines.len() {
        let line = lines[at].trim();
        if line.is_empty() || line.starts_with('#') {
            at += 1;
            continue;
        }
        let assignment = match line.strip_prefix("export") {
            Some(rest) if rest.starts_with([' ', '\t']) => rest.trim_start(),
            _ => line,
        };
        let (key, raw) = match assignment.split_once('=') {
            Some((key, raw)) => (Key::parse(key.trim()), raw),
            None => (Key::Invalid, assignment),
        };
        // Read the value whatever the key is like, so the rest of its lines are skipped too.
        let mut found = read_value(&lines, at, raw);

        let rest = raw.trim();
        let base64_end = if rest.is_empty() {
            after_broken
        } else {
            rest.bytes().all(|b| b == b'=')
        };
        let key = match key {
            Key::Name(key) if !base64_end => Some(key),
            Key::Token => {
                found.problems.insert(0, "key_looks_secret");
                None
            }
            _ => {
                found.problems = vec!["not_a_setting"];
                None
            }
        };

        after_broken = found
            .problems
            .iter()
            .any(|p| ["not_a_setting", "unclosed_quote"].contains(p));
        let state = match (key, found.text) {
            (Some(_), Some("")) => State::Empty,
            (Some(key), Some(text)) if harmless(key, text) => State::Set(text.to_string()),
            _ => State::Hidden,
        };
        settings.push(Setting {
            line: at + 1,
            key,
            state,
            problems: found.problems,
        });
        at = found.next;
    }
    settings
}

enum Key<'a> {
    Name(&'a str),
    /// Allowed as a name, but it looks more like a secret.
    Token,
    Invalid,
}

impl<'a> Key<'a> {
    fn parse(key: &'a str) -> Self {
        let starts_well = key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
        let allowed = |b: u8| b.is_ascii_alphanumeric() || b"_-.".contains(&b);
        if !starts_well || !key.bytes().all(allowed) {
            return Key::Invalid;
        }
        // Names are short words. Tokens and base64 have long runs, nearly always with digits.
        let token = key.split(['_', '-', '.']).any(|run| {
            run.len() >= 32 || (run.len() >= 16 && run.bytes().any(|b| b.is_ascii_digit()))
        });
        if token {
            Key::Token
        } else {
            Key::Name(key)
        }
    }
}

struct Found<'a> {
    /// The value, when it's all on one line and there's no doubt where it ends.
    text: Option<&'a str>,
    problems: Vec<&'static str>,
    /// The line to carry on from.
    next: usize,
}

/// Reads the value that starts at `raw`, the part of line `at` after the `=`.
fn read_value<'a>(lines: &[&'a str], at: usize, raw: &'a str) -> Found<'a> {
    let value = raw.trim();
    let mut problems = Vec::new();

    let quote = value.chars().next().filter(|c| "\"'`".contains(*c));
    if let Some(quote) = quote {
        let body = &value[1..];
        if let Some(end) = closing_quote(body, quote) {
            let closed = only_comment(&body[end + 1..]);
            if !closed {
                problems.push("text_after_quote");
            }
            return Found {
                text: closed.then_some(&body[..end]),
                problems,
                next: at + 1,
            };
        }
        let rest = lines.iter().enumerate().skip(at + 1).take(MAX_VALUE_LINES);
        for (i, line) in rest {
            let Some(end) = closing_quote(line, quote) else {
                continue;
            };
            // Text after it means this quote belongs to another setting, so ours was never closed.
            if only_comment(&line[end + 1..]) {
                return Found {
                    text: None,
                    problems,
                    next: i + 1,
                };
            }
            break;
        }
        problems.push("unclosed_quote");
        return Found {
            text: None,
            problems,
            next: pem_end(lines, at, body).unwrap_or(at + 1),
        };
    }

    // A comment needs a space before its `#`.
    let mut value = raw;
    for (i, _) in raw.match_indices('#') {
        if raw[..i].ends_with(char::is_whitespace) {
            value = &raw[..i];
            break;
        }
        if problems.is_empty() {
            problems.push("unquoted_hash");
        }
    }
    let value = value.trim();
    if value.ends_with(['"', '\'', '`']) {
        problems.push("stray_quote");
    }
    let pem = pem_end(lines, at, value);
    if pem.is_some() {
        problems.push("unquoted_multiline");
    }
    Found {
        text: Some(value),
        problems,
        next: pem.unwrap_or(at + 1),
    }
}

fn closing_quote(text: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' && quote == '"' {
            escaped = true;
        } else if c == quote {
            return Some(i);
        }
    }
    None
}

fn only_comment(text: &str) -> bool {
    let text = text.trim();
    text.is_empty() || text.starts_with('#')
}

/// If `value` starts a PEM block that carries on over the next lines, the line after the block.
/// The last line of one can look just like `KEY=`, so it mustn't be read as a setting.
fn pem_end(lines: &[&str], at: usize, value: &str) -> Option<usize> {
    if !value.contains("-----BEGIN") || value.contains("-----END") {
        return None;
    }
    for (i, line) in lines.iter().enumerate().skip(at + 1) {
        if line.contains("-----END") {
            return Some(i + 1);
        }
        if line.contains("-----BEGIN") {
            break;
        }
    }
    // It never ends, so skip only what looks like base64.
    let body = |line: &&&str| {
        let line = line.trim().trim_end_matches('=');
        line.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    };
    Some(at + 1 + lines[at + 1..].iter().take_while(body).count())
}

/// Whether a value is safe to print. When in doubt, it isn't.
fn harmless(key: &str, value: &str) -> bool {
    if looks_secret(key) {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    ["true", "false", "yes", "no", "on", "off"].contains(&lower.as_str())
        || is_plain_number(value)
        || is_local_host(value)
        || is_local_url(value)
        || (COMMON_NAMES.contains(&lower.as_str())
            && words(key).last().is_some_and(|w| is_one_of(w, NAME_KEYS)))
}

fn looks_secret(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper
        .split(|c: char| !c.is_ascii_alphabetic())
        .any(|run| run.ends_with("PW") || SECRET_PARTS.iter().any(|part| run.contains(part)))
        || words(key).iter().any(|w| is_one_of(w, SECRET_WORDS))
}

fn is_one_of(word: &str, list: &[&str]) -> bool {
    list.iter().any(|item| item.eq_ignore_ascii_case(word))
}

/// Splits `DB_PIN2` into `DB` and `PIN`, and `dbPin` into `db` and `Pin`.
fn words(key: &str) -> Vec<&str> {
    let mut words = Vec::new();
    for run in key.split(|c: char| !c.is_ascii_alphabetic()) {
        let bytes = run.as_bytes();
        let mut start = 0;
        for i in 1..bytes.len() {
            if bytes[i - 1].is_ascii_lowercase() && bytes[i].is_ascii_uppercase() {
                words.push(&run[start..i]);
                start = i;
            }
        }
        if start < run.len() {
            words.push(&run[start..]);
        }
    }
    words
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_plain_number(value: &str) -> bool {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, "0"));
    is_digits(whole)
        && is_digits(fraction)
        && (whole == "0" || !whole.starts_with('0'))
        && value.bytes().filter(u8::is_ascii_digit).count() <= MAX_DIGITS
}

/// `localhost` or one of its addresses, with or without a port.
fn is_local_host(value: &str) -> bool {
    ["localhost", "127.0.0.1", "0.0.0.0", "[::1]"]
        .iter()
        .filter_map(|host| value.strip_prefix(host))
        .any(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix(':')
                    .is_some_and(|port| is_digits(port) && port.len() <= 5)
        })
}

/// A URL on this computer with nowhere for a secret to be. `@`, `?`, `#`, `%` and the like all
/// fail, because only the characters below are allowed.
fn is_local_url(value: &str) -> bool {
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    let mut parts = rest.split('/');
    SCHEMES.contains(&scheme)
        && parts.next().is_some_and(is_local_host)
        && parts.all(|part| {
            part.len() <= 20
                && part.bytes().filter(u8::is_ascii_digit).count() <= 2
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
        })
}

/// Every shard reports errors the same way: one JSON object on stderr.
fn fail(code: u8, kind: &str, message: &str) -> ExitCode {
    let mut err = Map::new();
    err.insert("tool".into(), NAME.into());
    err.insert("error".into(), kind.into());
    err.insert("message".into(), message.into());
    let _ = writeln!(io::stderr(), "{}", Value::Object(err));
    ExitCode::from(code)
}
