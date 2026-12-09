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
        anchor: "crates/database/p2p/src/sync/coordinator/broadcast.rs SyncCoordinator::broadcast_local_update_with_creator; crates/database/p2p/src/sync/coordinator/receive_gate.rs SyncCoordinator::gate_arrival and gate_fetched; crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs SyncCoordinator::handle_doc_sync_request; crates/database/p2p/src/sync/coordinator/event_handler/branchable_sync.rs SyncCoordinator::handle_branchable_sync_request; crates/database/p2p/src/sync/coordinator/event_handler/car.rs SyncCoordinator::filter_car_response_blocks; crates/database/p2p/src/sync/coordinator/event_handler/block_sync.rs SyncCoordinator::handle_block_sync_block_received; crates/surfaces/p2p-adapter/src/lib.rs reject_explicit_local_collections; crates/surfaces/p2p-adapter/src/pinc.rs PincP2PAdapter::sync_documents, PincP2PAdapter::sync_branchable_collection; crates/database/db/src/merge/push_docs.rs selected; crates/surfaces/p2p-adapter/src/read_gate.rs DbBlockClassifier::classify; crates/surfaces/p2p-adapter/src/transport_doc_pusher.rs DbTransportDocPusher::list_collections and validate_branchable_collection",
        model_ref: "MC_LocalOnlyCollections_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/db/tests/merge/receive_gate.rs the_gate_refuses_local_only_collections_without_a_filter, the_gate_refuses_a_local_head_even_with_an_unknown_collection_id",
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
