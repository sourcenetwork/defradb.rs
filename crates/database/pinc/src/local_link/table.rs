//! The node's table of local links: which discovered devices get one, the
//! limit, the identity each proves, and the address each is known by.
//!
//! Pure state on the endpoint thread; the bridge feeds it the host's events
//! and carries out what it answers. Modeled in
//! `proofs/tla/ProximityLinkTable.tla`, whose actions name the methods here.

use pinc::NodeId;
use std::collections::VecDeque;

use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};

use super::addr::LinkAddr;
use super::host::{DeviceToken, LinkId, LinkRequest, Opening};

/// Who opened a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Dir {
    Out,
    In,
}

/// A link the table holds.
#[derive(Debug)]
pub(super) struct Entry {
    pub device: DeviceToken,
    pub dir: Dir,
    pub addr: LinkAddr,
    /// For a link this node asked for, the node it asked for: what its
    /// device advertised then, kept after the device is lost.
    pub hint: Option<NodeId>,
    /// The node its identity proof named; `None` until then.
    pub peer: Option<NodeId>,
}

#[derive(Debug)]
struct Device {
    hint: NodeId,
    /// Shut for a lie (proving another node than it advertised, or sending
    /// this node's own hello back) until it is lost, whatever it advertises
    /// in the meantime.
    blocked: bool,
}

/// What a finished identity proof means for its link.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Proved {
    /// The link is ready to `peer`.
    Ready,
    /// The link is ready, and the older link to the same peer closes.
    ReadyOver(LinkId),
    /// The link closes: another link to the same peer is kept.
    Rival,
    /// The link closes and its device is shut: it proved another node than
    /// it advertised.
    Liar,
    /// The link closes: the node does not admit the peer.
    Refused,
}

/// Whether the node admits a peer, as its allowlist and revocations say.
pub(super) trait Admits: Fn(&NodeId) -> bool {}

impl<F> Admits for F where F: Fn(&NodeId) -> bool {}

/// Proven peers whose home address the table keeps, at most.
pub(super) const HOMES: usize = 64;

/// Whether a node keeps the link it opened itself over one its peer opened:
/// it does when its own ID is the lower, byte by byte. Two different nodes
/// agree on which link stays (`keep_agrees` in
/// `proofs/lean/ProximityLink.lean`).
pub(super) fn keeps_own_link(me: &NodeId, peer: &NodeId) -> bool {
    me.bytes < peer.bytes
}

pub(super) struct LinkTable {
    me: NodeId,
    max: usize,
    devices: RapidHashMap<DeviceToken, Device>,
    /// Each open request's device and the node it was asked for.
    requests: RapidHashMap<LinkRequest, (DeviceToken, NodeId)>,
    links: RapidHashMap<LinkId, Entry>,
    by_addr: RapidHashMap<LinkAddr, LinkId>,
    /// Each slot's next generation; a slot is free when no link holds it.
    generations: RapidHashMap<u16, u16>,
    free_slots: Vec<u16>,
    /// Each proven peer's home: the address its ready link has, kept for its
    /// next link once it closes, so the pinc connection that reaches the
    /// peer there goes on over whichever link carries it now.
    homes: RapidHashMap<NodeId, LinkAddr>,
    /// The peers with a home, oldest first.
    home_order: VecDeque<NodeId>,
    /// The slots homes hold, which no other link takes.
    home_slots: RapidHashSet<u16>,
    next_slot: u16,
    next_request: u64,
    dirty: bool,
}

impl LinkTable {
    pub fn new(me: NodeId, max: usize) -> Self {
        Self {
            me,
            max,
            devices: RapidHashMap::new(),
            requests: RapidHashMap::new(),
            links: RapidHashMap::new(),
            by_addr: RapidHashMap::new(),
            generations: RapidHashMap::new(),
            free_slots: Vec::new(),
            homes: RapidHashMap::new(),
            home_order: VecDeque::new(),
            home_slots: RapidHashSet::new(),
            next_slot: 0,
            next_request: 1,
            dirty: false,
        }
    }

    fn live(&self) -> usize {
        self.requests.len() + self.links.len()
    }

    fn room(&self) -> bool {
        self.live() < self.max
    }

