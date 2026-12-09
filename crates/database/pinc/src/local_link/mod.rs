//! Local links: byte channels to nearby devices, such as Bluetooth LE L2CAP
//! channels on a phone, that an embedder's radio opens and the node runs
//! pinc over as one more path to a peer.
//!
//! The embedder implements [`LinkHost`] and reports to [`LocalLinks`]; the
//! node keeps the table of links ([`table`]), proves each link's peer
//! ([`proof`]), frames datagrams ([`frame`]), names each link with an address
//! pinc hands back to the host ([`addr`]), and routes pinc's packets
//! ([`io`]). Modeled in `proofs/tla/ProximityLinkTable.tla` and, for the
//! handshake, `proofs/tla/ProximityLinkHandshake.tla`; the framing,
//! addresses and tie-break are proved in `proofs/lean/ProximityLink.lean`.

mod addr;
pub(crate) mod bridge;
mod frame;
mod host;
pub(crate) mod io;
#[cfg(any(test, feature = "testing"))]
pub mod memory;
mod proof;
mod table;

pub use addr::LinkAddr;
pub use host::{
    DeviceToken, HostSend, LinkConfig, LinkHost, LinkId, LinkPort, LinkRequest, LocalLinks,
    Received,
};
