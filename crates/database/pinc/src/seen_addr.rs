//! What an address seen on an inbound connection is kept as.

use std::net::{IpAddr, SocketAddr};

use pinc::NodeId;

/// Where the address of a connection came from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddrSource {
    /// Given to this node for the dial: kept as it is.
    Chosen,
    /// Seen here or by another node: kept only as [`lasting`] says.
    Seen,
}

/// The addresses `record` lists, when it verifies and is `peer`'s; none otherwise.
pub(crate) fn named_by(record: &[u8], peer: &NodeId) -> Vec<SocketAddr> {
    match pinc_connect::record::Record::parse_verified(record) {
        Ok(rec) if rec.node == *peer => rec.addrs().collect(),
        _ => Vec::new(),
    }
}

/// The address to keep for `seen`, an address an inbound connection came from,
/// given the addresses `named` the peer's signed record lists.
///
/// A port the record names is kept as it is. A port it does not name is a
/// spare one when the seen IP is on a local network: the seen IP at the one
/// port the record names, and nothing when it names several or none. On a
/// public IP a router may have changed the port, so the address is kept.
pub(crate) fn lasting(seen: SocketAddr, named: &[SocketAddr]) -> Option<SocketAddr> {
    if named.iter().any(|addr| addr.port() == seen.port()) {
        return Some(seen);
    }
    if !is_local_network(seen.ip()) {
        return Some(seen);
    }
    let mut ports: Vec<u16> = Vec::new();
    for addr in named {
        if !ports.contains(&addr.port()) {
            ports.push(addr.port());
        }
    }
    match ports.as_slice() {
        [port] => Some(SocketAddr::new(seen.ip(), *port)),
        _ => None,
    }
}

/// Whether `ip` is loopback, private, link-local or IPv6 unique local; an
/// IPv4-mapped IPv6 address counts as its IPv4.
fn is_local_network(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        // `is_unique_local` and `is_unicast_link_local` are not available on every toolchain.
        IpAddr::V6(v6) => {
            let head = v6.segments()[0];
            v6.is_loopback() || (head & 0xfe00) == 0xfc00 || (head & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(ip: &str, port: u16) -> SocketAddr {
        SocketAddr::new(ip.parse().unwrap(), port)
    }

    #[test]
    fn a_port_the_record_names_is_kept_as_seen() {
        let named = [addr("198.51.100.7", 9171), addr("127.0.0.1", 4000)];
        let seen = addr("127.0.0.1", 9171);
        assert_eq!(lasting(seen, &named), Some(seen));
        let seen = addr("203.0.113.5", 9171);
        assert_eq!(lasting(seen, &named), Some(seen));
    }

    #[test]
    fn a_spare_port_on_a_local_network_becomes_the_one_named_port() {
        let seen = addr("127.0.0.1", 50000);
        assert_eq!(
            lasting(seen, &[addr("127.0.0.1", 9171)]),
            Some(addr("127.0.0.1", 9171))
        );
        let seen = addr("192.168.1.20", 50000);
        assert_eq!(
            lasting(seen, &[addr("127.0.0.1", 9171)]),
            Some(addr("192.168.1.20", 9171))
        );
        // The same port named twice is one port.
        assert_eq!(
            lasting(seen, &[addr("10.0.0.1", 9171), addr("192.168.1.2", 9171)]),
            Some(addr("192.168.1.20", 9171))
        );
    }

    #[test]
    fn a_spare_port_is_dropped_when_the_record_names_several_ports() {
        let seen = addr("127.0.0.1", 50000);
        let named = [addr("127.0.0.1", 9171), addr("127.0.0.1", 9172)];
        assert_eq!(lasting(seen, &named), None);
    }

    #[test]
    fn a_spare_port_on_a_local_network_is_dropped_when_the_record_names_no_port() {
        let seen = addr("127.0.0.1", 50000);
        assert_eq!(lasting(seen, &[]), None);
    }

    #[test]
    fn an_unnamed_port_on_a_public_ip_is_kept_when_the_record_names_none() {
        let seen = addr("203.0.113.5", 50000);
        assert_eq!(lasting(seen, &[]), Some(seen));
    }

    #[test]
    fn a_spare_port_on_a_public_address_is_kept_as_seen() {
        let seen = addr("203.0.113.5", 50000);
        assert_eq!(lasting(seen, &[addr("198.51.100.7", 9171)]), Some(seen));
        let seen = addr("2001:db8::5", 50000);
        assert_eq!(lasting(seen, &[addr("2001:db8::7", 9171)]), Some(seen));
    }

    #[test]
    fn every_local_network_is_recognized() {
        for ip in [
            "127.0.0.1",
            "127.9.9.9",
            "10.1.2.3",
            "172.16.0.1",
            "172.31.255.254",
            "192.168.0.1",
            "169.254.1.1",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
        ] {
            let seen = addr(ip, 50000);
            assert_eq!(
                lasting(seen, &[addr("127.0.0.1", 9171)]),
                Some(addr(ip, 9171)),
                "{ip} should count as a local network"
            );
        }
        for ip in [
            "8.8.8.8",
            "172.15.0.1",
            "172.32.0.1",
            "2001:db8::1",
            "fec0::1",
        ] {
            let seen = addr(ip, 50000);
            assert_eq!(
                lasting(seen, &[addr("127.0.0.1", 9171)]),
                Some(seen),
                "{ip} should count as public"
            );
        }
    }

    #[test]
    fn an_ipv4_mapped_ipv6_address_counts_as_its_ipv4() {
        let seen = addr("::ffff:127.0.0.1", 50000);
        assert_eq!(
            lasting(seen, &[addr("127.0.0.1", 9171)]),
            Some(addr("::ffff:127.0.0.1", 9171))
        );
        let seen = addr("::ffff:203.0.113.5", 50000);
        assert_eq!(lasting(seen, &[addr("127.0.0.1", 9171)]), Some(seen));
    }
}
