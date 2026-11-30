use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "p2p, db, defra-core, defra-p2p-adapter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Local-only collections are checked at every outbound lane and before
        // every inbound store. Explicit replicator selection fails; an empty
        // selection, meaning all collections, skips local-only collections.
        family: "Local-only collections",
        name: "INV_LocalNeverSent / INV_LocalNeverStored / INV_ExplicitLocalRejected / INV_AllSkipsLocal",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/broadcast.rs SyncCoordinator::broadcast_local_update_with_creator; crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::gate_arrival; crates/database/p2p/src/sync/coordinator/event_handler/block_sync.rs SyncCoordinator::handle_block_sync_block_received; crates/database/p2p/src/bitswap/read_gate.rs BlockClassifier::classify; crates/surfaces/p2p-adapter/src/transport_doc_pusher.rs DbTransportDocPusher::list_collections",
        model_ref: "MC_LocalOnlyCollections_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // The wire flag is omitted for replicable collections and present as
        // true for local-only collections, with decoding preserving the bit.
        family: "Local-only collections",
        name: "local_roundtrip / replicable_omits_field / local_writes_true / local_changes_wire",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/block_delta.rs CollectionDefinitionDeltaPayload::with_local; crates/foundation/defra-core/src/ipld/to_ipld.rs TryFrom<&CollectionDefinitionDeltaPayload> for Ipld; crates/foundation/defra-core/src/ipld/from_ipld.rs parse_flag",
        model_ref: "LocalOnlyCollections.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
