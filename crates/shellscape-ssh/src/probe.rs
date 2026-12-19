//! Is a server up? A plain TCP connect to its SSH port, for the status dots
//! in the server sidebar. Nothing is sent and no login is tried, so it
//! costs the server one accepted-then-closed connection.

use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::config::HostConfig;

/// What a probe found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The SSH port accepted a connection.
    Online,
    /// Refused, timed out, or the name didn't resolve.
    Offline,
    /// Can't tell from here (reached through `ProxyJump`, or the name
    /// resolved to a proxy's fake IP).
    Unknown,
}

/// Try the host's SSH port once. Blocks for at most about `timeout` per
/// address (name lookup excepted), so call it off the UI thread.
pub fn probe(host: &HostConfig, timeout: Duration) -> Reach {
    if host.proxy_jump.is_some() {
        return Reach::Unknown;
    }
    let Ok(addrs) = (host.hostname.as_str(), host.port).to_socket_addrs() else {
        return Reach::Offline;
    };
    let addrs: Vec<SocketAddr> = addrs.take(2).collect();
    // A proxy in fake-IP mode (Clash, Surge, ...) answers every lookup with
    // an address in 198.18.0.0/15 and accepts every connection itself, so a
    // connect there says nothing about the real server.
    if addrs.iter().any(|a| is_fake_ip(a.ip())) {
        return Reach::Unknown;
    }
    // Try at most two addresses (typically one IPv6, one IPv4).
    for addr in addrs {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return Reach::Online;
        }
    }
    Reach::Offline
}

/// 198.18.0.0/15: reserved for benchmarking, used by proxies as fake IPs.
fn is_fake_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            o[0] == 198 && (o[1] & 0xfe) == 18
        }
        IpAddr::V6(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn host(name: &str, port: u16) -> HostConfig {
        let mut h = crate::SshConfig::default().resolve(name);
        h.port = port;
        h
    }

    #[test]
    fn open_port_is_online_closed_is_offline() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = Duration::from_secs(2);
        assert_eq!(probe(&host("127.0.0.1", port), t), Reach::Online);
        drop(l);
        assert_eq!(probe(&host("127.0.0.1", port), t), Reach::Offline);
        // Offline normally; Unknown behind a fake-IP proxy. Never Online.
        assert_ne!(probe(&host("no-such-host.invalid", 22), t), Reach::Online);
        let mut jumped = host("127.0.0.1", port);
        jumped.proxy_jump = Some("bastion".into());
        assert_eq!(probe(&jumped, t), Reach::Unknown);
    }

    #[test]
    fn fake_ip_range() {
        assert!(is_fake_ip("198.18.7.195".parse().unwrap()));
        assert!(is_fake_ip("198.19.255.1".parse().unwrap()));
        assert!(!is_fake_ip("198.20.0.1".parse().unwrap()));
        assert!(!is_fake_ip("127.0.0.1".parse().unwrap()));
    }
}
