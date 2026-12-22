//! Just enough of the Chrome DevTools Protocol: one HTTP request to list the pages, then JSON
//! messages over a WebSocket. Only ever connects to this computer.

use crate::Failure;
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

/// How long to try each loopback address. A port that's open answers straight away.
const CONNECT_LIMIT: Duration = Duration::from_secs(1);
/// Longest HTTP header line, and most of them.
const MAX_HEADER: u64 = 16 * 1024;
const MAX_HEADERS: usize = 100;
/// Longest page list or message taken, in bytes.
const MAX_MESSAGE: u64 = 512 * 1024 * 1024;

/// The key is there to catch servers and caches that don't speak WebSocket, not for secrecy, so
/// the sample pair from RFC 6455 does the job without random numbers or SHA-1.
const SOCKET_KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
const SOCKET_ACCEPT: &str = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=";
/// Clients have to mask what they send. It protects proxies, and there are none on loopback.
const MASK: [u8; 4] = [0x5a, 0xa5, 0x3c, 0xc3];

const CONTINUATION: u8 = 0;
const TEXT: u8 = 1;
const BINARY: u8 = 2;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;

/// A connection where every read and write gives up at the deadline.
struct Timed {
    stream: TcpStream,
    deadline: Instant,
}

impl Timed {
    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(Some(left.max(Duration::from_millis(1))))
    }
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(self.left()?)?;
        self.stream.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(self.left()?)?;
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

type Connection = BufReader<Timed>;

fn lost(e: io::Error) -> Failure {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
            Failure::new("timeout", "the browser didn't answer in time")
        }
        io::ErrorKind::UnexpectedEof
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe => closed(),
        _ => Failure::new("browser", e.to_string()),
    }
}

fn closed() -> Failure {
    let message = "the connection closed, so the page or the browser may have been closed";
    Failure::new("browser", message)
}

/// A debugging port that's open on this computer.
pub struct Endpoint {
    address: SocketAddr,
    deadline: Instant,
}

impl Endpoint {
    pub fn find(port: u16, deadline: Instant) -> Result<Endpoint, Failure> {
        // Both at once, because Windows takes a while to say that a port is closed.
        let tries = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()].map(|ip| {
            let address = SocketAddr::new(ip, port);
            let found =
                thread::spawn(move || TcpStream::connect_timeout(&address, CONNECT_LIMIT).is_ok());
            (address, found)
        });
        for (address, found) in tries {
            if found.join().unwrap_or(false) {
                return Ok(Endpoint { address, deadline });
            }
        }
        let message = format!(
            "nothing is listening on port {port} of this computer. Start the browser with --remote-debugging-port={port}"
        );
        Err(Failure::new("no_browser", message))
    }

    fn connect(&self) -> Result<Connection, Failure> {
        let stream = TcpStream::connect_timeout(&self.address, CONNECT_LIMIT).map_err(lost)?;
        stream.set_nodelay(true).map_err(lost)?;
        Ok(BufReader::new(Timed {
            stream,
            deadline: self.deadline,
        }))
    }

    /// Sends a GET and reads the status and headers of the answer.
    fn get(&self, path: &str, headers: &str) -> Result<(Connection, u16, Headers), Failure> {
        let mut connection = self.connect()?;
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {}\r\n{headers}\r\n",
            self.address
        );
        let stream = connection.get_mut();
        stream.write_all(request.as_bytes()).map_err(lost)?;
        let (status, headers) = read_head(&mut connection)?;
        Ok((connection, status, headers))
    }

    pub fn list(&self) -> Result<Vec<Value>, Failure> {
        let (connection, status, headers) = self.get("/json/list", "Connection: close\r\n")?;
        let not_browser = || {
            let port = self.address.port();
            let message = format!("port {port} is open, but it isn't a browser's debugging port");
            Failure::new("no_browser", message)
        };
        if status != 200 {
            return Err(not_browser());
        }
        // The browser may keep the connection open, so the length matters.
        let length = headers.get("content-length").and_then(|v| v.parse().ok());
        let mut body = Vec::new();
        connection
            .take(length.unwrap_or(MAX_MESSAGE).min(MAX_MESSAGE))
            .read_to_end(&mut body)
            .map_err(lost)?;
        match parse_message(&body) {
            Some(Value::Array(targets)) => Ok(targets),
            _ => Err(not_browser()),
        }
    }

    pub fn attach(&self, path: &str) -> Result<Client, Failure> {
        let headers = format!(
            "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {SOCKET_KEY}\r\n"
        );
        let (connection, status, headers) = self.get(path, &headers)?;
        if status != 101 || headers.get("sec-websocket-accept") != Some(SOCKET_ACCEPT) {
            let message = format!("the browser refused to connect to the page (status {status})");
            return Err(Failure::new("browser", message));
        }
        Ok(Client {
            connection,
            last_id: 0,
        })
    }
}