    fn link_to_peer(&self, peer: &NodeId) -> bool {
        self.requests.values().any(|(_, hint)| hint == peer)
            || self
                .links
                .values()
                .any(|entry| entry.peer.as_ref() == Some(peer) || entry.hint.as_ref() == Some(peer))
    }

    fn link_to_device(&self, device: DeviceToken) -> bool {
        self.requests.values().any(|(d, _)| *d == device)
            || self.links.values().any(|entry| entry.device == device)
    }

    /// The model's `Discover` and, for a device already in range,
    /// `Readvertise`: `device` advertises `hint`. A shut device stays shut:
    /// a new claim is no reason to dial a device that already lied.
    pub fn discovered(&mut self, device: DeviceToken, hint: NodeId) {
        self.devices
            .entry(device)
            .and_modify(|known| known.hint = hint)
            .or_insert(Device {
                hint,
                blocked: false,
            });
        self.dirty = true;
    }

    /// The model's `Lose`: `device` is gone, and a lie it told is forgotten.
    pub fn lost(&mut self, device: DeviceToken) {
        self.devices.remove(&device);
    }

    /// The model's `Open` and `Settle`: the links to ask the host for, to
    /// candidates `admit` accepts, while there is room. Nothing when no
    /// discovery or close happened since the last look.
    pub fn pump<A>(&mut self, admit: A) -> Vec<(LinkRequest, DeviceToken)>
    where
        A: Admits,
    {
        if !self.dirty {
            return Vec::new();
        }
        let mut candidates: Vec<(DeviceToken, NodeId)> = self
            .devices
            .iter()
            .filter(|(_, device)| !device.blocked && admit(&device.hint))
            .map(|(token, device)| (*token, device.hint))
            .collect();
        candidates.sort_by_key(|(token, _)| *token);
        let mut asked = Vec::new();
        for (device, hint) in candidates {
            if !self.room() {
                break;
            }
            if self.link_to_peer(&hint) || self.link_to_device(device) {
                continue;
            }
            let request = LinkRequest(self.next_request);
            self.next_request += 1;
            self.requests.insert(request, (device, hint));
            asked.push((request, device));
        }
        self.dirty = false;
        asked
    }

    fn take_slot(&mut self) -> LinkAddr {
        let slot = self.free_slots.pop().unwrap_or_else(|| loop {
            let slot = self.next_slot;
            self.next_slot = self.next_slot.wrapping_add(1);
            if !self.home_slots.contains(&slot) && !self.by_addr.keys().any(|a| a.slot == slot) {
                break slot;
            }
        });
        let generation = self.generations.entry(slot).or_insert(0);
        let addr = LinkAddr {
            slot,
            generation: *generation,
        };
        *generation = generation.wrapping_add(1);
        addr
    }

    /// The model's `HostOpened` and `Inbound`: the host's channel is up. The
    /// link's address, or `None` when the table refuses it: an inbound link
    /// past the limit, a request it does not know, or a link it holds
    /// already. The last is a host reusing a handle it reported closed
    /// before the endpoint took that close: the request it answered is
    /// released all the same, so it holds no place.
    pub fn opened(&mut self, opening: Opening, link: LinkId) -> Option<LinkAddr> {
        if self.links.contains_key(&link) {
            if let Opening::Asked(request) = opening {
                self.open_failed(request);
            }
            return None;
        }
        let (device, dir, hint) = match opening {
            Opening::Asked(request) => {
                let (device, hint) = self.requests.remove(&request)?;
                (device, Dir::Out, Some(hint))
            }
            Opening::Accepted(device) => {
                if !self.room() {
                    return None;
                }
                (device, Dir::In, None)
            }
        };
        let addr = self.take_slot();
        self.by_addr.insert(addr, link);
        self.links.insert(
            link,
            Entry {
                device,
                dir,
                addr,
                hint,
                peer: None,
            },
        );
        Some(addr)
    }

    /// The model's `HostFail`: the host could not open the channel.
    pub fn open_failed(&mut self, request: LinkRequest) {
        if self.requests.remove(&request).is_some() {
            self.dirty = true;
        }
    }

