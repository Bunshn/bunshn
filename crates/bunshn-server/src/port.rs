//! Which port the server listens on, and that it takes none from another program.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
};

use bunshn_protocol::DEFAULT_ADDR;

/// Where to listen for `--addr`. The usual port is only for the usual data dir: a server with other
/// data runs beside it, on a free port, the one it had last if it can (its clients know that one).
pub fn choose(asked: Option<SocketAddr>, data_dir: &Path) -> SocketAddr {
    let last = bunshn_client::load_pairing(data_dir).ok();
    let last = last.and_then(|p| p.addr.parse::<SocketAddr>().ok());
    let usual_data = bunshn_client::is_default_data_dir(data_dir);
    pick(asked, usual_data, last.map(|a| a.port()), free)
}

fn pick(
    asked: Option<SocketAddr>,
    usual_data: bool,
    last: Option<u16>,
    free: impl Fn(SocketAddr) -> bool,
) -> SocketAddr {
    let usual: SocketAddr = DEFAULT_ADDR.parse().expect("DEFAULT_ADDR");
    match asked {
        Some(addr) if addr.port() != 0 => addr,
        None if usual_data => usual,
        _ => {
            let ip = asked.map_or(usual.ip(), |a| a.ip());
            let last = last.filter(|port| *port != usual.port());
            let last = last.map(|port| SocketAddr::new(ip, port));
            last.filter(|a| free(*a)).unwrap_or(SocketAddr::new(ip, 0))
        }
    }
}

fn free(addr: SocketAddr) -> bool {
    !taken(addr) && UdpSocket::bind(addr).is_ok()
}

/// Whether a socket on `addr` would take the datagrams of another one, or lose its own to it.
/// Windows lets both bind when one is on every address and the other on one of them; elsewhere the
/// bind itself fails.
pub fn taken(addr: SocketAddr) -> bool {
    let IpAddr::V4(ip) = addr.ip() else {
        return false;
    };
    let meets = |(theirs, port): &(Ipv4Addr, u16)| {
        *port == addr.port() && (*theirs == ip || theirs.is_unspecified() || ip.is_unspecified())
    };
    addr.port() != 0 && in_use().iter().any(meets)
}

pub fn taken_error(addr: SocketAddr) -> anyhow::Error {
    anyhow::anyhow!(
        "Port {} is in use on this computer, probably by another Bunshn server. End that one, or \
         start this one with --addr {}:0 for a free port.",
        addr.port(),
        addr.ip()
    )
}

#[cfg(not(windows))]
fn in_use() -> Vec<(Ipv4Addr, u16)> {
    Vec::new()
}

/// Every UDP socket of the system. Asked instead of tried: a bind to every address could make the
/// firewall ask the user.
#[cfg(windows)]
fn in_use() -> Vec<(Ipv4Addr, u16)> {
    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetExtendedUdpTable(
            table: *mut u32,
            size: *mut u32,
            order: i32,
            family: u32,
            class: i32,
            reserved: u32,
        ) -> u32;
    }
    const AF_INET: u32 = 2;
    const UDP_TABLE_BASIC: i32 = 0;
    let mut table: Vec<u32> = Vec::new();
    // It may grow between the two calls.
    for _ in 0..5 {
        let mut size = (table.len() * 4) as u32;
        // SAFETY: `table` has room for `size` bytes, and only that much is written.
        let done = unsafe {
            GetExtendedUdpTable(
                table.as_mut_ptr(),
                &mut size,
                0,
                AF_INET,
                UDP_TABLE_BASIC,
                0,
            )
        };
        if done == 0 && !table.is_empty() {
            // The number of rows, then an address and a port each, in network order.
            let (rows, _) = table[1..].as_chunks::<2>();
            let row = |[ip, port]: &[u32; 2]| {
                (Ipv4Addr::from(ip.to_ne_bytes()), u16::from_be(*port as u16))
            };
            return rows.iter().take(table[0] as usize).map(row).collect();
        }
        table = vec![0; size as usize / 4 + 64];
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_usual_data_gets_the_usual_port() {
        let addr = |a: &str| a.parse::<SocketAddr>().unwrap();
        let (usual, any) = (addr(DEFAULT_ADDR), addr("127.0.0.1:0"));
        let (yes, no) = (|_| true, |_| false);
        assert_eq!(pick(None, true, None, yes), usual);
        assert_eq!(pick(None, false, None, yes), any);
        let asked = addr("127.0.0.1:41999");
        assert_eq!(pick(Some(asked), false, Some(5), yes), asked);

        // The one of the last run, unless that is the usual one or somebody has it now.
        assert_eq!(pick(None, false, Some(5), yes), addr("127.0.0.1:5"));
        let all = Some(addr("0.0.0.0:0"));
        assert_eq!(pick(all, false, Some(5), yes), addr("0.0.0.0:5"));
        assert_eq!(pick(None, false, Some(5), no), any);
        assert_eq!(pick(None, false, Some(usual.port()), yes), any);
    }

    #[test]
    fn the_port_of_the_last_run_is_left_to_who_has_it_now() {
        let dir = std::env::temp_dir().join(format!("bunshn-port-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let held = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = held.local_addr().unwrap();
        let had = format!(r#"{{"addr":"{addr}","cert_sha256":"","token":""}}"#);
        std::fs::write(dir.join("pairing.json"), had).unwrap();
        assert_eq!(choose(None, &dir).port(), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_socket_on_one_address_and_one_on_all_meet() {
        let held = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(taken(([127, 0, 0, 1], port).into()) && taken(([0, 0, 0, 0], port).into()));
        assert!(!taken(([127, 0, 0, 2], port).into()));
    }
}
