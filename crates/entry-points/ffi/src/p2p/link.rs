//! Local links for a host whose radio opens byte channels to nearby devices,
//! such as Bluetooth LE L2CAP channels on a phone (`defra.proximity`).
//!
//! The host gives the node its radio as four callbacks in
//! `NodeInitOptions` (`link_host_open`, `_send`, `_close`, `_resume`) and
//! reports what the radio does with the `defra_link_*` calls below. Every
//! call in either direction returns at once: the node calls the host on its
//! network thread, which never waits on the host, and the calls below only
//! queue an event for that thread. They take no identity: a link is the
//! host's own radio, below node access control, and what crosses it is
//! admitted by pinc as any connection is.
//!
//! The host names each link with a handle of its own, never reused, and
//! reports it with `defra_link_open_succeeded` or `defra_link_accepted` once the
//! link's channel can take bytes: the node may send on it before that call
//! returns, and never names a handle it was not given.

use std::ffi::{c_char, c_int};

use crate::state::NODES;
use crate::target::go_string;
use crate::types::NodeInitOptions;

#[cfg(feature = "p2p")]
pub(crate) use with_p2p::{Links, Setup};
#[cfg(not(feature = "p2p"))]
pub(crate) use without_p2p::{Links, Setup};

/// `defra_link_received`'s answer: the node took the bytes.
pub const DEFRA_LINK_RECEIVED_TAKEN: c_int = 0;
/// `defra_link_received`'s answer: the node has no room. Keep the bytes and
/// stop reading the link until `link_host_resume` names it.
pub const DEFRA_LINK_RECEIVED_FULL: c_int = 1;
/// `defra_link_received`'s answer: the node has no such link, or no links.
pub const DEFRA_LINK_RECEIVED_UNKNOWN: c_int = 2;

/// Ask the host to open a channel to `device`, a token the host gave in
/// `defra_link_discovered`; it answers later with `defra_link_open_succeeded`
/// naming `request`, or `defra_link_open_failed`.
pub type DefraLinkOpenCallback = unsafe extern "C" fn(context: usize, request: u64, device: u64);
/// Queue `len` bytes on `link`; answers 1 when queued, 0 when not (the
/// link's queue is full, or the link is gone): bytes not queued are dropped,
/// as a full UDP buffer drops a datagram.
pub type DefraLinkSendCallback =
    unsafe extern "C" fn(context: usize, link: u64, bytes: *const u8, len: usize) -> c_int;
/// Close `link`; the host then reports it with `defra_link_closed`.
pub type DefraLinkCloseCallback = unsafe extern "C" fn(context: usize, link: u64);
/// The node has room again for what `link` receives.
pub type DefraLinkResumeCallback = unsafe extern "C" fn(context: usize, link: u64);

/// The link host's callbacks, and the node's links, in a build with P2P.
#[cfg(feature = "p2p")]
mod with_p2p {
    use std::ffi::c_int;
    use std::sync::Arc;

    use defra_node::defra_pinc::{
        DeviceToken, LinkConfig, LinkHost, LinkId, LinkRequest, LocalLinks, Received,
    };

    use super::{
        DefraLinkCloseCallback, DefraLinkOpenCallback, DefraLinkResumeCallback,
        DefraLinkSendCallback, DEFRA_LINK_RECEIVED_FULL, DEFRA_LINK_RECEIVED_TAKEN,
        DEFRA_LINK_RECEIVED_UNKNOWN,
    };
    use crate::types::NodeInitOptions;

    /// What the node starts its links with: the handle its host reports to,
    /// and the configuration naming the host.
    pub(crate) struct Setup {
        links: Links,
        config: LinkConfig,
    }

    impl Setup {
        /// `builder` with the links, and the handle the host reports to.
        pub(crate) fn install(
            self,
            builder: defra_node::NodeBuilder,
        ) -> (defra_node::NodeBuilder, Links) {
            (builder.with_local_links(self.config), self.links)
        }
    }

    /// The handle the host's radio reports to.
    #[derive(Clone)]
    pub(crate) struct Links(LocalLinks);

    impl Links {
        pub(crate) fn discovered(&self, device: u64, peer_id: &str) {
            self.0.discovered(DeviceToken(device), peer_id);
        }

        pub(crate) fn lost(&self, device: u64) {
            self.0.lost(DeviceToken(device));
        }

        pub(crate) fn opened(&self, request: u64, link: u64) -> bool {
            self.0.opened(LinkRequest(request), LinkId(link))
        }

        pub(crate) fn accepted(&self, device: u64, link: u64) -> bool {
            self.0.accepted(DeviceToken(device), LinkId(link))
        }

        pub(crate) fn open_failed(&self, request: u64) {
            self.0.open_failed(LinkRequest(request));
        }

