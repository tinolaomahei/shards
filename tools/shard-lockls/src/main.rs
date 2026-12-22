//! shard-lockls: list the resolved packages in a package-lock.json or pnpm-lock.yaml.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::io::{self, BufWriter, Read, Write};
use std::process::ExitCode;

const NAME: &str = "shard-lockls";

const HELP: &str = r#"shard-lockls: list the resolved packages in a package-lock.json or pnpm-lock.yaml.

usage:  shard-lockls [-s] [<file> [<name>...]]

input:  a lockfile, from the file or else stdin ("-" is stdin too). The format is worked
        out from the content: npm lockfileVersion 2 and 3, pnpm 6.x and 9.x.
output: JSON Lines, one {"name","version","install_script"} per name and version, in
        lockfile order. install_script is null when the lockfile doesn't record it
        (pnpm 9.x). The project, its workspaces and local links aren't listed.
        No match prints nothing and exits 0.

args:   <name>         only packages with one of these exact names. "*" stands for any
                       text, "/" included. Quote it: '@babel/*'
flags:  -s, --scripts  only packages with an install script. An error on pnpm 9.x.

exit:   0 ok, 1 bad input (stderr has a JSON error), 2 bad usage.

example:
  shard-lockls package-lock.json ms
  {"name":"ms","version":"2.1.2","install_script":false}
  {"name":"ms","version":"2.1.3","install_script":false}
"#;

/// What went wrong with the input.
struct Problem {
    kind: &'static str,
    message: String,
    line: Option<usize>,
}

impl Problem {
    fn new(kind: &'static str, message: impl Into<String>, line: Option<usize>) -> Self {
        Problem {
            kind,
            message: message.into(),
            line,
        }
    }
}

struct Package {
    name: String,
    version: Option<String>,
    /// `None` when the lockfile doesn't record it.
    script: Option<bool>,
}

/// Every package once per name and version, in the order they first turned up.
#[derive(Default)]
struct Packages {
    list: Vec<Package>,
    seen: HashMap<(String, Option<String>), usize>,
}

impl Packages {
    fn add(&mut self, package: Package) {
        let key = (package.name.clone(), package.version.clone());
        match self.seen.get(&key) {
            // `true` beats `false` beats not knowing.
            Some(&at) => self.list[at].script = self.list[at].script.max(package.script),
            None => {
                self.seen.insert(key, self.list.len());
                self.list.push(package);
            }
        }
    }
}

fn main() -> ExitCode {
    let mut scripts = false;
    let mut file: Option<String> = None;
    let mut names: Vec<String> = Vec::new();

    for arg in std::env::args_os().skip(1) {
        let arg = match arg.into_string() {
            Ok(arg) => arg,
            Err(arg) => {
                let message = format!("argument isn't valid Unicode: {}", arg.to_string_lossy());
                return fail(2, "usage", &message, None);
            }
        };
        match arg.as_str() {
            "-h" | "--help" => {
                let _ = io::stdout().write_all(HELP.as_bytes());
                return ExitCode::SUCCESS;
            }
            "-s" | "--scripts" => scripts = true,
            "" => return fail(2, "usage", "an argument is empty", None),
            s if s.starts_with('-') && s != "-" => {
                return fail(2, "usage", &format!("unknown flag {arg}"), None)
            }
            _ if file.is_none() => file = Some(arg),
            _ => names.push(arg),
        }
    }

    let packages = match read(file.as_deref()).and_then(|text| parse(&text, scripts)) {
        Ok(packages) => packages,
        Err(p) => return fail(1, p.kind, &p.message, p.line),
    };

    let mut out = BufWriter::new(io::stdout().lock());
    for package in &packages.list {
        let named = names.is_empty() || names.iter().any(|n| matches(n, &package.name));
        if named && (!scripts || package.script == Some(true)) {
            if let Err(e) = write_package(&mut out, package) {
                return write_failed(e);
            }
        }
    }
    match out.flush() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => write_failed(e),
    }
}

fn read(file: Option<&str>) -> Result<String, Problem> {
    let bytes = match file {
        None | Some("-") => {
            let mut bytes = Vec::new();
            io::stdin()
                .lock()
                .read_to_end(&mut bytes)
                .map_err(|e| Problem::new("read", e.to_string(), None))?;
            bytes
        }
        Some(path) => {
            let failed = |e: io::Error| {
                let why = match e.kind() {
                    io::ErrorKind::NotFound => {
                        "no such file (the first argument is the lockfile, use - for stdin)".into()
                    }
                    _ => e.to_string(),
                };
                Problem::new("read_file", format!("{path}: {why}"), None)
            };
            // Opening a folder fails differently on each system, so look first.
            if std::fs::metadata(path).map_err(failed)?.is_dir() {
                let message = format!("{path}: is a folder");
                return Err(Problem::new("read_file", message, None));
            }
            std::fs::read(path).map_err(failed)?
        }
    };
    String::from_utf8(bytes).map_err(|e| {
        let good = &e.as_bytes()[..e.utf8_error().valid_up_to()];
        let line = good.iter().filter(|&&b| b == b'\n').count() + 1;
        Problem::new("read", "input isn't valid UTF-8", Some(line))
    })
}