    /// The model's `Prove` for a lie, at the other side's hello: whether
    /// `link` may go on with a hello naming `node`. A hello naming this node
    /// is its own sent back; on a link this node asked for, a hello naming
    /// another node than it asked for is a lie. Either way the link's device
    /// is shut until it is lost, so the node does not dial it again and
    /// again, and the link closes before this node signs anything on it.
    pub fn claimed(&mut self, link: LinkId, node: &NodeId) -> bool {
        let Some(entry) = self.links.get(&link) else {
            return false;
        };
        let lied = *node == self.me || entry.hint.is_some_and(|hint| hint != *node);
        if lied {
            self.shut(entry.device);
        }
        !lied
    }

    /// `device` lied: it is shut until it is lost. A device already lost
    /// was forgotten, lie and all.
    fn shut(&mut self, device: DeviceToken) {
        if let Some(device) = self.devices.get_mut(&device) {
            device.blocked = true;
        }
    }

    /// Whether `device` is shut for a lie.
    #[cfg(test)]
    pub fn blocked(&self, device: DeviceToken) -> bool {
        self.devices.get(&device).is_some_and(|d| d.blocked)
    }

    /// The model's `Prove`: `link`'s identity proof named `peer`; `admit`
    /// says whether the node admits it.
    pub fn proved<A>(&mut self, link: LinkId, peer: NodeId, admit: A) -> Proved
    where
        A: Admits,
    {
        let Some(entry) = self.links.get(&link) else {
            return Proved::Refused;
        };
        let (device, dir) = (entry.device, entry.dir);
        if peer == self.me || entry.hint.is_some_and(|hint| hint != peer) {
            self.shut(device);
            return Proved::Liar;
        }
        if !admit(&peer) {
            return Proved::Refused;
        }
        let rival = self
            .links
            .iter()
            .find(|(id, other)| **id != link && other.peer == Some(peer))
            .map(|(id, other)| (*id, other.dir));
        let outcome = match rival {
            None => Proved::Ready,
            Some((rival, rival_dir)) => {
                // The link the lower node ID opened is kept; of two links
                // one node opened, the older.
                let keep_new = match (dir, rival_dir) {
                    (Dir::Out, Dir::In) => keeps_own_link(&self.me, &peer),
                    (Dir::In, Dir::Out) => keeps_own_link(&peer, &self.me),
                    _ => false,
                };
                if keep_new {
                    Proved::ReadyOver(rival)
                } else {
                    Proved::Rival
                }
            }
        };
        if matches!(outcome, Proved::Ready | Proved::ReadyOver(_)) {
            self.go_home(link, peer);
            if let Some(entry) = self.links.get_mut(&link) {
                entry.peer = Some(peer);
            }
        }
        outcome
    }

    /// `link`, now ready to `peer`, takes `peer`'s home address, which pinc
    /// may already reach the peer at; a peer with none makes `link`'s its
    /// home. The link it replaces, if any, is about to close: it takes
    /// `link`'s address, which nothing was told of, and is no longer ready.
    fn go_home(&mut self, link: LinkId, peer: NodeId) {
        let Some(own) = self.links.get(&link).map(|entry| entry.addr) else {
            return;
        };
        let Some(&home) = self.homes.get(&peer) else {
            self.homes.insert(peer, own);
            self.home_order.push_back(peer);
            self.home_slots.insert(own.slot);
            self.evict_homes();
            return;
        };
        if home == own {
            return;
        }
        match self.by_addr.get(&home).copied() {
            Some(holder) => {
                if let Some(entry) = self.links.get_mut(&holder) {
                    entry.addr = own;
                    entry.peer = None;
                }
                self.by_addr.insert(own, holder);
            }
            None => {
                self.by_addr.remove(&own);
                self.free_slots.push(own.slot);
            }
        }
        if let Some(entry) = self.links.get_mut(&link) {
            entry.addr = home;
        }
        self.by_addr.insert(home, link);
    }

    /// Past [`HOMES`], the oldest homes no link holds are given up: their
    /// slots are free again, under a new generation when next taken.
    fn evict_homes(&mut self) {
        let mut kept = VecDeque::new();
        while self.homes.len() > HOMES {
            let Some(peer) = self.home_order.pop_front() else {
                break;
            };
            let Some(&home) = self.homes.get(&peer) else {
                continue;
            };
            if self.by_addr.contains_key(&home) {
                kept.push_back(peer);
                continue;
            }
            self.homes.remove(&peer);
            self.home_slots.remove(&home.slot);
            self.free_slots.push(home.slot);
        }
        while let Some(peer) = kept.pop_back() {
            self.home_order.push_front(peer);
        }
    }