        pub(crate) fn received(&self, link: u64, bytes: &[u8]) -> c_int {
            match self.0.received(LinkId(link), bytes) {
                Received::Taken => DEFRA_LINK_RECEIVED_TAKEN,
                Received::Full => DEFRA_LINK_RECEIVED_FULL,
                Received::Unknown => DEFRA_LINK_RECEIVED_UNKNOWN,
            }
        }

        pub(crate) fn closed(&self, link: u64) {
            self.0.closed(LinkId(link));
        }
    }

    struct CallbackHost {
        open: DefraLinkOpenCallback,
        send: DefraLinkSendCallback,
        close: DefraLinkCloseCallback,
        resume: DefraLinkResumeCallback,
        context: usize,
    }

    impl LinkHost for CallbackHost {
        fn open(&self, request: LinkRequest, device: DeviceToken) {
            // SAFETY: the host promised thread-safe callbacks that return at
            // once and stay valid until `defra_node_close`.
            unsafe { (self.open)(self.context, request.0, device.0) }
        }

        fn send(&self, link: LinkId, bytes: &[u8]) -> bool {
            // SAFETY: as in `open`; `bytes` lives until the callback returns.
            unsafe { (self.send)(self.context, link.0, bytes.as_ptr(), bytes.len()) != 0 }
        }

        fn close(&self, link: LinkId) {
            // SAFETY: as in `open`.
            unsafe { (self.close)(self.context, link.0) }
        }

        fn resume(&self, link: LinkId) {
            // SAFETY: as in `open`.
            unsafe { (self.resume)(self.context, link.0) }
        }
    }

    /// The node's local links, when `options` names a link host. All four
    /// callbacks are set together, or none.
    pub(crate) fn from_options(options: &NodeInitOptions) -> Result<Option<Setup>, String> {
        let host = match (
            options.link_host_open,
            options.link_host_send,
            options.link_host_close,
            options.link_host_resume,
        ) {
            (None, None, None, None) => return Ok(None),
            (Some(open), Some(send), Some(close), Some(resume)) => CallbackHost {
                open,
                send,
                close,
                resume,
                context: options.link_host_context,
            },
            _ => {
                return Err("set link_host_open, link_host_send, link_host_close and \
                     link_host_resume together, or none of them"
                    .to_string())
            }
        };
        let (links, port) = LocalLinks::new();
        let mut config = LinkConfig::new(Arc::new(host), port);
        if options.max_links != 0 {
            config.max_links = usize::try_from(options.max_links).map_err(|_| {
                format!(
                    "invalid configuration: max_links must be 1 to {}, got {}",
                    LinkConfig::MAX_LINKS,
                    options.max_links
                )
            })?;
        }
        Ok(Some(Setup {
            links: Links(links),
            config,
        }))
    }
}

/// A build without P2P has no links: a link host is refused, and every
/// `defra_link_*` call answers as for a node without links.
#[cfg(not(feature = "p2p"))]
mod without_p2p {
    use std::ffi::c_int;

    use crate::types::NodeInitOptions;

    /// Never made: a build without P2P starts no links.
    pub(crate) enum Setup {}

    impl Setup {
        pub(crate) fn install(
            self,
            _builder: defra_node::NodeBuilder,
        ) -> (defra_node::NodeBuilder, Links) {
            match self {}
        }
    }

    /// Never made: a build without P2P has no links.
    #[derive(Clone)]
    pub(crate) enum Links {}

    impl Links {
        pub(crate) fn discovered(&self, _device: u64, _peer_id: &str) {
            match *self {}
        }

        pub(crate) fn lost(&self, _device: u64) {
            match *self {}
        }

        pub(crate) fn opened(&self, _request: u64, _link: u64) -> bool {
            match *self {}
        }

        pub(crate) fn accepted(&self, _device: u64, _link: u64) -> bool {
            match *self {}
        }

        pub(crate) fn open_failed(&self, _request: u64) {
            match *self {}
        }

        pub(crate) fn received(&self, _link: u64, _bytes: &[u8]) -> c_int {
            match *self {}
        }

        pub(crate) fn closed(&self, _link: u64) {
            match *self {}
        }
    }

    /// A link host needs P2P, which this build leaves out.
    pub(crate) fn from_options(options: &NodeInitOptions) -> Result<Option<Setup>, String> {
        let any = options.link_host_open.is_some()
            || options.link_host_send.is_some()
            || options.link_host_close.is_some()
            || options.link_host_resume.is_some();
        match any {
            true => Err(
                "this build does not include P2P, which local links need; rebuild \
                 with the p2p feature, or leave the link host unset"
                    .to_string(),
            ),
            false => Ok(None),
        }
    }
}

