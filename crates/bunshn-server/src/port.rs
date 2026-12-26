//! Which port the server listens on, and that it takes none from another program.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
};

use bunshn_protocol::DEFAULT_ADDR;

/// Where to listen for `--addr`. The usual port is only for the usual data dir: a server with other
/// data runs beside it, on a free port, the one it had last if it can (its clients know that one).
pub fn choose(asked: Option<SocketAddr>, data_dir: &Path) -> SocketAddr {
    let usual: SocketAddr = DEFAULT_ADDR.parse().expect("DEFAULT_ADDR");
    match asked {
        Some(addr) if addr.port() != 0 => addr,
        None if bunshn_client::is_default_data_dir(data_dir) => usual,
        _ => {
            let ip = asked.map_or(usual.ip(), |a| a.ip());
            let last = bunshn_client::load_pairing(data_dir).ok();
            let last = last.and_then(|p| p.addr.parse::<SocketAddr>().ok());
            let last = last.map(|a| SocketAddr::new(ip, a.port()));
            let free = |a: &SocketAddr| {
                a.port() != usual.port() && !taken(*a) && UdpSocket::bind(a).is_ok()
            };
            last.filter(free).unwrap_or(SocketAddr::new(ip, 0))
        }
    }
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
        let usual = bunshn_client::default_data_dir().unwrap();
        let any: SocketAddr = "127.0.0.1:0".parse().unwrap();
        assert_eq!(choose(None, &usual).to_string(), DEFAULT_ADDR);
        let dir = std::env::temp_dir().join(format!("bunshn-port-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(choose(None, &dir), any);
        let asked: SocketAddr = "127.0.0.1:41999".parse().unwrap();
        assert_eq!(choose(Some(asked), &dir), asked);

        // The one of the last run, unless that is the usual one or somebody has it now.
        let had = |addr: &str| {
            let text = format!(r#"{{"addr":"{addr}","cert_sha256":"","token":""}}"#);
            std::fs::write(dir.join("pairing.json"), text).unwrap();
        };
        let held = UdpSocket::bind(any).unwrap();
        let last = held.local_addr().unwrap();
        had(&last.to_string());
        assert_eq!(choose(None, &dir), any);
        drop(held);
        assert_eq!(choose(None, &dir), last);
        assert_eq!(choose(Some(any), &dir), last);
        had(DEFAULT_ADDR);
        assert_eq!(choose(None, &dir), any);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_socket_on_one_address_and_one_on_all_meet() {
        let held = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        assert!(taken(([127, 0, 0, 1], port).into()) && taken(([0, 0, 0, 0], port).into()));
        assert!(!taken(([127, 0, 0, 2], port).into()));
        drop(held);
        assert!(!taken(([0, 0, 0, 0], port).into()));
    }
}