    /// The model's `RadioDrop` and every close: the link leaves the table,
    /// its slot is free again, and the table looks at its candidates again.
    pub fn closed(&mut self, link: LinkId) -> Option<Entry> {
        let entry = self.links.remove(&link)?;
        self.by_addr.remove(&entry.addr);
        if !self.home_slots.contains(&entry.addr.slot) {
            self.free_slots.push(entry.addr.slot);
        }
        self.dirty = true;
        Some(entry)
    }

    /// The model's `Route`: the ready link with address `addr`.
    pub fn route(&self, addr: &LinkAddr) -> Option<LinkId> {
        let link = self.by_addr.get(addr)?;
        self.links
            .get(link)
            .is_some_and(|entry| entry.peer.is_some())
            .then_some(*link)
    }

    pub fn entry(&self, link: LinkId) -> Option<&Entry> {
        self.links.get(&link)
    }

    /// The address of the ready link to `peer`.
    pub fn ready_addr(&self, peer: &NodeId) -> Option<LinkAddr> {
        self.links
            .values()
            .find(|entry| entry.peer.as_ref() == Some(peer))
            .map(|entry| entry.addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(byte: u8) -> NodeId {
        NodeId {
            alg: pinc_crypto::IdentityAlg::Ed25519,
            bytes: [byte; 32],
        }
    }

    fn admit_all(_: &NodeId) -> bool {
        true
    }

    #[test]
    fn the_table_asks_only_for_admitted_nodes_within_its_limit() {
        let mut table = LinkTable::new(node(2), 1);
        table.discovered(DeviceToken(1), node(1));
        table.discovered(DeviceToken(2), node(3));
        table.discovered(DeviceToken(3), node(4));
        let asked = table.pump(|peer| *peer != node(1));
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, DeviceToken(2));
        assert!(table.pump(admit_all).is_empty(), "nothing new to look at");
    }

    #[test]
    fn a_waiting_device_is_asked_for_once_a_link_closes() {
        let mut table = LinkTable::new(node(2), 1);
        table.discovered(DeviceToken(1), node(1));
        table.discovered(DeviceToken(2), node(3));
        let (request, device) = table.pump(admit_all)[0];
        assert_eq!(device, DeviceToken(1));
        table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        assert!(table.pump(admit_all).is_empty());
        table.lost(DeviceToken(1));
        table.closed(LinkId(1));
        let asked = table.pump(admit_all);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, DeviceToken(2));
    }

    #[test]
    fn two_devices_of_one_node_get_one_link() {
        let mut table = LinkTable::new(node(2), 4);
        table.discovered(DeviceToken(1), node(1));
        table.discovered(DeviceToken(2), node(1));
        assert_eq!(table.pump(admit_all).len(), 1);
    }

    #[test]
    fn an_inbound_link_past_the_limit_is_refused() {
        let mut table = LinkTable::new(node(2), 1);
        assert!(table
            .opened(Opening::Accepted(DeviceToken(1)), LinkId(1))
            .is_some());
        assert!(table
            .opened(Opening::Accepted(DeviceToken(2)), LinkId(2))
            .is_none());
    }

    #[test]
    fn a_request_answered_with_a_handle_the_table_holds_is_released() {
        let mut table = LinkTable::new(node(2), 2);
        table.discovered(DeviceToken(1), node(1));
        table.discovered(DeviceToken(2), node(3));
        let asked = table.pump(admit_all);
        let (first, second) = (asked[0].0, asked[1].0);
        table.opened(Opening::Asked(first), LinkId(1)).unwrap();
        assert!(table.opened(Opening::Asked(second), LinkId(1)).is_none());
        assert_eq!(
            table.entry(LinkId(1)).map(|entry| entry.device),
            Some(DeviceToken(1)),
            "the link the table holds goes on"
        );
        let asked = table.pump(admit_all);
        assert_eq!(
            asked.iter().map(|(_, device)| *device).collect::<Vec<_>>(),
            vec![DeviceToken(2)],
            "the released request's device is asked for again"
        );
    }

