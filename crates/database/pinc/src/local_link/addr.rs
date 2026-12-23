//! The address pinc knows a local link by.
//!
//! A link has no IP address, so the node names it in pinc's own form for a
//! path a host carries itself: the relay path form under the index pinc
//! reserves for the host's own relay role (`LOCAL_RELAY`). pinc hands the
//! packets for such an address back to the host's I/O instead of routing
//! them, keeps the path out of the records it publishes, and chooses a
//! direct UDP path over it whenever both work. IPv4 addresses are
//! `240.254.<slot>` and IPv6 addresses `fd56:494e:43::fe:0:<slot>`; the port
//! is the link's generation, so a link that takes over a slot never gets a
//! packet pinc meant for the link before it. The laws are proved in
//! `proofs/lean/ProximityLink.lean`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// The first octet of pinc's IPv4 relay paths: class E, never routed.
const RELAY_V4: u8 = 240;
/// The first segments of pinc's IPv6 relay paths.
const RELAY_V6: [u16; 3] = [0xfd56, 0x494e, 0x43];
/// pinc's relay index for the host's own relay role.
const LOCAL_RELAY: u8 = 0xFE;

/// A link's slot and generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkAddr {
    pub slot: u16,
    pub generation: u16,
}

impl LinkAddr {
    /// The address, in the family of the endpoint's socket.
    pub fn to_socket(self, v6: bool) -> SocketAddr {
        let ip = if v6 {
            IpAddr::V6(Ipv6Addr::new(
                RELAY_V6[0],
                RELAY_V6[1],
                RELAY_V6[2],
                0,
                0,
                u16::from(LOCAL_RELAY),
                0,
                self.slot,
            ))
        } else {
            let [high, low] = self.slot.to_be_bytes();
            IpAddr::V4(Ipv4Addr::new(RELAY_V4, LOCAL_RELAY, high, low))
        };
        SocketAddr::new(ip, self.generation)
    }

    /// The link an address names, or `None` for any other address. An IPv4
    /// link address mapped into IPv6, as pinc writes it to a dual-stack
    /// socket, names its link too.
    pub fn from_socket(addr: SocketAddr) -> Option<Self> {
        let slot = match addr.ip() {
            IpAddr::V4(ip) => v4_slot(ip)?,
            IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
                Some(v4) => v4_slot(v4)?,
                None => {
                    let s = ip.segments();
                    let ours = s[..3] == RELAY_V6
                        && s[3] == 0
                        && s[4] == 0
                        && s[5] == u16::from(LOCAL_RELAY)
                        && s[6] == 0;
                    if !ours {
                        return None;
                    }
                    s[7]
                }
            },
        };
        Some(Self {
            slot,
            generation: addr.port(),
        })
    }

    /// Whether `addr` names a link, so it never leaves the node.
    pub fn is_link(addr: &SocketAddr) -> bool {
        Self::from_socket(*addr).is_some()
    }
}

fn v4_slot(ip: Ipv4Addr) -> Option<u16> {
    let [first, relay, high, low] = ip.octets();
    (first == RELAY_V4 && relay == LOCAL_RELAY).then(|| u16::from_be_bytes([high, low]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_and_generation_come_back_from_their_address() {
        for v6 in [false, true] {
            for (slot, generation) in [(0, 0), (1, 7), (0x1234, 0xffff), (u16::MAX, 1)] {
                let addr = LinkAddr { slot, generation };
                assert_eq!(LinkAddr::from_socket(addr.to_socket(v6)), Some(addr));
            }
        }
    }

    #[test]
    fn a_mapped_ipv4_link_address_names_its_link() {
        let addr = LinkAddr {
            slot: 3,
            generation: 9,
        };
        let SocketAddr::V4(v4) = addr.to_socket(false) else {
            unreachable!()
        };
        let mapped = SocketAddr::new(IpAddr::V6(v4.ip().to_ipv6_mapped()), v4.port());
        assert_eq!(LinkAddr::from_socket(mapped), Some(addr));
    }

    #[test]
    fn other_addresses_name_no_link() {
        for addr in [
            "127.0.0.1:9000",
            "240.1.0.3:0",
            "[fd56:494e:43::1:0:3]:0",
            "[::1]:9000",
        ] {
            assert_eq!(LinkAddr::from_socket(addr.parse().unwrap()), None, "{addr}");
        }
    }

    #[test]
    fn pinc_reads_a_link_address_as_its_hosts_own_relay_path() {
        for v6 in [false, true] {
            let addr = LinkAddr {
                slot: 42,
                generation: 3,
            }
            .to_socket(v6);
            assert_eq!(
                pinc_core::relay_parts(&addr),
                Some((pinc_core::LOCAL_RELAY, 42))
            );
        }
    }
}