struct Headers(Vec<(String, String)>);

impl Headers {
    fn get(&self, name: &str) -> Option<&str> {
        let found = self.0.iter().find(|(key, _)| key == name);
        found.map(|(_, value)| value.as_str())
    }
}

fn read_head(connection: &mut impl BufRead) -> Result<(u16, Headers), Failure> {
    let not_http = || Failure::new("no_browser", "the port is open, but it doesn't speak HTTP");
    let mut next = || {
        let mut line = Vec::new();
        let mut limited = connection.by_ref().take(MAX_HEADER);
        limited.read_until(b'\n', &mut line).map_err(lost)?;
        if line.pop() != Some(b'\n') {
            return Err(not_http());
        }
        Ok(String::from_utf8_lossy(&line).trim_end().to_string())
    };
    let status = next()?;
    let status = status
        .strip_prefix("HTTP/")
        .and_then(|rest| rest.split_whitespace().nth(1)?.parse().ok())
        .ok_or_else(not_http)?;
    let mut headers = Vec::new();
    for _ in 0..MAX_HEADERS {
        let line = next()?;
        if line.is_empty() {
            return Ok((status, Headers(headers)));
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    Err(not_http())
}

/// A connection to one page.
pub struct Client {
    connection: Connection,
    last_id: u64,
}

impl Client {
    pub fn set_deadline(&mut self, deadline: Instant) {
        self.connection.get_mut().deadline = deadline;
    }

    /// Sends one command and waits for its answer, skipping any events in between.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, Failure> {
        self.last_id += 1;
        let id = self.last_id;
        let request = json!({"id": id, "method": method, "params": params}).to_string();
        self.send(TEXT, request.as_bytes())?;
        loop {
            let message = self.receive()?;
            let mut message = parse_message(&message)
                .ok_or_else(|| Failure::new("browser", "the browser sent something unreadable"))?;
            if message["id"] != id {
                continue;
            }
            if let Some(error) = message.get("error") {
                let text = error["message"].as_str().unwrap_or("unknown error");
                return Err(Failure::new("browser", format!("{method} failed: {text}")));
            }
            return Ok(message["result"].take());
        }
    }

    fn send(&mut self, kind: u8, payload: &[u8]) -> Result<(), Failure> {
        let frame = frame(kind, payload);
        let stream = self.connection.get_mut();
        stream.write_all(&frame).map_err(lost)
    }

    /// The next whole message, answering pings on the way.
    fn receive(&mut self) -> Result<Vec<u8>, Failure> {
        let mut message = Vec::new();
        loop {
            let (last, kind, mut payload) = read_frame(&mut self.connection)?;
            match kind {
                CONTINUATION | TEXT | BINARY => {
                    if message.is_empty() {
                        message = payload;
                    } else {
                        message.append(&mut payload);
                    }
                    if message.len() as u64 > MAX_MESSAGE {
                        return Err(too_big());
                    }
                    if last {
                        return Ok(message);
                    }
                }
                PING => self.send(PONG, &payload)?,
                CLOSE => return Err(closed()),
                _ => {}
            }
        }
    }
}

fn too_big() -> Failure {
    Failure::new("browser", "the browser's answer is too big")
}

/// A whole masked message in one frame.
fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x80 | kind];
    match payload.len() {
        length @ 0..=125 => frame.push(0x80 | length as u8),
        length @ 126..=0xffff => {
            frame.push(0x80 | 126);
            frame.extend((length as u16).to_be_bytes());
        }
        length => {
            frame.push(0x80 | 127);
            frame.extend((length as u64).to_be_bytes());
        }
    }
    frame.extend(MASK);
    frame.extend(payload.iter().zip(MASK.iter().cycle()).map(|(b, m)| b ^ m));
    frame
}