fn parse(text: &str, scripts: bool) -> Result<Packages, Problem> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.trim_start().starts_with('{') {
        parse_npm(text)
    } else {
        parse_pnpm(text, scripts)
    }
}

fn unsupported_format() -> Problem {
    Problem::new(
        "unsupported_format",
        "not a package-lock.json or pnpm-lock.yaml: no lockfileVersion in it",
        None,
    )
}

fn parse_npm(text: &str) -> Result<Packages, Problem> {
    let lock: Value = serde_json::from_str(text)
        .map_err(|e| Problem::new("invalid_json", e.to_string(), Some(e.line())))?;
    match &lock["lockfileVersion"] {
        Value::Null => return Err(unsupported_format()),
        v if matches!(v.as_u64(), Some(2 | 3)) => {}
        v => {
            let message = format!("package-lock version {v} isn't supported, only 2 and 3");
            return Err(Problem::new("unsupported_version", message, None));
        }
    }
    let Some(entries) = lock["packages"].as_object() else {
        let message = "no \"packages\" object in it";
        return Err(Problem::new("invalid_lockfile", message, None));
    };

    let mut packages = Packages::default();
    for (path, entry) in entries {
        // Anything outside node_modules is the project, a workspace or a local folder.
        let Some((_, folder)) = path.rsplit_once("node_modules/") else {
            continue;
        };
        if entry["link"] == true {
            continue;
        }
        packages.add(Package {
            // The folder is the alias, `name` is only there when it's different.
            name: entry["name"].as_str().unwrap_or(folder).to_string(),
            version: entry["version"].as_str().map(str::to_string),
            script: Some(entry["hasInstallScript"] == true),
        });
    }
    Ok(packages)
}

/// Which way a pnpm lockfile writes its keys.
#[derive(Clone, Copy, PartialEq)]
enum Pnpm {
    V6,
    V9,
}

/// One entry under `packages:` while its lines go by.
struct Entry {
    key: String,
    name: Option<String>,
    version: Option<String>,
    build: bool,
}

/// Reads the few lines it needs from the fixed layout pnpm writes: sections at the margin, one key
/// per package two spaces in, its fields four spaces in.
fn parse_pnpm(text: &str, scripts: bool) -> Result<Packages, Problem> {
    let mut packages = Packages::default();
    let mut any_version = false;
    let mut version: Option<Pnpm> = None;
    let mut in_packages = false;
    let mut entry: Option<Entry> = None;

    for (index, line) in text.lines().enumerate() {
        let body = line.trim_start_matches(' ');
        if body.trim().is_empty() || body.starts_with('#') {
            continue;
        }
        let indent = line.len() - body.len();
        let body = body.trim_end();
        let bad = |why: &str| {
            if any_version {
                Problem::new("invalid_lockfile", why, Some(index + 1))
            } else {
                unsupported_format()
            }
        };

        if indent == 0 {
            finish(&mut packages, entry.take(), version);
            in_packages = false;
            if body == "---" {
                version = None;
                continue;
            }
            let (key, value) = split_key(body).ok_or_else(|| bad("expected a key"))?;
            if key == "lockfileVersion" {
                version = Some(pnpm_version(&scalar(value), scripts, index + 1)?);
                any_version = true;
            } else if key == "packages" {
                if version.is_none() {
                    return Err(bad("packages comes before lockfileVersion"));
                }
                if !matches!(value, "" | "{}") {
                    return Err(bad("packages isn't laid out the way pnpm writes it"));
                }
                in_packages = true;
            }
        } else if !in_packages {
            continue;
        } else if indent == 2 {
            // Very long keys are written as "? key", with the first field after ": " on the next line.
            if let Some(field) = body.strip_prefix(": ") {
                let entry = entry
                    .as_mut()
                    .ok_or_else(|| bad("expected a package key"))?;
                read_field(entry, field);
                continue;
            }
            let key = match body.strip_prefix("? ") {
                Some(key) => scalar(key),
                None => match split_key(body) {
                    Some((key, "" | "{}")) => key,
                    _ => return Err(bad("expected a package key")),
                },
            };
            finish(&mut packages, entry.take(), version);
            entry = Some(Entry {
                key,
                name: None,
                version: None,
                build: false,
            });
        } else if indent < 4 || entry.is_none() {
            return Err(bad("unexpected indent"));
        } else if let (4, Some(entry)) = (indent, entry.as_mut()) {
            read_field(entry, body);
        }
    }
    finish(&mut packages, entry, version);
    if any_version {
        Ok(packages)
    } else {
        Err(unsupported_format())
    }
}

