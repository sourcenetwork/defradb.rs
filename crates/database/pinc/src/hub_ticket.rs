//! How a node names its hubs: the ticket syntax, and what each scheme means.
//!
//! One address per ticket: `<peer id>@<ip>:<port>` is the hub's UDP socket,
//! `<peer id>@tcp://<ip>:<port>` a plain TCP carrier,
//! `<peer id>@ws://<ip>:<port>` a WebSocket carrier in the clear, and
//! `<peer id>@wss://<ip>:<port>` one behind TLS. A single address keeps a
//! ticket whole through `--pinc-hubs` and the FFI, which both split on
//! commas, and `NodeAddr` already parses the scheme.
//!
//! A ticket with no address at all is refused: a hub a node cannot reach is
//! a config error, not a silent no-op. A ticket whose scheme is not one of
//! these is refused with the ticket's own text, never defaulted to UDP.

use rapidhash::{HashSetExt as _, RapidHashSet};

use super::addr::parse_node_addr;
use super::{Error, Result};

/// pinc's bound on the relays an endpoint names.
pub(super) const MAX_HUBS: usize = 4;

/// What one ticket names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HubAddress {
    /// `<ip>:<port>`: the hub's UDP socket.
    Udp(std::net::SocketAddr),
    /// `tcp://<ip>:<port>`: a plain TCP carrier, which pinc frames itself.
    Tcp(std::net::SocketAddr),
    /// `ws://<ip>:<port>`: a WebSocket carrier, in the clear.
    Ws(std::net::SocketAddr),
    /// `wss://<ip>:<port>`: a WebSocket carrier behind TLS.
    Wss(std::net::SocketAddr),
}

impl HubAddress {
    /// What `text`, one address of a ticket, names.
    fn parse(text: &str) -> Result<Self> {
        if let Some(addr) = text.strip_prefix("ws://") {
            return parse_socket(addr, text).map(Self::Ws);
        }
        if let Some(addr) = text.strip_prefix("wss://") {
            return parse_socket(addr, text).map(Self::Wss);
        }
        if let Some(addr) = text.strip_prefix("tcp://") {
            return parse_socket(addr, text).map(Self::Tcp);
        }
        match text.contains("://") {
            true => Err(Error::UnknownHubScheme(text.to_owned())),
            false => parse_socket(text, text).map(Self::Udp),
        }
    }
}

fn parse_socket(addr: &str, whole: &str) -> Result<std::net::SocketAddr> {
    addr.parse()
        .map_err(|_| Error::HubAddress(whole.to_owned()))
}

/// The hubs `tickets` name, and the WebSocket addresses among them that
/// speak TLS.
pub(super) fn hubs(
    tickets: &[String],
) -> Result<(Vec<pinc::Relay>, RapidHashSet<std::net::SocketAddr>)> {
    check_hub_count(tickets.len())?;
    let mut tls: RapidHashSet<std::net::SocketAddr> = RapidHashSet::new();
    let mut relays = Vec::with_capacity(tickets.len());
    for ticket in tickets {
        let parsed = parse_node_addr(ticket)?;
        let named = parsed
            .direct
            .iter()
            .map(ToString::to_string)
            .chain(parsed.relays.iter().cloned())
            .collect::<Vec<_>>();
        let [address] = named.as_slice() else {
            return Err(Error::HubAddressCount {
                ticket: ticket.clone(),
                count: named.len(),
            });
        };
        let mut relay = pinc::Relay::new(parsed.node);
        match HubAddress::parse(address)? {
            HubAddress::Udp(udp) => relay = relay.with_udp(udp),
            HubAddress::Tcp(tcp) => relay = relay.with_tcp(tcp),
            HubAddress::Ws(ws) => relay = relay.with_ws(ws),
            HubAddress::Wss(ws) => {
                tls.insert(ws);
                relay = relay.with_ws(ws);
            }
        }
        relays.push(relay);
    }
    Ok((relays, tls))
}

/// Check the tickets a node is configured to name, for a config check to say
/// what the endpoint's start would refuse first.
pub fn check_hub_tickets(tickets: &[String]) -> Result<()> {
    hubs(tickets).map(|_| ())
}

/// Whether a node may name `count` hubs; the error is the message the
/// endpoint's start would fail with, so a config check can say it first.
pub fn check_hub_count(count: usize) -> Result<()> {
    match count > MAX_HUBS {
        true => Err(Error::TooManyHubs {
            max: MAX_HUBS,
            count,
        }),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "abababababababababababababababababababababababababababababababab";

    fn relay(ticket: &str) -> (pinc::Relay, RapidHashSet<std::net::SocketAddr>) {
        let (mut relays, tls) = hubs(&[format!("{ID}@{ticket}")]).expect("a hub");
        assert_eq!(relays.len(), 1);
        (relays.remove(0), tls)
    }

    #[test]
    fn each_scheme_sets_exactly_one_address_field() {
        let (udp, tls) = relay("10.0.0.7:9000");
        assert_eq!(udp.udp, Some("10.0.0.7:9000".parse().unwrap()));
        assert_eq!(udp.tcp, None);
        assert_eq!(udp.ws, None);
        assert!(tls.is_empty());

        let (tcp, tls) = relay("tcp://10.0.0.7:9000");
        assert_eq!(tcp.udp, None);
        assert_eq!(tcp.tcp, Some("10.0.0.7:9000".parse().unwrap()));
        assert_eq!(tcp.ws, None);
        assert!(tls.is_empty());

        let (ws, tls) = relay("ws://10.0.0.7:9000");
        assert_eq!(ws.udp, None);
        assert_eq!(ws.tcp, None);
        assert_eq!(ws.ws, Some("10.0.0.7:9000".parse().unwrap()));
        assert!(tls.is_empty());

        let (wss, tls) = relay("wss://10.0.0.7:9000");
        assert_eq!(wss.udp, None);
        assert_eq!(wss.tcp, None);
        assert_eq!(wss.ws, Some("10.0.0.7:9000".parse().unwrap()));
        assert!(tls.contains(&"10.0.0.7:9000".parse().unwrap()));
    }

    #[test]
    fn an_unknown_scheme_is_refused_with_its_text() {
        let error = hubs(&[format!("{ID}@quic://10.0.0.7:9000")]).unwrap_err();
        assert!(
            matches!(&error, Error::UnknownHubScheme(scheme) if scheme == "quic://10.0.0.7:9000"),
            "{error}"
        );
    }

    #[test]
    fn a_ticket_names_one_address() {
        let error = hubs(&[format!("{ID}@10.0.0.7:9000,10.0.0.8:9000")]).unwrap_err();
        assert!(
            matches!(&error, Error::HubAddressCount { count: 2, .. }),
            "{error}"
        );
        let error = hubs(&[ID.to_owned()]).unwrap_err();
        assert!(
            matches!(&error, Error::HubAddressCount { count: 0, .. }),
            "{error}"
        );
    }

    #[test]
    fn an_address_that_is_not_ip_port_is_refused() {
        let error = hubs(&[format!("{ID}@ws://not-an-address")]).unwrap_err();
        assert!(
            matches!(&error, Error::HubAddress(addr) if addr == "ws://not-an-address"),
            "{error}"
        );
    }
}