/// Whether it's the last piece of its message, its kind and its payload.
fn read_frame(from: &mut impl Read) -> Result<(bool, u8, Vec<u8>), Failure> {
    let mut head = [0; 2];
    from.read_exact(&mut head).map_err(lost)?;
    let length = match head[1] & 0x7f {
        126 => {
            let mut bytes = [0; 2];
            from.read_exact(&mut bytes).map_err(lost)?;
            u16::from_be_bytes(bytes).into()
        }
        127 => {
            let mut bytes = [0; 8];
            from.read_exact(&mut bytes).map_err(lost)?;
            u64::from_be_bytes(bytes)
        }
        length => length.into(),
    };
    if length > MAX_MESSAGE {
        return Err(too_big());
    }
    // Servers never mask what they send.
    if head[1] & 0x80 != 0 {
        let message = "the browser sent a broken WebSocket message";
        return Err(Failure::new("browser", message));
    }
    let mut payload = Vec::new();
    let read = from.take(length).read_to_end(&mut payload).map_err(lost)?;
    if (read as u64) < length {
        return Err(closed());
    }
    Ok((head[0] & 0x80 != 0, head[0] & 0x0f, payload))
}

fn parse_message(bytes: &[u8]) -> Option<Value> {
    serde_json::from_str(&mend(&String::from_utf8_lossy(bytes))).ok()
}

/// Replaces half characters in JSON text with U+FFFD. Cutting a JavaScript string through the
/// middle of an emoji leaves one behind, and strict JSON parsers refuse the whole text over it.
pub fn mend(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    let mut rest = json;
    while let Some(start) = rest.find('\\') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let length = match (unit(rest), rest.get(6..).and_then(unit)) {
            (Some(0xd800..=0xdbff), Some(0xdc00..=0xdfff)) => 12,
            (Some(0xd800..=0xdfff), _) => {
                out.push_str("\\ufffd");
                rest = &rest[6..];
                continue;
            }
            (Some(_), _) => 6,
            // Two at least, so the second half of \\ isn't taken for the start of an escape.
            (None, _) => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
        };
        out.push_str(&rest[..length]);
        rest = &rest[length..];
    }
    out.push_str(rest);
    out
}

/// The number in a \u escape at the start of the text.
fn unit(text: &str) -> Option<u16> {
    let digits = text.strip_prefix("\\u")?.get(..4)?;
    u16::from_str_radix(digits, 16).ok()
}

pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut bits = 0u32;
    let mut held = 0;
    for byte in text.trim_end_matches('=').bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_of_every_size() {
        for (length, head) in [(0, 6), (125, 6), (126, 8), (65535, 8), (65536, 14)] {
            let payload: Vec<u8> = (0..length).map(|i| i as u8).collect();
            let mut sent = frame(TEXT, &payload);
            assert_eq!(sent.len(), head + length);
            assert_eq!(sent[head - 4..head], MASK);
            // Take the mask off, and it's what a server would send.
            for (i, byte) in sent[head..].iter_mut().enumerate() {
                *byte ^= MASK[i % 4];
            }
            sent.drain(head - 4..head);
            sent[1] &= 0x7f;
            let read = read_frame(&mut sent.as_slice()).expect("frame");
            assert_eq!(read, (true, TEXT, payload));
        }
    }

    #[test]
    fn broken_frames() {
        assert!(read_frame(&mut [0x81, 5, b'a'].as_slice()).is_err());
        assert!(read_frame(&mut [0x81].as_slice()).is_err());
        let huge = [0x81, 127, 255, 255, 255, 255, 255, 255, 255, 255];
        assert!(read_frame(&mut huge.as_slice()).is_err());
    }

    #[test]
    fn half_characters() {
        for (text, mended) in [
            (r#""plain é""#, r#""plain é""#),
            (r#""\ud83d\ude00""#, r#""\ud83d\ude00""#),
            (r#""a\ud83d""#, r#""a\ufffd""#),
            (r#""\ude00\ud83dx""#, r#""\ufffd\ufffdx""#),
            (r#""\ud83d\ud83d\ude00""#, r#""\ufffd\ud83d\ude00""#),
            (r#""\\ud83d\n\"""#, r#""\\ud83d\n\"""#),
            ("\\", "\\"),
            ("\\é\\u12", "\\é\\u12"),
        ] {
            assert_eq!(mend(text), mended);
        }
    }

    #[test]
    fn base64() {
        for (text, bytes) in [
            ("", &b""[..]),
            ("Zg==", b"f"),
            ("Zm8=", b"fo"),
            ("Zm9v", b"foo"),
        ] {
            assert_eq!(decode_base64(text).as_deref(), Some(bytes));
        }
        assert_eq!(decode_base64("+/+/"), Some(vec![0xfb, 0xff, 0xbf]));
        assert_eq!(decode_base64("a b"), None);
    }
}
