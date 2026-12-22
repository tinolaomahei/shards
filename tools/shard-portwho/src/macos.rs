//! macOS: netstat lists every socket but not reliably who owns it, and lsof gives the
//! owner but only sees your own processes unless you're root. Together they can tell
//! a free port from one whose owner is hidden.

use crate::{Listener, Protocol};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[cfg(not(any(windows, target_os = "linux")))]
pub fn find(ports: &[u16]) -> Result<Vec<Listener>, String> {
    // -l and -W stop long addresses being cut short, which would lose the port.
    let mut sockets = parse_netstat(&run("/usr/sbin/netstat", &["-anlW", "-p", "tcp"])?);
    sockets.extend(parse_netstat(&run(
        "/usr/sbin/netstat",
        &["-anlW", "-p", "udp"],
    )?));
    sockets.retain(|s| ports.contains(&s.port));

    // -nP keeps names out of it, -w leaves out warnings. lsof exits 1 for no matches.
    let args = ["-nP", "-w", "-iTCP", "-iUDP", "-FpcftPnT"];
    let mut owned = parse_lsof(&run("/usr/sbin/lsof", &args)?);
    owned.retain(|o| ports.contains(&o.port));
    for owner in &mut owned {
        if let Some(name) = owner.pid.and_then(program_name) {
            owner.process = Some(name);
        }
    }
    Ok(join(sockets, owned, crate::hidden_note()))
}

#[cfg(not(any(windows, target_os = "linux")))]
fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("couldn't run {program}: {e}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() && output.stdout.is_empty() && !stderr.trim().is_empty() {
        let why = stderr.lines().next().unwrap_or_default();
        return Err(format!("{program} failed: {why}"));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The program's file name, because lsof only has the first part of a long one.
#[cfg(target_os = "macos")]
fn program_name(pid: u32) -> Option<String> {
    extern "C" {
        fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, size: u32) -> i32;
    }
    let mut path = [0u8; 4096];
    // SAFETY: the buffer is as long as we say, and at most that much is written.
    let length = unsafe { proc_pidpath(pid as i32, path.as_mut_ptr().cast(), 4096) };
    let path = path.get(..usize::try_from(length).ok()?)?;
    let path = String::from_utf8_lossy(path);
    let name = path.rsplit('/').next()?;
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn program_name(_: u32) -> Option<String> {
    None
}

/// Every owner lsof saw, and every socket it couldn't match to one.
fn join(sockets: Vec<Listener>, owned: Vec<Listener>, note: &'static str) -> Vec<Listener> {
    let same = |a: &Listener, b: &Listener| {
        (a.port, a.protocol, a.address) == (b.port, b.protocol, b.address)
    };
    let mut all = owned;
    for mut socket in sockets {
        if !all.iter().any(|o| same(o, &socket)) {
            socket.note = Some(note);
            all.push(socket);
        }
    }
    all
}

/// Lines like `tcp46  0  0  *.3000  *.*  LISTEN`.
fn parse_netstat(text: &str) -> Vec<Listener> {
    let parse = |line: &str| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let kind = *fields.first()?;
        let protocol = if kind.starts_with("tcp") {
            Protocol::Tcp
        } else if kind.starts_with("udp") {
            Protocol::Udp
        } else {
            return None;
        };
        let listening = match protocol {
            Protocol::Tcp => *fields.get(5)? == "LISTEN",
            Protocol::Udp => *fields.get(4)? == "*.*",
        };
        if !listening {
            return None;
        }
        let (address, port) = fields.get(3)?.rsplit_once('.')?;
        let address = parse_address(address, kind.ends_with('6'))?;
        Some(Listener::new(port.parse().ok()?, protocol, address))
    };
    text.lines().filter_map(parse).collect()
}

/// `lsof -F` output: one field per line, its first letter saying which. `p` starts a
/// process and `f` starts one of its files.
fn parse_lsof(text: &str) -> Vec<Listener> {
    let mut found = Vec::new();
    let (mut pid, mut process) = (None, None);
    let (mut v6, mut protocol, mut name, mut state) = (false, "", "", "");

    // The extra `f` at the end finishes the last file.
    for line in text.lines().chain(["f"]) {
        let Some(field) = line.chars().next() else {
            continue;
        };
        let value = &line[field.len_utf8()..];
        if field == 'p' || field == 'f' {
            if let Some(mut listener) = lsof_socket(v6, protocol, name, state) {
                listener.pid = pid;
                listener.process.clone_from(&process);
                found.push(listener);
            }
            (v6, protocol, name, state) = (false, "", "", "");
        }
        match field {
            'p' => (pid, process) = (value.parse().ok(), None),
            'c' => process = Some(unescape(value)),
            't' => v6 = value == "IPv6",
            'P' => protocol = value,
            'n' => name = value,
            'T' => state = value.strip_prefix("ST=").unwrap_or(state),
            _ => {}
        }
    }
    found
}

