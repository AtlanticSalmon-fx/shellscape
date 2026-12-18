//! Is a server up? A plain TCP connect to its SSH port, for the status dots
//! in the server sidebar. Nothing is sent and no login is tried, so it
//! costs the server one accepted-then-closed connection.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::config::HostConfig;

/// What a probe found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// The SSH port accepted a connection.
    Online,
    /// Refused, timed out, or the name didn't resolve.
    Offline,
    /// Can't tell from here (reached through `ProxyJump`).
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
    // Try at most two addresses (typically one IPv6, one IPv4).
    for addr in addrs.take(2) {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return Reach::Online;
        }
    }
    Reach::Offline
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
        assert_eq!(probe(&host("no-such-host.invalid", 22), t), Reach::Offline);
        let mut jumped = host("127.0.0.1", port);
        jumped.proxy_jump = Some("bastion".into());
        assert_eq!(probe(&jumped, t), Reach::Unknown);
    }
}
