//! shard-holdfor: wait until a URL, a port or a line in a file is ready.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use regex_lite::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

const NAME: &str = "shard-holdfor";

const HELP: &str = r#"shard-holdfor: wait until a URL, a port or a line in a file is ready.

usage:  shard-holdfor url <url> [--status <code>] [options]
        shard-holdfor port <[host:]port> [options]
        shard-holdfor line <file> <pattern> [options]

url:    met when the http:// URL gives any HTTP answer, or the --status one.
        No https, use port for that. Redirects aren't followed.
port:   met when a TCP connection is accepted. Host defaults to localhost.
line:   met when a line matches the regular expression. The file can turn up
        later. Lines already there count, so delete old logs first.
output: one JSON record: met and ms, then status (url) or line and text (line).
        If time ran out, last says what it saw last.

--status <code>       wait for this HTTP status. Default is any answer.
--timeout <seconds>   give up after this long. Default 60.
--interval <seconds>  time between checks. Default 0.5.
--                    no more options, for a pattern that starts with -.

exit:   0 met, 1 time ran out ("met":false on stdout) or not a file
        (JSON error on stderr), 2 bad usage

example:
  shard-holdfor url http://localhost:3000/health --status 200
  {"met":true,"ms":2140,"status":200}
"#;

/// How long one connection attempt gets before it's tried again.
const CONNECT_LIMIT: Duration = Duration::from_secs(5);
/// Longest matching line shown, in characters.
const MAX_SHOWN: usize = 1000;
/// Longest line kept in memory, in bytes. Anything longer is matched in pieces.
const MAX_LINE: usize = 1024 * 1024;
/// Most of an HTTP answer read while looking for the status.
const MAX_HEAD: u64 = 64 * 1024;
/// How much of a file is always read in one look, even when time is up.
const MIN_LOOK: usize = 16 * 1024 * 1024;

struct Options {
    condition: Condition,
    timeout: Duration,
    interval: Duration,
}

enum Condition {
    Net(Target),
    Line { file: PathBuf, pattern: Regex },
}

#[derive(Clone)]
struct Target {
    host: String,
    port: u16,
    /// `None` when an open port is enough.
    http: Option<Http>,
}

#[derive(Clone)]
struct Http {
    request: String,
    status: Option<u16>,
}

/// The extra fields for the record, or what was seen last.
type Outcome = Result<Map<String, Value>, String>;

fn main() {
    let start = Instant::now();
    let options = match parse(std::env::args_os().skip(1)) {
        Ok(Some(options)) => options,
        Ok(None) => {
            let _ = io::stdout().write_all(HELP.as_bytes());
            return;
        }
        Err(message) => fail(2, "usage", &message),
    };
    let deadline = start + options.timeout;
    let outcome = match options.condition {
        Condition::Net(target) => wait_for_net(&target, deadline, options.interval),
        Condition::Line { file, pattern } => {
            wait_for_line(&file, &pattern, deadline, options.interval)
        }
    };

    let mut record = Map::new();
    record.insert("met".into(), outcome.is_ok().into());
    record.insert("ms".into(), (start.elapsed().as_millis() as u64).into());
    let code = match outcome {
        Ok(fields) => {
            record.extend(fields);
            0
        }
        Err(last) => {
            record.insert("last".into(), last.into());
            1
        }
    };
    match io::stdout().write_all(format!("{}\n", Value::Object(record)).as_bytes()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => fail(1, "write", &e.to_string()),
        // Leaves any connection still being tried behind.
        _ => std::process::exit(code),
    }
}

