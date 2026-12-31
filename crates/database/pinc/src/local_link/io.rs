//! The endpoint's I/O: its UDP sockets, and its local links beside them.
//!
//! pinc sends to and receives from addresses. A link address goes to the
//! link the table routes it to, framed; any other address goes to the
//! sockets, the listening one or the spare a dead flow moved to. A datagram
//! for a link that is not ready, or whose host queue is full, is dropped, as
//! a full UDP buffer drops one; pinc resends.

use std::cell::RefCell;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use futures::FutureExt;
use nuclei::sync::local::mpsc;

use super::addr::LinkAddr;
use super::frame::encode_frame;
use super::host::LinkHost;
use super::proof::Message;
use super::table::LinkTable;
use crate::udp_ports::UdpPorts;

/// Datagrams received on links and not yet taken by pinc, at most.
pub(super) const DATAGRAM_QUEUE: usize = 512;

/// The link half of the I/O, shared with the bridge on the same thread.
pub(crate) struct LinkIo {
    pub(super) table: RefCell<LinkTable>,
    pub(super) host: Arc<dyn LinkHost>,
    pub(super) datagrams: RefCell<mpsc::Receiver<(Vec<u8>, SocketAddr)>>,
    pub(super) v6: bool,
}

impl LinkIo {
    /// Frame `datagram` and give it to `addr`'s ready link.
    fn send(&self, datagram: &[u8], addr: LinkAddr) {
        let Some(link) = self.table.borrow().route(&addr) else {
            return;
        };
        let Ok(framed) = encode_frame(&Message::Datagram(datagram).body()) else {
            return;
        };
        // A full or gone link drops the datagram; pinc resends.
        let _queued = self.host.send(link, &framed);
    }

    /// The next datagram a ready link received, and the link's address.
    async fn next(&self) -> (Vec<u8>, SocketAddr) {
        // Borrowed only while polled: nothing else holds the receiver.
        let next = std::future::poll_fn(|cx| self.datagrams.borrow_mut().poll_recv(cx)).await;
        match next {
            Some(datagram) => datagram,
            // The bridge is gone: links carry nothing more.
            None => std::future::pending().await,
        }
    }
}

/// The endpoint's I/O.
pub(crate) struct RoutedIo {
    pub(crate) ports: Rc<UdpPorts>,
    pub(crate) links: Option<Rc<LinkIo>>,
}

impl pinc::Io for RoutedIo {
    async fn recv(&self, buf: &mut [u8]) -> std::io::Result<(usize, SocketAddr, usize)> {
        let Some(links) = &self.links else {
            let (n, from) = self.ports.recv(buf).await?;
            return Ok((n, from, n));
        };
        // A pending socket read loses nothing when dropped, so whichever
        // source is ready first wins.
        loop {
            let (datagram, from) = {
                let link = links.next().fuse();
                let sockets = self.ports.recv(&mut *buf).fuse();
                futures::pin_mut!(link, sockets);
                futures::select_biased! {
                    received = sockets => {
                        let (n, from) = received?;
                        return Ok((n, from, n));
                    }
                    datagram = link => datagram,
                }
            };
            if let Some(target) = buf.get_mut(..datagram.len()) {
                target.copy_from_slice(&datagram);
                return Ok((datagram.len(), from, datagram.len()));
            }
        }
    }

    async fn send(&self, buf: &[u8], to: SocketAddr, segment: usize) -> std::io::Result<usize> {
        // One datagram per call: pinc is built with no segmentation offload,
        // so a transmit is one datagram of `segment` bytes.
        let mut sent = 0;
        if let Some(addr) = LinkAddr::from_socket(to) {
            for datagram in buf.chunks(segment.max(1)) {
                if let Some(links) = &self.links {
                    links.send(datagram, addr);
                }
                sent += 1;
            }
            return Ok(sent);
        }
        for datagram in buf.chunks(segment.max(1)) {
            self.ports.send(datagram, to).await?;
            sent += 1;
        }
        Ok(sent)
    }

    async fn sleep(&self, at: Instant) {
        nuclei::time::sleep_until_precise(at).await;
    }
}
