//! Whether a loopback TCP peer is a process of this Windows account: another account's programs must not use
//! the editor API even with a stolen token.
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use windows::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
    },
    Networking::WinSock::AF_INET,
};

struct Row {
    local: SocketAddrV4,
    remote: SocketAddrV4,
    pid: u32,
}

/// True only when the connection from `peer` to our `server_port` belongs to a process of this Windows account.
/// Any failure (IPv6 peer, no row, a denied process or token query) is a refusal.
pub fn same_user(peer: SocketAddr, server_port: u16) -> bool {
    let SocketAddr::V4(peer) = peer else { return false };
    tcp_rows().and_then(|rows| owner_pid(&rows, peer, server_port)).is_some_and(crate::acl::same_user)
}

/// The PID owning the client side of the connection `peer` -> `server_port`; `None` if no row or rows disagree.
fn owner_pid(rows: &[Row], peer: SocketAddrV4, server_port: u16) -> Option<u32> {
    let mut pids = rows.iter().filter(|r| r.local == peer && r.remote.port() == server_port).map(|r| r.pid);
    let pid = pids.next()?;
    pids.all(|p| p == pid).then_some(pid)
}

/// The IPv4 TCP connections with their owning PIDs.
fn tcp_rows() -> Option<Vec<Row>> {
    // Room for rows opened between the size query and the read.
    const SPARE: usize = 16 * size_of::<MIB_TCPROW_OWNER_PID>();
    let mut size = 0u32;
    let mut buffer: Vec<u32> = Vec::new(); // u32 storage: the table is DWORD-aligned
    // The size query, then up to three reads.
    for _ in 0..4 {
        let ptr = (!buffer.is_empty()).then(|| buffer.as_mut_ptr().cast());
        // SAFETY: `ptr` is None or points to `size` writable bytes (the whole buffer); `size` is a valid out-pointer.
        let status = unsafe { GetExtendedTcpTable(ptr, &mut size, false, AF_INET.0 as u32, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) };
        if status == NO_ERROR.0 && ptr.is_some() {
            let rows = table_rows(&buffer)?;
            return Some(rows.iter().map(|r| Row { local: v4(r.dwLocalAddr, r.dwLocalPort), remote: v4(r.dwRemoteAddr, r.dwRemotePort), pid: r.dwOwningPid }).collect());
        }
        if status != ERROR_INSUFFICIENT_BUFFER.0 {
            return None;
        }
        buffer.resize((size as usize + SPARE).div_ceil(4), 0);
        size = u32::try_from(size_of_val(buffer.as_slice())).ok()?;
    }
    None
}

/// The rows of the table in `buffer`; `None` if `dwNumEntries` claims more rows than the buffer holds.
fn table_rows(buffer: &[u32]) -> Option<&[MIB_TCPROW_OWNER_PID]> {
    let count = *buffer.first()? as usize;
    let end = count.checked_mul(size_of::<MIB_TCPROW_OWNER_PID>())?.checked_add(std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table))?;
    if end > size_of_val(buffer) {
        return None;
    }
    let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
    // SAFETY: the header and `count` rows lie inside `buffer` (checked above); rows are u32 fields, so u32 alignment suffices.
    Some(unsafe { std::slice::from_raw_parts(std::ptr::addr_of!((*table).table).cast::<MIB_TCPROW_OWNER_PID>(), count) })
}

/// Address and port as the table holds them: network byte order, the port in the low 16 bits.
fn v4(addr: u32, port: u32) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::from(addr.to_ne_bytes()), u16::from_be(port as u16))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(local: &str, remote: &str, pid: u32) -> Row {
        Row { local: local.parse().unwrap(), remote: remote.parse().unwrap(), pid }
    }

    #[test]
    fn owner_pid_picks_the_client_side_row() {
        let rows = [row("127.0.0.1:50000", "127.0.0.1:7878", 11), row("127.0.0.1:7878", "127.0.0.1:50000", 22)];
        assert_eq!(owner_pid(&rows, "127.0.0.1:50000".parse().unwrap(), 7878), Some(11));
    }

    #[test]
    fn owner_pid_none_without_a_match() {
        let rows = [row("127.0.0.1:50000", "127.0.0.1:7878", 11), row("127.0.0.1:7878", "127.0.0.1:50000", 22)];
        assert_eq!(owner_pid(&rows, "127.0.0.1:50001".parse().unwrap(), 7878), None);
        assert_eq!(owner_pid(&rows, "127.0.0.1:50000".parse().unwrap(), 7879), None);
    }

    #[test]
    fn table_rows_stay_inside_the_buffer() {
        // dwNumEntries, then one row: state, local addr, local port, remote addr, remote port, pid.
        let mut buffer = [1u32, 5, 0x0100007f, 0x5000, 0x0100007f, 0xc61e, 42];
        let rows = table_rows(&buffer).unwrap();
        assert_eq!((rows.len(), rows[0].dwOwningPid), (1, 42));
        buffer[0] = 2;
        assert!(table_rows(&buffer).is_none(), "two rows claimed, one fits");
        buffer[0] = u32::MAX;
        assert!(table_rows(&buffer).is_none());
        assert!(table_rows(&[]).is_none());
    }

    #[test]
    fn same_user_accepts_this_process() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let _server = listener.accept().unwrap();
        assert!(same_user(client.local_addr().unwrap(), port));
    }

    #[test]
    fn same_user_refuses_an_unknown_peer() {
        assert!(!same_user("127.0.0.1:1".parse().unwrap(), 1));
    }

    #[test]
    fn same_user_refuses_ipv6() {
        assert!(!same_user("[::1]:5000".parse().unwrap(), 7878));
    }
}