/// `None` means help was asked for.
fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut words: Vec<OsString> = Vec::new();
    let mut status = None;
    let mut timeout = Duration::from_secs(60);
    let mut interval = Duration::from_millis(500);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("--") => {
                words.extend(args);
                break;
            }
            Some("--timeout") => timeout = seconds("--timeout", args.next())?,
            Some("--interval") => interval = seconds("--interval", args.next())?,
            Some("--status") => {
                let code = args.next().and_then(|v| v.to_str()?.parse().ok());
                let code = code.filter(|c| (200..=599).contains(c));
                status = Some(code.ok_or("--status needs one HTTP status, 200 to 599")?);
            }
            Some(flag) if flag.starts_with('-') => return Err(format!("unknown flag {flag}")),
            _ => words.push(arg),
        }
    }

    let mut words = words.into_iter();
    let kind = words.next().ok_or("missing condition: url, port or line")?;
    let kind = kind.to_string_lossy();
    let mut next = |what: &str| {
        let word = words.next().filter(|w| !w.is_empty());
        word.ok_or_else(|| format!("{kind} needs {what}"))
    };
    let text = |word: OsString| {
        word.into_string()
            .map_err(|w| format!("{} isn't valid text", w.to_string_lossy()))
    };
    if status.is_some() && kind != "url" {
        return Err("--status only works with url".into());
    }
    let condition = match &*kind {
        "url" => Condition::Net(parse_url(&text(next("a URL")?)?, status)?),
        "port" => {
            let word = text(next("a port, like 3000 or db.local:5432")?)?;
            let bare = word.bytes().all(|b| b.is_ascii_digit());
            let place = if bare {
                format!("localhost:{word}")
            } else {
                word
            };
            let (host, port) = parse_host(&place)?;
            let port = port.ok_or_else(|| format!("{place} has no port"))?;
            Condition::Net(Target {
                host,
                port,
                http: None,
            })
        }
        "line" => {
            let file = next("a file and a pattern")?.into();
            let pattern = text(next("a pattern after the file")?)?;
            let pattern = Regex::new(&pattern).map_err(|e| format!("bad pattern: {e}"))?;
            Condition::Line { file, pattern }
        }
        _ => {
            return Err(format!(
                "unknown condition {kind}, use url, port or line. See {NAME} --help"
            ))
        }
    };
    if let Some(extra) = words.next() {
        let extra = extra.to_string_lossy();
        return Err(format!("unexpected argument {extra}, one condition only"));
    }
    Ok(Some(Options {
        condition,
        timeout,
        interval,
    }))
}

fn seconds(flag: &str, value: Option<OsString>) -> Result<Duration, String> {
    value
        .and_then(|v| v.to_str()?.parse().ok())
        .filter(|s| (0.01..=86400.0).contains(s))
        .map(Duration::from_secs_f64)
        .ok_or_else(|| format!("{flag} needs a number of seconds, 0.01 to 86400"))
}

fn parse_url(url: &str, status: Option<u16>) -> Result<Target, String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("{url} isn't a full URL, start it with http://"))?;
    let rest = rest.split('#').next().unwrap_or_default();
    let (place, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
    if place.contains('@') {
        return Err("a user name or password in the URL isn't supported".into());
    }
    let (host, port) = parse_host(place)?;
    if scheme.eq_ignore_ascii_case("https") {
        let port = port.unwrap_or(443);
        return Err(format!(
            "https isn't supported, only http://. To check the port is open: {NAME} port {}:{port}",
            bracketed(&host)
        ));
    }
    if !scheme.eq_ignore_ascii_case("http") {
        return Err(format!("{scheme}:// isn't supported, only http://"));
    }

    let mut target = String::new();
    if !path.starts_with('/') {
        target.push('/');
    }
    // Spaces, control characters and anything that isn't ASCII can't go in a request as they are.
    for byte in path.bytes() {
        if byte.is_ascii_graphic() {
            target.push(byte.into());
        } else {
            target.push_str(&format!("%{byte:02X}"));
        }
    }
    let port = port.unwrap_or(80);
    let shown_port = if port == 80 {
        String::new()
    } else {
        format!(":{port}")
    };
    let request = format!(
        "GET {target} HTTP/1.1\r\nHost: {}{shown_port}\r\nUser-Agent: {NAME}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        bracketed(&host)
    );
    Ok(Target {
        host,
        port,
        http: Some(Http { request, status }),
    })
}

/// Splits `host`, `host:port` or `[ipv6]:port`.
fn parse_host(place: &str) -> Result<(String, Option<u16>), String> {
    let bad = || format!("{place} isn't a valid host and port");
    let (host, port) = match place.strip_prefix('[') {
        Some(rest) => {
            let (host, after) = rest.split_once(']').ok_or_else(bad)?;
            host.parse::<std::net::Ipv6Addr>().map_err(|_| bad())?;
            let port = after.strip_prefix(':');
            if port.is_none() && !after.is_empty() {
                return Err(bad());
            }
            (host, port)
        }
        None => {
            let (host, port) = match place.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (place, None),
            };
            let valid = |b: u8| b.is_ascii_alphanumeric() || b"-._".contains(&b);
            if host.is_empty() || !host.bytes().all(valid) {
                return Err(bad());
            }
            (host, port)
        }
    };
    let port = match port {
        Some(port) => {
            let port = port.parse::<u16>().ok().filter(|&p| p != 0);
            Some(port.ok_or_else(|| format!("{place} needs a port from 1 to 65535"))?)
        }
        None => None,
    };
    Ok((host.to_string(), port))
}