    #[test]
    fn a_link_that_proves_this_node_is_never_ready_and_its_device_is_shut() {
        let mut table = LinkTable::new(node(2), 2);
        table.discovered(DeviceToken(1), node(1));
        let (request, _) = table.pump(admit_all)[0];
        table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        assert_eq!(table.proved(LinkId(1), node(2), admit_all), Proved::Liar);
        assert!(table.ready_addr(&node(2)).is_none());
        table.closed(LinkId(1));
        assert!(
            table.pump(admit_all).is_empty(),
            "a reflecting device is not asked for again"
        );
    }

    #[test]
    fn a_hello_naming_this_node_or_another_than_asked_for_shuts_the_device() {
        let mut table = LinkTable::new(node(2), 4);
        table.discovered(DeviceToken(1), node(1));
        let (request, _) = table.pump(admit_all)[0];
        table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        assert!(table.claimed(LinkId(1), &node(1)), "the node asked for");
        assert!(!table.blocked(DeviceToken(1)));
        assert!(!table.claimed(LinkId(1), &node(3)), "another node");
        assert!(table.blocked(DeviceToken(1)));

        table
            .opened(Opening::Accepted(DeviceToken(5)), LinkId(2))
            .unwrap();
        table.discovered(DeviceToken(5), node(4));
        assert!(
            table.claimed(LinkId(2), &node(3)),
            "an inbound link names anyone"
        );
        assert!(!table.claimed(LinkId(2), &node(2)), "but never this node");
        assert!(table.blocked(DeviceToken(5)));
    }

    #[test]
    fn a_shut_device_stays_shut_whatever_it_advertises_until_lost() {
        let mut table = LinkTable::new(node(2), 2);
        table.discovered(DeviceToken(1), node(1));
        let (request, _) = table.pump(admit_all)[0];
        table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        assert!(!table.claimed(LinkId(1), &node(3)));
        table.closed(LinkId(1));
        for hint in [node(3), node(4), node(1)] {
            table.discovered(DeviceToken(1), hint);
            assert!(table.blocked(DeviceToken(1)));
            assert!(
                table.pump(admit_all).is_empty(),
                "a new claim does not reopen a shut device"
            );
        }
        table.lost(DeviceToken(1));
        table.discovered(DeviceToken(1), node(3));
        assert_eq!(table.pump(admit_all).len(), 1, "lost, it is forgiven");
    }

    #[test]
    fn a_lie_told_after_the_device_is_lost_still_closes_the_link() {
        let mut table = LinkTable::new(node(2), 2);
        table.discovered(DeviceToken(1), node(1));
        let (request, _) = table.pump(admit_all)[0];
        table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        table.lost(DeviceToken(1));
        assert!(!table.claimed(LinkId(1), &node(3)));
        assert_eq!(table.proved(LinkId(1), node(3), admit_all), Proved::Liar);
        table.closed(LinkId(1));
        table.discovered(DeviceToken(1), node(1));
        assert!(
            !table.blocked(DeviceToken(1)),
            "a lost device was forgotten, lie and all"
        );
        assert_eq!(table.pump(admit_all).len(), 1);
    }

    #[test]
    fn a_link_asked_for_counts_for_its_node_after_the_device_is_lost() {
        let mut table = LinkTable::new(node(2), 4);
        table.discovered(DeviceToken(1), node(1));
        let (request, _) = table.pump(admit_all)[0];
        table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        table.lost(DeviceToken(1));
        table.discovered(DeviceToken(2), node(1));
        assert!(
            table.pump(admit_all).is_empty(),
            "no second link to the node the open one was asked for"
        );
    }

    #[test]
    fn a_device_that_proves_another_node_is_shut_until_lost() {
        let mut table = LinkTable::new(node(2), 2);
        table.discovered(DeviceToken(1), node(1));
        let (request, _) = table.pump(admit_all)[0];
        table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        assert_eq!(table.proved(LinkId(1), node(3), admit_all), Proved::Liar);
        table.closed(LinkId(1));
        assert!(
            table.pump(admit_all).is_empty(),
            "the liar is not asked for again"
        );
        table.lost(DeviceToken(1));
        table.discovered(DeviceToken(1), node(1));
        assert_eq!(
            table.pump(admit_all).len(),
            1,
            "back in range, it is tried again"
        );
    }

