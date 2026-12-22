//! shard-portwho: show which program is using a port.
//!
//! The contract lives in TOOL.md. Keep HELP below in step with it.

use serde_json::{Map, Value};
use std::io::{self, BufRead, BufWriter, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::process::ExitCode;

// Each system has its own `find`. Tests build the text parsers on every system.
#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(not(any(windows, target_os = "linux")), test))]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux::find;
#[cfg(not(any(windows, target_os = "linux")))]
use macos::find;
#[cfg(windows)]
use windows::find;

const NAME: &str = "shard-portwho";

const HELP: &str = r#"shard-portwho: show which program is using a port.

usage:  shard-portwho [<port>...]

input:  port numbers as arguments, or one per line on stdin when there are none.
output: JSON Lines, ports in the order given, one record for each address and
        process listening on the port:
          port      the port as given
          free      false, or true when nothing is listening
          protocol  tcp or udp
          address   127.0.0.1 or ::1 is this computer only, 0.0.0.0 or :: is all
          pid       null when the owner can't be seen
          process   the program's file name, null when it can't be seen
          note      only when pid or process is null, says why
        A free port gives just {"port":3000,"free":true}.
        Read only: never stops a process, and needs no admin rights.

flags:  none

exit:   0 ok, free ports included, 1 bad port on stdin or the system couldn't
        be asked (one JSON error on stderr), 2 bad usage.

example:
  shard-portwho 3000 5432
  {"port":3000,"free":false,"protocol":"tcp","address":"127.0.0.1","pid":4242,"process":"node"}
  {"port":5432,"free":true}
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Protocol {
    Tcp,
    Udp,
}

/// One process listening on one address. Sorts into the order it's printed in.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Listener {
    port: u16,
    protocol: Protocol,
    address: IpAddr,
    pid: Option<u32>,
    process: Option<String>,
    note: Option<&'static str>,
}

impl Listener {
    fn new(port: u16, protocol: Protocol, address: IpAddr) -> Self {
        Listener {
            port,
            protocol,
            address: plain_address(address),
            pid: None,
            process: None,
            note: None,
        }
    }
}

fn main() -> ExitCode {
    let mut ports: Vec<u16> = Vec::new();

    for arg in std::env::args_os().skip(1) {
        let arg = arg.to_string_lossy();
        match &*arg {
            "-h" | "--help" => {
                let _ = io::stdout().write_all(HELP.as_bytes());
                return ExitCode::SUCCESS;
            }
            s if s.starts_with('-') => {
                return fail(2, "usage", &format!("unknown flag {s}"), None);
            }
            s => match port_number(s) {
                Ok(port) => ports.push(port),
                Err(message) => return fail(2, "usage", &message, None),
            },
        }
    }

    if ports.is_empty() {
        for (i, line) in io::stdin().lock().lines().enumerate() {
            let line = match line {
                Ok(line) => line,
                Err(e) => return fail(1, "read", &format!("stdin: {e}"), Some(i + 1)),
            };
            // PowerShell can put a BOM at the start of what it pipes.
            let text = line.strip_prefix('\u{feff}').unwrap_or(&line).trim();
            if text.is_empty() {
                continue;
            }
            match port_number(text) {
                Ok(port) => ports.push(port),
                Err(message) => return fail(1, "invalid_port", &message, Some(i + 1)),
            }
        }
        if ports.is_empty() {
            return ExitCode::SUCCESS;
        }
    }

    let mut listeners = match find(&ports) {
        Ok(listeners) => listeners,
        Err(message) => return fail(1, "lookup", &message, None),
    };
    // One process can hold the same address twice, and that's still one answer.
    listeners.sort();
    listeners.dedup();

    let mut out = BufWriter::new(io::stdout().lock());
    match print(&mut out, &ports, &listeners).and_then(|()| out.flush()) {
        Ok(()) => ExitCode::SUCCESS,
        // The reader on the other end of the pipe went away. That's fine.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => fail(1, "write", &e.to_string(), None),
    }
}

fn port_number(text: &str) -> Result<u16, String> {
    let number = text.parse().unwrap_or(0);
    if number == 0 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("a port is a number from 1 to 65535, not '{text}'"));
    }
    Ok(number)
}

fn print(out: &mut impl Write, ports: &[u16], listeners: &[Listener]) -> io::Result<()> {
    for &port in ports {
        let mut free = true;
        for listener in listeners.iter().filter(|l| l.port == port) {
            free = false;
            writeln!(out, "{}", record(listener))?;
        }
        if free {
            let mut record = Map::new();
            record.insert("port".into(), port.into());
            record.insert("free".into(), true.into());
            writeln!(out, "{}", Value::Object(record))?;
        }
    }
    Ok(())
}

fn record(listener: &Listener) -> Value {
    let protocol = match listener.protocol {
        Protocol::Tcp => "tcp",
        Protocol::Udp => "udp",
    };
    let mut record = Map::new();
    record.insert("port".into(), listener.port.into());
    record.insert("free".into(), false.into());
    record.insert("protocol".into(), protocol.into());
    record.insert("address".into(), listener.address.to_string().into());
    record.insert("pid".into(), listener.pid.into());
    record.insert("process".into(), listener.process.as_deref().into());
    if let Some(note) = listener.note {
        record.insert("note".into(), note.into());
    }
    Value::Object(record)
}

/// An IPv4 address written inside an IPv6 one, as Java servers do, is shown as IPv4.
/// Systems write it as `::ffff:127.0.0.1` or `::127.0.0.1`.
fn plain_address(address: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = address else {
        return address;
    };
    match v6.octets() {
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, a, b, c, d] => Ipv4Addr::new(a, b, c, d).into(),
        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, a, b, c, d] if a != 0 => {
            Ipv4Addr::new(a, b, c, d).into()
        }
        _ => Ipv6Addr::from(v6.octets()).into(),
    }
}

/// Why a socket has no owner to show, on systems that hide other people's processes.
#[cfg(unix)]
fn hidden_note() -> &'static str {
    extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: takes nothing, can't fail and only returns a number.
    if unsafe { geteuid() } == 0 {
        "no process here owns it, so it belongs to the system itself or to a container"
    } else {
        "the owner can't be seen without admin rights, run it again with sudo"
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_inside_ipv6_is_shown_as_ipv4() {
        for (given, shown) in [
            ("::ffff:127.0.0.1", "127.0.0.1"),
            ("::127.0.0.1", "127.0.0.1"),
            ("::ffff:0.0.0.0", "0.0.0.0"),
            ("::1", "::1"),
            ("::", "::"),
            ("fe80::1", "fe80::1"),
            ("127.0.0.1", "127.0.0.1"),
        ] {
            let address = plain_address(given.parse().expect("address"));
            assert_eq!(address.to_string(), shown);
        }
    }
}
