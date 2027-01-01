//! The mux ALPN, its stream tags, what each carries, and the urgency its
//! streams are sent at.
//!
//! Every reply goes back on its request's own stream, so there are no reply
//! tags. pinc reads and writes the tag frame itself (`open_bi_tagged`,
//! `accept_bi_tagged`), at most [`pinc::MAX_TAG`] bytes.

use pinc_crypto::IdentityAlg;

/// The largest payload one topic message carries: pinc's default, and
/// gossipsub's too. A publish over it fails with `GossipTooLarge`, and the
/// KMS splits a key batch whose reply would be larger.
pub const MAX_TOPIC_MESSAGE: usize = 64 * 1024;

/// pinc's longest topic name, from `pinc_broadcast::consts::MAX_TOPIC`.
pub const MAX_TOPIC_NAME: usize = 255;

/// A direct topic message carries a topic name and the payload in one CBOR
/// envelope. The fixed allowance covers the map and byte-string headers.
pub const DIRECT_TOPIC_ENVELOPE_ALLOWANCE: usize = 32;
/// The largest topic envelope admitted on a direct stream.
pub const MAX_DIRECT_TOPIC_MESSAGE: usize =
    MAX_TOPIC_MESSAGE + MAX_TOPIC_NAME + DIRECT_TOPIC_ENVELOPE_ALLOWANCE;

/// The one ALPN every Defra protocol is multiplexed over.
pub const ALPN_MUX: &[u8] = b"/defra-pinc/mux/0.1";

pub const STREAM_IDENTITY: &[u8] = b"/defra-pinc/identity/0.1";
pub const STREAM_MANAGE: &[u8] = b"/defra-pinc/manage/0.1";
pub const STREAM_MANAGE_QUERY: &[u8] = b"/defra-pinc/manage-query/0.1";
pub const STREAM_PUSHLOG: &[u8] = b"/defra-pinc/pushlog/0.1";
pub const STREAM_TWOSTREAM: &[u8] = b"/defra-pinc/twostream/0.1";
pub const STREAM_SE: &[u8] = b"/defra-pinc/se/0.1";
pub const STREAM_RECORD: &[u8] = b"/defra-pinc/record/0.1";
/// The records of a node's other peers, which the receiver dials.
pub const STREAM_PEERS: &[u8] = b"/defra-pinc/peers/0.1";
pub const STREAM_DOCSYNC: &[u8] = b"/defra-pinc/docsync/0.1";
pub const STREAM_BRANCHABLE: &[u8] = b"/defra-pinc/branchable/0.1";
pub const STREAM_SE_QUERY: &[u8] = b"/defra-pinc/se-query/0.1";
pub const STREAM_CAR: &[u8] = b"/defra-pinc/car/0.1";
/// A topic message carried directly between two peers with no hub.
pub const STREAM_GOSSIP: &[u8] = b"/defra-pinc/gossip/0.1";
/// A peer asks for part of the pieces of a large Blob value.
pub const STREAM_PIECES: &[u8] = b"/defra-pinc/pieces/0.1";

/// The general message limit, as on the other transports.
pub const MAX_MESSAGE_SIZE: usize = 16 * 1024 * 1024;
/// The largest CAR reply a requester reads.
pub const MAX_CAR_SIZE: usize = 64 * 1024 * 1024;
/// The largest management message.
pub const MAX_MANAGE_MSG_SIZE: usize = 4 * 1024 * 1024;
/// An identity request or reply is a peer ID or a token.
pub(super) const MAX_IDENTITY_MSG_SIZE: usize = 64 * 1024;
/// The fixed part of pinc's signed-record wire format, before the identity key
/// and signature: magic, publisher and home node ids, sequence, reachability,
/// address count, the most addresses, the hint length, and the most hints.
const RECORD_HEADER_LEN: usize = 8 + 2 * 33 + 8 + 2 + 8 * 19 + 1 + pinc::MAX_HINTS;

/// The largest signed record this node accepts, sized for its hybrid identity.
const fn max_record_msg_size(alg: IdentityAlg) -> usize {
    RECORD_HEADER_LEN + alg.public_key_len() + alg.signature_len()
}

/// A signed pinc node record.
pub(crate) const MAX_RECORD_MSG_SIZE: usize = max_record_msg_size(IdentityAlg::Hybrid);
const _: () = assert!(MAX_RECORD_MSG_SIZE > 4 * 1024);
/// The records one peer exchange carries, at most.
pub const MAX_SHARED_PEERS: usize = 16;
const MAX_PEERS_MSG_SIZE: usize = MAX_SHARED_PEERS * 2 * MAX_RECORD_MSG_SIZE;

/// How urgent a service's traffic is, highest first. Each priority has its
/// own inbound byte budget, so a slow bulk transfer cannot starve an ack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// Identity, management and acks.
    Control,
    /// Pushes of new writes.
    Replication,
    /// Document, branchable and searchable-encryption sync, node records.
    Sync,
    /// CAR block transfers.
    Bulk,
}