fn lsof_socket(v6: bool, protocol: &str, name: &str, state: &str) -> Option<Listener> {
    let protocol = match protocol {
        "TCP" if state == "LISTEN" => Protocol::Tcp,
        // One with a peer isn't waiting for anyone else.
        "UDP" if !name.contains("->") => Protocol::Udp,
        _ => return None,
    };
    let (address, port) = name.rsplit_once(':')?;
    let address = address.trim_start_matches('[').trim_end_matches(']');
    let address = parse_address(address, v6)?;
    Some(Listener::new(port.parse().ok()?, protocol, address))
}

fn parse_address(text: &str, v6: bool) -> Option<IpAddr> {
    if text == "*" {
        return Some(if v6 {
            Ipv6Addr::UNSPECIFIED.into()
        } else {
            Ipv4Addr::UNSPECIFIED.into()
        });
    }
    // fe80::1%lo0
    let text = text.split('%').next().unwrap_or(text);
    let mut address: IpAddr = text.parse().ok()?;
    if let IpAddr::V6(v6) = &mut address {
        let mut segments = v6.segments();
        if segments[0] & 0xffc0 == 0xfe80 {
            // macOS keeps the interface's number inside a link-local address.
            segments[1] = 0;
            *v6 = segments.into();
        }
    }
    Some(address)
}

/// lsof writes a space in a name as `\x20`.
fn unescape(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let code = rest
            .strip_prefix(b"\\x")
            .and_then(|r| std::str::from_utf8(r.get(..2)?).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        if let Some(byte) = code {
            bytes.push(byte);
            rest = &rest[4..];
        } else {
            bytes.push(first);
            rest = after;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETSTAT: &str = "\
Active Internet connections (including servers)
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)
tcp4       0      0  127.0.0.1.3000         127.0.0.1.51000        ESTABLISHED
tcp4       0      0  127.0.0.1.3000         *.*                    LISTEN
tcp46      0      0  *.8080                 *.*                    LISTEN
tcp6       0      0  ::1.631                *.*                    LISTEN
tcp6       0      0  fe80::1%lo0.700        *.*                    LISTEN
udp4       0      0  *.5353                 *.*
udp4       0      0  192.168.1.5.60000      8.8.8.8.53
";

    const LSOF: &str = "\
p42
cnode
f20
tIPv4
PTCP
n127.0.0.1:3000
TST=LISTEN
TQR=0
TQS=0
f21
tIPv4
PTCP
n127.0.0.1:3000->127.0.0.1:51000
TST=ESTABLISHED
p43
cMy\\x20App
f7
tIPv6
PTCP
n*:8080
TST=LISTEN
f8
tIPv4
PUDP
n*:5353
f9
tIPv4
PUDP
n192.168.1.5:60000->8.8.8.8:53
f10
tIPv6
PTCP
n[fe80:1::1]:700
TST=LISTEN
";

    fn show(listener: &Listener) -> String {
        format!(
            "{:?} {} {} {:?} {:?}",
            listener.protocol,
            listener.address,
            listener.port,
            listener.pid,
            listener.process.as_deref()
        )
    }

    #[test]
    fn joins_sockets_to_the_owners_that_can_be_seen() {
        let mut all = join(parse_netstat(NETSTAT), parse_lsof(LSOF), "hidden");
        all.sort();
        assert_eq!(
            all.iter().map(show).collect::<Vec<_>>(),
            [
                "Tcp ::1 631 None None",
                "Tcp fe80::1 700 Some(43) Some(\"My App\")",
                "Tcp 127.0.0.1 3000 Some(42) Some(\"node\")",
                "Udp 0.0.0.0 5353 Some(43) Some(\"My App\")",
                "Tcp :: 8080 Some(43) Some(\"My App\")",
            ]
        );
        let hidden: Vec<_> = all.iter().filter(|l| l.note.is_some()).collect();
        assert_eq!(hidden.len(), 1);
        assert_eq!(hidden[0].port, 631);
    }

    #[test]
    fn nothing_open_is_nothing_found() {
        assert_eq!(parse_lsof(""), []);
        assert_eq!(parse_netstat(""), []);
    }
}