fn bracketed(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

/// Why an address isn't ready. Later ones say more, so they win when addresses differ.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Miss {
    NoAnswer,
    Refused,
    Other(String),
    Status(u16),
}

impl Miss {
    fn from_io(e: &io::Error) -> Miss {
        match e.kind() {
            io::ErrorKind::ConnectionRefused => Miss::Refused,
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Miss::NoAnswer,
            io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe => closed(),
            _ => Miss::Other(e.to_string()),
        }
    }

    fn describe(&self) -> String {
        match self {
            Miss::NoAnswer => "no answer".into(),
            Miss::Refused => "connection refused".into(),
            Miss::Other(text) => text.clone(),
            Miss::Status(status) => format!("status {status}"),
        }
    }
}

fn closed() -> Miss {
    Miss::Other("connection closed without an answer".into())
}

enum Event {
    Found(Option<Vec<SocketAddr>>),
    Tried(SocketAddr, Result<Map<String, Value>, Miss>),
}

/// Looks up the host and tries its addresses at every interval. Each lookup and try has its own
/// thread, so nothing that hangs can hold up the other addresses or the deadline.
fn wait_for_net(target: &Target, deadline: Instant, interval: Duration) -> Outcome {
    let (events, inbox) = mpsc::channel();
    let mut looking_up = false;
    let mut found = true;
    let mut busy: HashSet<SocketAddr> = HashSet::new();
    let mut misses: HashMap<SocketAddr, Miss> = HashMap::new();
    let mut next_check = Instant::now();
    loop {
        let now = Instant::now();
        if now >= deadline {
            let last = misses.values().max().unwrap_or(&Miss::NoAnswer);
            return Err(if found {
                last.describe()
            } else {
                format!("can't find host {}", target.host)
            });
        }
        if now >= next_check {
            next_check = now + interval;
            if !looking_up {
                looking_up = true;
                look_up(target.clone(), events.clone());
            }
        }
        let wait = next_check.min(deadline).saturating_duration_since(now);
        match inbox.recv_timeout(wait) {
            Ok(Event::Found(addresses)) => {
                looking_up = false;
                found = addresses.is_some();
                let addresses = addresses.unwrap_or_default();
                misses.retain(|address, _| addresses.contains(address));
                for address in addresses {
                    if busy.insert(address) {
                        try_address(address, target.clone(), events.clone());
                    }
                }
            }
            Ok(Event::Tried(_, Ok(fields))) => return Ok(fields),
            Ok(Event::Tried(address, Err(miss))) => {
                busy.remove(&address);
                misses.insert(address, miss);
            }
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
    }
}

fn look_up(target: Target, events: Sender<Event>) {
    thread::spawn(move || {
        let addresses = (target.host.as_str(), target.port).to_socket_addrs();
        let addresses = addresses.ok().map(Iterator::collect::<Vec<_>>);
        let _ = events.send(Event::Found(addresses.filter(|a| !a.is_empty())));
    });
}

fn try_address(address: SocketAddr, target: Target, events: Sender<Event>) {
    thread::spawn(move || {
        let result = TcpStream::connect_timeout(&address, CONNECT_LIMIT)
            .map_err(|e| Miss::from_io(&e))
            .and_then(|stream| match &target.http {
                Some(http) => ask(stream, http),
                None => Ok(Map::new()),
            });
        let _ = events.send(Event::Tried(address, result));
    });
}

fn ask(mut stream: TcpStream, http: &Http) -> Result<Map<String, Value>, Miss> {
    stream
        .write_all(http.request.as_bytes())
        .map_err(|e| Miss::from_io(&e))?;
    let status = read_status(&mut BufReader::new(stream.take(MAX_HEAD)))?;
    if http.status.is_some_and(|wanted| wanted != status) {
        return Err(Miss::Status(status));
    }
    let mut fields = Map::new();
    fields.insert("status".into(), status.into());
    Ok(fields)
}

/// Reads up to the final status, past any 1xx ones sent first.
fn read_status(answer: &mut impl BufRead) -> Result<u16, Miss> {
    let mut line = Vec::new();
    let mut read = |line: &mut Vec<u8>| {
        line.clear();
        match answer.read_until(b'\n', line) {
            Ok(0) => Err(closed()),
            Ok(_) => Ok(()),
            Err(e) => Err(Miss::from_io(&e)),
        }
    };
    loop {
        read(&mut line)?;
        let text = String::from_utf8_lossy(&line);
        let status = text
            .strip_prefix("HTTP/")
            .and_then(|rest| rest.split_whitespace().nth(1)?.parse::<u16>().ok())
            .ok_or_else(|| Miss::Other("the answer isn't HTTP".into()))?;
        if status >= 200 {
            return Ok(status);
        }
        while !line.trim_ascii().is_empty() {
            read(&mut line)?;
        }
    }
}

fn wait_for_line(file: &Path, pattern: &Regex, deadline: Instant, interval: Duration) -> Outcome {
    let mut log = Log::default();
    loop {
        // Not opened first, because opening a named pipe can hang.
        if fs::metadata(file).is_ok_and(|m| !m.is_file()) {
            let file = file.to_string_lossy();
            fail(1, "not_a_file", &format!("{file} isn't a file"));
        }
        let last_look = Instant::now() >= deadline;
        let last = match log.look(file, pattern, deadline, last_look) {
            Ok(Some((line, text))) => {
                let mut fields = Map::new();
                fields.insert("line".into(), line.into());
                fields.insert("text".into(), clip(&text).into());
                return Ok(fields);
            }
            Ok(None) => "no matching line".into(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => "file not found".into(),
            Err(e) => e.to_string(),
        };
        if last_look {
            return Err(last);
        }
        thread::sleep(interval.min(deadline.saturating_duration_since(Instant::now())));
    }
}

/// A file being read as it grows.
#[derive(Default)]
struct Log {
    offset: u64,
    /// Complete lines so far.
    lines: usize,
    /// Read but not yet a complete line.
    pending: Vec<u8>,
    /// `None` until there's enough of the file to tell.
    utf16: Option<bool>,
}

type Match = Option<(usize, String)>;

impl Log {
    /// Checks everything added since the last look.
    fn look(
        &mut self,
        path: &Path,
        pattern: &Regex,
        deadline: Instant,
        last_look: bool,
    ) -> io::Result<Match> {
        // Opened each time, so a log that's deleted and made again is picked up.
        let mut file = File::open(path)?;
        if file.metadata()?.len() < self.offset {
            *self = Log::default();
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut chunk = vec![0; 64 * 1024];
        let mut total = 0;
        loop {
            let size = match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(size) => size,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            self.offset += size as u64;
            total += size;
            let found = self.add(&chunk[..size], pattern);
            if found.is_some() {
                return Ok(found);
            }
            if total >= MIN_LOOK && Instant::now() >= deadline {
                break;
            }
        }
        // A last line with no ending might be half written, unless it has stopped growing.
        if total == 0 || last_look {
            return Ok(self.check(&self.pending, pattern));
        }
        Ok(None)
    }

    fn add(&mut self, bytes: &[u8], pattern: &Regex) -> Match {
        self.pending.extend_from_slice(bytes);
        if self.utf16.is_none() && self.pending.len() >= 2 {
            self.utf16 = Some(self.pending.starts_with(&[0xff, 0xfe]));
        }
        let mut start = 0;
        while let Some(length) = self.line_length(&self.pending[start..]) {
            let found = self.check(&self.pending[start..start + length], pattern);
            if found.is_some() {
                return found;
            }
            self.lines += 1;
            start += length;
        }
        self.pending.drain(..start);
        if self.pending.len() > MAX_LINE {
            let found = self.check(&self.pending, pattern);
            // Keeps UTF-16 pairs lined up.
            let odd = self.pending.len() % 2;
            self.pending.drain(..self.pending.len() - odd);
            return found;
        }
        None
    }

    /// The length of the first line, with its ending.
    fn line_length(&self, bytes: &[u8]) -> Option<usize> {
        if self.utf16 == Some(true) {
            let end = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .position(|pair| pair == b"\n\0");
            return end.map(|i| (i + 1) * 2);
        }
        bytes.iter().position(|&b| b == b'\n').map(|i| i + 1)
    }

    fn check(&self, bytes: &[u8], pattern: &Regex) -> Match {
        if bytes.is_empty() {
            return None;
        }
        let line = if self.utf16 == Some(true) {
            let units = bytes.as_chunks::<2>().0.iter();
            let units: Vec<u16> = units.map(|&pair| u16::from_le_bytes(pair)).collect();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        };
        let line = line.trim_start_matches('\u{feff}');
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.trim_end_matches('\r');
        // A progress line redraws itself after each \r, so any of its states can match.
        line.split('\r')
            .map(clean)
            .find(|text| pattern.is_match(text))
            .map(|text| (self.lines + 1, text))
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

/// Every shard reports errors the same way: one JSON object on stderr.
fn fail(code: i32, kind: &str, message: &str) -> ! {
    let err = json!({"tool": NAME, "error": kind, "message": message});
    let _ = writeln!(io::stderr(), "{err}");
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regex(pattern: &str) -> Regex {
        Regex::new(pattern).expect("pattern")
    }

    fn found(line: usize, text: &str) -> Match {
        Some((line, text.to_string()))
    }

    #[test]
    fn lines_split_across_reads() {
        let mut log = Log::default();
        let ready = regex("ready on .*");
        assert_eq!(log.add(b"one\ntwo\nready on :30", &ready), None);
        assert_eq!(log.add(b"00\r\nmore", &ready), found(3, "ready on :3000"));
    }

    #[test]
    fn colours_and_redraws() {
        let line = b"10%\r\x1b[32mLocal:\x1b[0m http://localhost:\x1b[1m5173\x1b[22m/\r\n";
        let local = regex("^Local: http://localhost:5173/$");
        let text = "Local: http://localhost:5173/";
        assert_eq!(Log::default().add(line, &local), found(1, text));
    }

    #[test]
    fn utf16_in_odd_pieces() {
        let text = "\u{feff}starting\r\n\u{0a0a}\u{100}\r\nready ✓\r\n";
        let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut log = Log::default();
        let ready = regex("^ready");
        let mut result = None;
        for piece in bytes.chunks(3) {
            result = result.or(log.add(piece, &ready));
        }
        assert_eq!(result, found(3, "ready ✓"));
    }

    #[test]
    fn endless_line_stays_small() {
        let mut log = Log::default();
        let end = regex("end");
        for _ in 0..40 {
            assert_eq!(log.add(&[b'x'; 65536], &end), None);
            assert!(log.pending.len() <= MAX_LINE);
        }
        assert_eq!(log.add(b"\nend\n", &end), found(2, "end"));
    }

    #[test]
    fn statuses() {
        let read = |mut answer: &[u8]| read_status(&mut answer).map_err(|miss| miss.describe());
        assert_eq!(read(b"HTTP/1.1 204 No Content\r\n\r\n"), Ok(204));
        assert_eq!(read(b"HTTP/1.0 200\r\n"), Ok(200));
        let hints = b"HTTP/1.1 103 Early Hints\r\nLink: a\r\n\r\nHTTP/1.1 200 OK\r\n\r\n";
        assert_eq!(read(hints), Ok(200));
        assert_eq!(read(b"SSH-2.0-x\r\n"), Err("the answer isn't HTTP".into()));
        assert_eq!(read(b""), Err(closed().describe()));
    }

    #[test]
    fn requests() {
        for (url, host, port, line, header) in [
            ("http://a", "a", 80, "GET / ", "a"),
            ("HTTP://a:81?q=1#x", "a", 81, "GET /?q=1 ", "a:81"),
            (
                "http://[::1]:3000/a b",
                "::1",
                3000,
                "GET /a%20b ",
                "[::1]:3000",
            ),
        ] {
            let target = parse_url(url, None).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!((target.host.as_str(), target.port), (host, port));
            let request = target.http.expect("http").request;
            assert!(request.starts_with(line), "{request}");
            assert!(request.contains(&format!("\r\nHost: {header}\r\n")));
        }
    }
}
