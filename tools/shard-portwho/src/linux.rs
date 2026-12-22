//! Linux: /proc/net lists every socket, and /proc/<pid>/fd says who holds it. The
//! second part is only readable for your own processes, unless you're root.

use crate::{Listener, Protocol};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// The kernel's numbers for a TCP socket that's listening, and a UDP one with no peer.
const TCP_LISTEN: &str = "0A";
const UDP_UNCONNECTED: &str = "07";

#[cfg(target_os = "linux")]
pub fn find(ports: &[u16]) -> Result<Vec<Listener>, String> {
    let mut sockets: Vec<(Listener, u64)> = Vec::new();
    for (file, protocol) in [
        ("/proc/net/tcp", Protocol::Tcp),
        ("/proc/net/tcp6", Protocol::Tcp),
        ("/proc/net/udp", Protocol::Udp),
        ("/proc/net/udp6", Protocol::Udp),
    ] {
        match std::fs::read_to_string(file) {
            Ok(text) => sockets.extend(
                text.lines()
                    .filter_map(|line| parse_line(line, protocol))
                    .filter(|(listener, _)| ports.contains(&listener.port)),
            ),
            // IPv6 can be turned off, and then its files aren't there.
            Err(e) if file.ends_with('6') && e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("couldn't read {file}: {e}")),
        }
    }
    if sockets.is_empty() {
        return Ok(Vec::new());
    }

    let owners = owners(&sockets.iter().map(|(_, inode)| *inode).collect::<Vec<_>>())?;
    let mut listeners = Vec::new();
    for (socket, inode) in sockets {
        // A server's workers can share one socket, so there can be several owners.
        let mut seen = false;
        for (_, pid) in owners.iter().filter(|(owned, _)| *owned == inode) {
            seen = true;
            let mut listener = socket.clone();
            listener.pid = Some(*pid);
            listener.process = process_name(*pid);
            if listener.process.is_none() {
                listener.note = Some("the process stopped while it was being looked up");
            }
            listeners.push(listener);
        }
        if !seen {
            let mut listener = socket;
            listener.note = Some(crate::hidden_note());
            listeners.push(listener);
        }
    }
    Ok(listeners)
}

/// Every (inode, pid) pair for these sockets, as far as we're allowed to look.
#[cfg(target_os = "linux")]
fn owners(inodes: &[u64]) -> Result<Vec<(u64, u32)>, String> {
    let processes = std::fs::read_dir("/proc").map_err(|e| format!("couldn't read /proc: {e}"))?;
    let mut owners = Vec::new();
    for process in processes.flatten() {
        let Some(pid) = process.file_name().to_str().and_then(|s| s.parse().ok()) else {
            continue;
        };
        // Someone else's process, or one that has just stopped.
        let Ok(files) = std::fs::read_dir(process.path().join("fd")) else {
            continue;
        };
        for file in files.flatten() {
            let Ok(target) = std::fs::read_link(file.path()) else {
                continue;
            };
            let inode = target.to_str().and_then(socket_inode);
            if let Some(inode) = inode.filter(|inode| inodes.contains(inode)) {
                owners.push((inode, pid));
            }
        }
    }
    Ok(owners)
}

/// The program's file name. `comm` is the fallback because it's cut to 15 characters
/// and some programs, node included, put a thread's name there.
#[cfg(target_os = "linux")]
fn process_name(pid: u32) -> Option<String> {
    if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
        if let Some(name) = exe.file_name() {
            let name = name.to_string_lossy();
            return Some(name.strip_suffix(" (deleted)").unwrap_or(&name).to_string());
        }
    }
    let comm = std::fs::read(format!("/proc/{pid}/comm")).ok()?;
    Some(String::from_utf8_lossy(&comm).trim_end().to_string())
}

/// One line of /proc/net/tcp and friends, with the socket's inode, if it's listening.
fn parse_line(line: &str, protocol: Protocol) -> Option<(Listener, u64)> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let listening = match protocol {
        Protocol::Tcp => TCP_LISTEN,
        Protocol::Udp => UDP_UNCONNECTED,
    };
    if *fields.get(3)? != listening {
        return None;
    }
    let (address, port) = fields.get(1)?.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let inode = fields.get(9)?.parse().ok()?;
    Some((
        Listener::new(port, protocol, parse_address(address)?),
        inode,
    ))
}

/// Each group of eight digits is four bytes of the address, read as a native number.
fn parse_address(hex: &str) -> Option<IpAddr> {
    let word = |at: usize| {
        let digits = hex.get(at * 8..at * 8 + 8)?;
        Some(u32::from_str_radix(digits, 16).ok()?.to_ne_bytes())
    };
    match hex.len() {
        8 => Some(Ipv4Addr::from(word(0)?).into()),
        32 => {
            let mut octets = [0; 16];
            for (at, bytes) in octets.as_chunks_mut().0.iter_mut().enumerate() {
                *bytes = word(at)?;
            }
            Some(Ipv6Addr::from(octets).into())
        }
        _ => None,
    }
}

fn socket_inode(target: &str) -> Option<u64> {
    let inode = target.strip_prefix("socket:[")?.strip_suffix(']')?;
    inode.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // The kernel writes addresses in the machine's own byte order.
    #[cfg(target_endian = "little")]
    #[test]
    fn reads_listening_sockets_only() {
        let line = |local: &str, state: &str| {
            format!("   0: {local} 00000000:0000 {state} 00000000:00000000 00:00000000 00000000  1000        0 81234 1 0000000000000000 100 0 0 10 0")
        };
        let read = |local: &str, state: &str, protocol| {
            parse_line(&line(local, state), protocol)
                .map(|(l, inode)| (l.address.to_string(), l.port, inode))
        };
        assert_eq!(
            read("0100007F:0BB8", "0A", Protocol::Tcp),
            Some(("127.0.0.1".into(), 3000, 81234))
        );
        assert_eq!(
            read("00000000000000000000000001000000:0BB8", "0A", Protocol::Tcp),
            Some(("::1".into(), 3000, 81234))
        );
        assert_eq!(
            read("0000000000000000FFFF00000100007F:0BB8", "0A", Protocol::Tcp),
            Some(("127.0.0.1".into(), 3000, 81234))
        );
        assert_eq!(
            read("00000000:14E9", "07", Protocol::Udp),
            Some(("0.0.0.0".into(), 5353, 81234))
        );
        assert_eq!(read("0100007F:0BB8", "01", Protocol::Tcp), None);
        assert_eq!(read("0100007F:14E9", "01", Protocol::Udp), None);
        let heading = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode";
        assert_eq!(parse_line(heading, Protocol::Tcp), None);
    }

    #[test]
    fn reads_socket_links() {
        assert_eq!(socket_inode("socket:[81234]"), Some(81234));
        assert_eq!(socket_inode("pipe:[81234]"), None);
        assert_eq!(socket_inode("/dev/null"), None);
    }
}