    #[test]
    fn of_two_links_between_two_nodes_the_lower_ids_link_is_kept() {
        for (me, peer, own_kept) in [(2, 3, true), (2, 1, false)] {
            let mut table = LinkTable::new(node(me), 4);
            table.discovered(DeviceToken(1), node(peer));
            let (request, _) = table.pump(admit_all)[0];
            table.opened(Opening::Asked(request), LinkId(1)).unwrap();
            table
                .opened(Opening::Accepted(DeviceToken(9)), LinkId(2))
                .unwrap();
            assert_eq!(
                table.proved(LinkId(1), node(peer), admit_all),
                Proved::Ready
            );
            let second = table.proved(LinkId(2), node(peer), admit_all);
            if own_kept {
                assert_eq!(second, Proved::Rival);
            } else {
                assert_eq!(second, Proved::ReadyOver(LinkId(1)));
            }
            assert_eq!(keeps_own_link(&node(me), &node(peer)), own_kept);
        }
    }

    #[test]
    fn a_kept_link_takes_over_the_address_of_the_link_it_replaces() {
        let mut table = LinkTable::new(node(2), 4);
        table.discovered(DeviceToken(1), node(1));
        let (request, _) = table.pump(admit_all)[0];
        let first = table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        let second = table
            .opened(Opening::Accepted(DeviceToken(9)), LinkId(2))
            .unwrap();
        assert_eq!(table.proved(LinkId(1), node(1), admit_all), Proved::Ready);
        assert_eq!(table.route(&first), Some(LinkId(1)));
        assert_eq!(
            table.proved(LinkId(2), node(1), admit_all),
            Proved::ReadyOver(LinkId(1))
        );
        assert_eq!(
            table.route(&first),
            Some(LinkId(2)),
            "pinc's address goes on"
        );
        assert_eq!(table.route(&second), None, "the rival is not ready");
        assert_eq!(table.ready_addr(&node(1)), Some(first));
        let closed = table.closed(LinkId(1)).unwrap();
        assert_eq!(closed.peer, None, "closing the rival takes no peer away");
        assert_eq!(table.route(&first), Some(LinkId(2)));
    }

    #[test]
    fn a_peers_next_link_comes_back_at_its_home_address() {
        let mut table = LinkTable::new(node(2), 4);
        table.discovered(DeviceToken(1), node(3));
        let (request, _) = table.pump(admit_all)[0];
        let home = table.opened(Opening::Asked(request), LinkId(1)).unwrap();
        assert_eq!(table.proved(LinkId(1), node(3), admit_all), Proved::Ready);
        table.closed(LinkId(1)).unwrap();
        assert_eq!(table.route(&home), None, "no link carries it while away");
        let other = table
            .opened(Opening::Accepted(DeviceToken(5)), LinkId(2))
            .unwrap();
        assert_ne!(other.slot, home.slot, "a home's slot goes to no one else");
        table
            .opened(Opening::Accepted(DeviceToken(1)), LinkId(3))
            .unwrap();
        assert_eq!(table.proved(LinkId(3), node(3), admit_all), Proved::Ready);
        assert_eq!(table.route(&home), Some(LinkId(3)));
        assert_eq!(table.ready_addr(&node(3)), Some(home));
    }

    #[test]
    fn a_slot_no_home_holds_gets_a_new_generation_and_old_packets_find_no_link() {
        let mut table = LinkTable::new(node(2), 1);
        let first = table
            .opened(Opening::Accepted(DeviceToken(1)), LinkId(1))
            .unwrap();
        table.closed(LinkId(1));
        let second = table
            .opened(Opening::Accepted(DeviceToken(2)), LinkId(2))
            .unwrap();
        assert_eq!(first.slot, second.slot);
        assert_ne!(first.generation, second.generation);
        assert_eq!(table.proved(LinkId(2), node(3), admit_all), Proved::Ready);
        assert_eq!(table.route(&first), None);
        assert_eq!(table.route(&second), Some(LinkId(2)));
    }

    #[test]
    fn a_link_routes_only_once_proved() {
        let mut table = LinkTable::new(node(2), 1);
        let addr = table
            .opened(Opening::Accepted(DeviceToken(1)), LinkId(1))
            .unwrap();
        assert_eq!(table.route(&addr), None);
        assert_eq!(table.proved(LinkId(1), node(1), |_| false), Proved::Refused);
        assert_eq!(table.route(&addr), None);
    }
}
