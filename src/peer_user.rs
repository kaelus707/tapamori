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
    let mut size = 0u32;
    let mut buffer: Vec<u32> = Vec::new(); // u32 storage: the table is DWORD-aligned
    // The table can grow between the size query and the read; retry a few times.
    for _ in 0..3 {
        buffer.resize((size as usize).div_ceil(4), 0);
        let ptr = (!buffer.is_empty()).then(|| buffer.as_mut_ptr().cast());
        // SAFETY: `ptr` is None or points to `size` writable bytes; `size` is a valid out-pointer.
        let status = unsafe { GetExtendedTcpTable(ptr, &mut size, false, AF_INET.0 as u32, TCP_TABLE_OWNER_PID_CONNECTIONS, 0) };
        if status == NO_ERROR.0 && ptr.is_some() {
            let table = buffer.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
            // SAFETY: the call filled the buffer with a table of `dwNumEntries` rows, all inside `size` bytes.
            let rows: &[MIB_TCPROW_OWNER_PID] =
                unsafe { std::slice::from_raw_parts((*table).table.as_ptr(), (*table).dwNumEntries as usize) };
            return Some(rows.iter().map(|r| Row { local: v4(r.dwLocalAddr, r.dwLocalPort), remote: v4(r.dwRemoteAddr, r.dwRemotePort), pid: r.dwOwningPid }).collect());
        }
        if status != ERROR_INSUFFICIENT_BUFFER.0 {
            return None;
        }
    }
    None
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