fn pnpm_version(text: &str, scripts: bool, line: usize) -> Result<Pnpm, Problem> {
    match text.split('.').next() {
        Some("6") => Ok(Pnpm::V6),
        Some("9") if scripts => {
            let message = format!("pnpm-lock version {text} doesn't record install scripts");
            Err(Problem::new("not_recorded", message, None))
        }
        Some("9") => Ok(Pnpm::V9),
        _ => {
            let message = format!("pnpm-lock version {text} isn't supported, only 6.x and 9.x");
            Err(Problem::new("unsupported_version", message, Some(line)))
        }
    }
}

fn read_field(entry: &mut Entry, field: &str) {
    match split_key(field) {
        Some((key, value)) if key == "name" => entry.name = Some(scalar(value)),
        Some((key, value)) if key == "version" => entry.version = Some(scalar(value)),
        Some((key, value)) if key == "requiresBuild" => entry.build = value == "true",
        _ => {}
    }
}

fn finish(packages: &mut Packages, entry: Option<Entry>, version: Option<Pnpm>) {
    let Some(entry) = entry else { return };
    let mut key = entry.key.as_str();
    if version == Some(Pnpm::V6) {
        // Registry packages are "/name@1.0.0(peer@2.0.0)". Others keep their name in a field.
        if let Some(rest) = key.strip_prefix('/') {
            key = rest.split_once('(').map_or(rest, |(id, _)| id);
        }
    }
    // The first @ is part of a scoped name, so look after it.
    let at = key.char_indices().skip(1).find(|(_, c)| *c == '@');
    let (name, id) = match at {
        Some((at, _)) => (&key[..at], Some(&key[at + 1..])),
        None => (key, None),
    };
    packages.add(Package {
        name: entry.name.unwrap_or_else(|| name.to_string()),
        version: entry.version.or_else(|| id.map(str::to_string)),
        script: (version == Some(Pnpm::V6)).then_some(entry.build),
    });
}

/// Splits `key: value`, where the key may be quoted and the value may be empty.
fn split_key(text: &str) -> Option<(String, &str)> {
    let (key, rest) = match text.chars().next()? {
        quote @ ('\'' | '"') => {
            let end = closing_quote(text, quote)?;
            (scalar(&text[..=end]), text[end + 1..].strip_prefix(':')?)
        }
        _ => match text.split_once(": ") {
            Some((key, rest)) => (key.to_string(), rest),
            None => (text.strip_suffix(':')?.to_string(), ""),
        },
    };
    Some((key, rest.trim()))
}

/// Where the quote that opens `text` closes.
fn closing_quote(text: &str, quote: char) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quote == '"' => i += 1,
            b'\'' if quote == '\'' && bytes.get(i + 1) == Some(&b'\'') => i += 1,
            b if b == quote as u8 => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// A plain or quoted YAML value as text.
fn scalar(text: &str) -> String {
    let single = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\''));
    if let Some(inner) = single {
        return inner.replace("''", "'");
    }
    if text.starts_with('"') {
        // YAML's double quotes are close enough to JSON's for anything in a package's name.
        if let Ok(inner) = serde_json::from_str(text) {
            return inner;
        }
    }
    text.to_string()
}

/// Whether the whole name fits the pattern, where `*` stands for any text.
fn matches(pattern: &str, name: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(mut name) = name.strip_prefix(start) else {
        return false;
    };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let end = parts.pop().unwrap_or_default();
    for part in parts {
        match name.find(part) {
            Some(at) => name = &name[at + part.len()..],
            None => return false,
        }
    }
    name.ends_with(end)
}

fn write_package(out: &mut impl Write, package: &Package) -> io::Result<()> {
    let mut record = Map::new();
    record.insert("name".into(), package.name.as_str().into());
    record.insert("version".into(), package.version.as_deref().into());
    record.insert("install_script".into(), package.script.into());
    serde_json::to_writer(&mut *out, &record)?;
    out.write_all(b"\n")
}

/// The reader on the other end of the pipe went away (`shard-lockls | head -1`). That's fine.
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
