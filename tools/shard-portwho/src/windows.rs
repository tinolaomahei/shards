//! Windows: the IP Helper tables give every socket's owner, and a process snapshot
//! gives every name. Neither needs admin rights.

use crate::{Listener, Protocol};
use std::collections::HashMap;
use std::ffi::c_void;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;
const TCP_TABLE_OWNER_PID_LISTENER: u32 = 3;
const UDP_TABLE_OWNER_PID: u32 = 1;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const TH32CS_SNAPPROCESS: u32 = 2;
const INVALID_HANDLE_VALUE: isize = -1;

type GetTable = unsafe extern "system" fn(*mut c_void, *mut u32, i32, u32, u32, u32) -> u32;

#[link(name = "iphlpapi")]
extern "system" {
    fn GetExtendedTcpTable(
        table: *mut c_void,
        size: *mut u32,
        order: i32,
        family: u32,
        class: u32,
        reserved: u32,
    ) -> u32;
    fn GetExtendedUdpTable(
        table: *mut c_void,
        size: *mut u32,
        order: i32,
        family: u32,
        class: u32,
        reserved: u32,
    ) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry) -> i32;
    fn CloseHandle(handle: isize) -> i32;
}

/// PROCESSENTRY32W.
#[repr(C)]
struct ProcessEntry {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    file: [u16; 260],
}

/// Where things sit in a table's rows, in bytes. The address comes first unless said.
struct Table {
    get: GetTable,
    protocol: Protocol,
    family: u32,
    class: u32,
    row: usize,
    address: usize,
    port: usize,
    pid: usize,
}

const TABLES: [Table; 4] = [
    // MIB_TCPROW_OWNER_PID
    Table {
        get: GetExtendedTcpTable,
        protocol: Protocol::Tcp,
        family: AF_INET,
        class: TCP_TABLE_OWNER_PID_LISTENER,
        row: 24,
        address: 4,
        port: 8,
        pid: 20,
    },
    // MIB_TCP6ROW_OWNER_PID
    Table {
        get: GetExtendedTcpTable,
        protocol: Protocol::Tcp,
        family: AF_INET6,
        class: TCP_TABLE_OWNER_PID_LISTENER,
        row: 56,
        address: 0,
        port: 20,
        pid: 52,
    },
    // MIB_UDPROW_OWNER_PID
    Table {
        get: GetExtendedUdpTable,
        protocol: Protocol::Udp,
        family: AF_INET,
        class: UDP_TABLE_OWNER_PID,
        row: 12,
        address: 0,
        port: 4,
        pid: 8,
    },
    // MIB_UDP6ROW_OWNER_PID
    Table {
        get: GetExtendedUdpTable,
        protocol: Protocol::Udp,
        family: AF_INET6,
        class: UDP_TABLE_OWNER_PID,
        row: 28,
        address: 0,
        port: 20,
        pid: 24,
    },
];

pub fn find(ports: &[u16]) -> Result<Vec<Listener>, String> {
    let mut listeners = Vec::new();
    for table in &TABLES {
        let bytes = read(table)?;
        let count = number(&bytes, 0).unwrap_or(0) as usize;
        let rows = bytes.get(4..).unwrap_or_default();
        for row in rows.chunks_exact(table.row).take(count) {
            // The port is in network order, in the first two bytes of its field.
            let port = u16::from_be_bytes([row[table.port], row[table.port + 1]]);
            if !ports.contains(&port) {
                continue;
            }
            let Some(address) = address(&row[table.address..], table.family) else {
                continue;
            };
            let mut listener = Listener::new(port, table.protocol, address);
            listener.pid = number(row, table.pid);
            listeners.push(listener);
        }
    }

    if !listeners.is_empty() {
        let names = process_names()?;
        for listener in &mut listeners {
            listener.process = listener.pid.and_then(|pid| names.get(&pid).cloned());
            if listener.process.is_none() {
                listener.note =
                    Some("the process that opened it has gone, one it started may still hold it");
            }
        }
    }
    Ok(listeners)
}

fn address(bytes: &[u8], family: u32) -> Option<IpAddr> {
    if family == AF_INET {
        let octets: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
        Some(Ipv4Addr::from(octets).into())
    } else {
        let octets: [u8; 16] = bytes.get(..16)?.try_into().ok()?;
        Some(Ipv6Addr::from(octets).into())
    }
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let field = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_ne_bytes(field))
}

/// The whole table as bytes: a count, then that many rows.
fn read(table: &Table) -> Result<Vec<u8>, String> {
    let mut size: u32 = 16 * 1024;
    // The table can grow between being told its size and reading it, so try a few times.
    for _ in 0..10 {
        // Whole u32s, because Windows expects the table to be aligned.
        let mut buffer = vec![0u32; (size as usize).div_ceil(4)];
        size = (buffer.len() * 4) as u32;
        // SAFETY: the buffer is `size` bytes long, and Windows writes no more than that.
        let status = unsafe {
            (table.get)(
                buffer.as_mut_ptr().cast(),
                &mut size,
                0,
                table.family,
                table.class,
                0,
            )
        };
        match status {
            0 => return Ok(buffer.iter().flat_map(|n| n.to_ne_bytes()).collect()),
            ERROR_INSUFFICIENT_BUFFER => size += 4 * 1024,
            code => {
                return Err(format!(
                    "Windows couldn't list the open ports: {}",
                    why(code)
                ))
            }
        }
    }
    Err("the list of open ports kept growing while it was being read".into())
}

fn process_names() -> Result<HashMap<u32, String>, String> {
    let failed = || {
        let e = std::io::Error::last_os_error();
        format!("Windows couldn't list the processes: {e}")
    };
    // SAFETY: plain numbers in, and the handle is closed below.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(failed());
    }
    let mut entry = ProcessEntry {
        size: std::mem::size_of::<ProcessEntry>() as u32,
        usage: 0,
        pid: 0,
        heap: 0,
        module: 0,
        threads: 0,
        parent: 0,
        priority: 0,
        flags: 0,
        file: [0; 260],
    };
    let mut names = HashMap::new();
    // SAFETY: the handle is open, and the entry says how big it is.
    let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    let result = if more { Ok(()) } else { Err(failed()) };
    while more {
        let end = entry.file.iter().position(|&c| c == 0).unwrap_or(260);
        names.insert(entry.pid, String::from_utf16_lossy(&entry.file[..end]));
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    // SAFETY: the handle is open and isn't used again.
    unsafe { CloseHandle(snapshot) };
    result.map(|()| names)
}

fn why(code: u32) -> std::io::Error {
    std::io::Error::from_raw_os_error(code as i32)
}