impl Priority {
    pub const ALL: [Priority; 4] = [
        Priority::Control,
        Priority::Replication,
        Priority::Sync,
        Priority::Bulk,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    /// pinc stream urgency: a lower number is sent first on a connection, so a
    /// control message overtakes a CAR reply already queued.
    pub const fn urgency(self) -> u8 {
        match self {
            Priority::Control => 0,
            Priority::Replication => 2,
            Priority::Sync => 4,
            Priority::Bulk => 7,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Priority::Control => "control",
            Priority::Replication => "replication",
            Priority::Sync => "sync",
            Priority::Bulk => "bulk",
        }
    }
}

/// One stream tag and the rules for reading its request.
#[derive(Debug)]
pub struct Service {
    pub tag: &'static [u8],
    pub priority: Priority,
    /// The largest request body accepted on this tag, and the largest reply
    /// read back on its stream (a CAR reply excepted).
    pub max_message: usize,
}

const fn service(tag: &'static [u8], priority: Priority, max_message: usize) -> Service {
    Service {
        tag,
        priority,
        max_message,
    }
}

/// Every stream tag this node accepts.
pub const SERVICES: &[Service] = &[
    service(STREAM_IDENTITY, Priority::Control, MAX_IDENTITY_MSG_SIZE),
    service(STREAM_MANAGE, Priority::Control, MAX_MANAGE_MSG_SIZE),
    service(STREAM_MANAGE_QUERY, Priority::Control, MAX_MANAGE_MSG_SIZE),
    service(STREAM_PUSHLOG, Priority::Replication, MAX_MESSAGE_SIZE),
    service(STREAM_TWOSTREAM, Priority::Replication, MAX_MESSAGE_SIZE),
    service(STREAM_SE, Priority::Replication, MAX_MESSAGE_SIZE),
    service(STREAM_RECORD, Priority::Sync, MAX_RECORD_MSG_SIZE),
    service(STREAM_PEERS, Priority::Sync, MAX_PEERS_MSG_SIZE),
    service(STREAM_DOCSYNC, Priority::Sync, MAX_MESSAGE_SIZE),
    service(STREAM_BRANCHABLE, Priority::Sync, MAX_MESSAGE_SIZE),
    service(STREAM_SE_QUERY, Priority::Sync, MAX_MESSAGE_SIZE),
    // A CAR request is small, but its reply on the same stream is a block transfer.
    service(STREAM_CAR, Priority::Bulk, MAX_MESSAGE_SIZE),
    service(
        STREAM_GOSSIP,
        Priority::Replication,
        MAX_DIRECT_TOPIC_MESSAGE,
    ),
];

/// The service a stream tag names, if this node offers it.
pub fn lookup(tag: &[u8]) -> Option<&'static Service> {
    SERVICES.iter().find(|service| service.tag == tag)
}

/// The urgency streams of `tag` are sent at, both the request and its reply.
pub fn urgency_of(tag: &[u8]) -> u8 {
    lookup(tag).map_or(pinc::DEFAULT_URGENCY, |service| service.priority.urgency())
}

#[cfg(test)]
mod tests {
    use pinc_crypto::IdentityAlg;
    use rapidhash::HashSetExt;

    use super::*;

    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    #[test]
    fn the_record_limits_are_sized_for_the_hybrid_identity() {
        use pinc_connect::record::{self, RecordFields, MAX_ADDRS, MAX_RECORD_LEN};
        use pinc_crypto::Keypair;
        use std::net::{Ipv6Addr, SocketAddr};

        let key = Keypair::from_seed(IdentityAlg::Hybrid, &[7; 64]).unwrap();
        let addresses = [SocketAddr::from((Ipv6Addr::LOCALHOST, u16::MAX)); MAX_ADDRS];
        let hints = [255; pinc::MAX_HINTS];
        let fields = RecordFields {
            home: key.node_id(),
            seq: u64::MAX,
            reach: record::Reach::Public,
            addrs: &addresses,
            hints: &hints,
        };
        let mut encoded = vec![0; MAX_RECORD_LEN];
        let length = record::sign(&key, &fields, &mut encoded).unwrap();
        assert_eq!(length, MAX_RECORD_MSG_SIZE);
        assert_eq!(lookup(STREAM_RECORD).unwrap().max_message, length);
        assert!(length > 4 * 1024);
    }

    #[test]
    fn every_tag_fits_a_pinc_tag_frame() {
        for service in SERVICES {
            assert!(
                !service.tag.is_empty() && service.tag.len() <= pinc::MAX_TAG,
                "tag {:?} does not fit a stream tag frame",
                String::from_utf8_lossy(service.tag)
            );
        }
    }

    #[test]
    fn tags_are_distinct() {
        let mut seen = rapidhash::RapidHashSet::new();
        for service in SERVICES {
            assert!(seen.insert(service.tag));
        }
    }

    #[test]
    fn control_is_sent_before_replication_before_sync_before_bulk() {
        let order = Priority::ALL.map(Priority::urgency);
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
        assert!(urgency_of(STREAM_MANAGE) < urgency_of(STREAM_CAR));
    }

    #[test]
    fn an_unknown_tag_keeps_the_default_urgency() {
        assert_eq!(urgency_of(b"/nope"), pinc::DEFAULT_URGENCY);
    }
}