/// The node's local links, when `options` names a link host.
pub(crate) fn from_options(options: &NodeInitOptions) -> Result<Option<Setup>, String> {
    #[cfg(feature = "p2p")]
    return with_p2p::from_options(options);
    #[cfg(not(feature = "p2p"))]
    return without_p2p::from_options(options);
}

/// The links handle of node `node_ptr`, when it has one.
fn links(node_ptr: usize) -> Option<Links> {
    NODES.get(node_ptr, |state| state.links.clone()).flatten()
}

/// A device is in range and advertises `peer_id`, the node ID it runs.
/// `device` is the host's own token for it, which the node names it by.
/// Report every sighting: the node keeps each device's latest report, and
/// ignores one whose `peer_id` is not a peer ID, or that names no node with
/// links. Report each device (`defra_link_discovered`, `defra_link_lost`)
/// one call at a time, in the order the radio learned them: different
/// devices may be reported from different threads at once, one device's
/// reports may not overlap.
///
/// # Safety
///
/// `peer_id` must be null or a valid null-terminated string.
#[no_mangle]
pub unsafe extern "C" fn defra_link_discovered(
    node_ptr: usize,
    device: u64,
    peer_id: *const c_char,
) {
    let peer_id = go_string(peer_id);
    if let Some(links) = links(node_ptr) {
        links.discovered(device, &peer_id);
    }
}

/// `device` is out of range. The node never misses a loss, even one a newer
/// sighting follows before it looks. Report it for every device reported
/// discovered once it goes out of range: the node keeps each device it was
/// told of until then. Never at once with another report of the same
/// device, as for `defra_link_discovered`.
#[no_mangle]
pub extern "C" fn defra_link_lost(node_ptr: usize, device: u64) {
    if let Some(links) = links(node_ptr) {
        links.lost(device);
    }
}

/// The channel the node asked for with `request` is up, and the host names
/// it `link`, a handle it never used before. Call this once the channel can
/// take bytes: `link_host_send` may name `link` before this returns.
/// Answers 1 when the node took the link, 0 when it did not (it has no room,
/// `link` names a link already open, or no such node): close the channel and
/// report nothing more about it.
#[no_mangle]
pub extern "C" fn defra_link_open_succeeded(node_ptr: usize, request: u64, link: u64) -> c_int {
    links(node_ptr).is_some_and(|links| links.opened(request, link)) as c_int
}

/// `device` opened a channel to this node, and the host names it `link`, a
/// handle it never used before. As for `defra_link_open_succeeded`: call this once
/// the channel can take bytes, and close the channel when it answers 0.
#[no_mangle]
pub extern "C" fn defra_link_accepted(node_ptr: usize, device: u64, link: u64) -> c_int {
    links(node_ptr).is_some_and(|links| links.accepted(device, link)) as c_int
}

/// The channel the node asked for with `request` could not be opened.
#[no_mangle]
pub extern "C" fn defra_link_open_failed(node_ptr: usize, request: u64) {
    if let Some(links) = links(node_ptr) {
        links.open_failed(request);
    }
}

/// `link` received `len` bytes; answers a `DEFRA_LINK_RECEIVED_*` value.
/// The node copies the bytes before it returns. Report bytes only once the
/// call that opened `link` (`defra_link_open_succeeded` or
/// `defra_link_accepted`) returned 1: hold what arrives before then and
/// report it after, in order, since the far end may send the moment its own
/// node takes the link.
///
/// # Safety
///
/// `bytes` must point to `len` readable bytes, or be null with `len` 0.
#[no_mangle]
pub unsafe extern "C" fn defra_link_received(
    node_ptr: usize,
    link: u64,
    bytes: *const u8,
    len: usize,
) -> c_int {
    let Some(links) = links(node_ptr) else {
        return DEFRA_LINK_RECEIVED_UNKNOWN;
    };
    let bytes = match (bytes.is_null(), len) {
        (_, 0) => &[][..],
        (true, _) => return DEFRA_LINK_RECEIVED_UNKNOWN,
        // SAFETY: the caller promised `len` readable bytes at `bytes`.
        (false, len) => unsafe { std::slice::from_raw_parts(bytes, len) },
    };
    links.received(link, bytes)
}

/// `link` closed, whoever closed it. Report every link the node took
/// exactly once; a second report is ignored. Report it only once the call
/// that reported the link open has returned 1: hold a close that comes
/// while that call is still running until it returns, then report it (or,
/// when it returned 0, report nothing). From then on the close may be
/// reported at once, and the node takes it even if it has not looked at the
/// link yet.
#[no_mangle]
pub extern "C" fn defra_link_closed(node_ptr: usize, link: u64) {
    if let Some(links) = links(node_ptr) {
        links.closed(link);
    }
}
