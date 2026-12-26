----------------------------- MODULE LocalOnlyCollections -----------------------------
\* The story. One node has a collection that is either local-only or replicable.
\* Gossip, replicator push, document sync, branchable sync, and CAR serving may
\* all try to send it. Pushes, CARs, and block sync may all arrive from peers.
\* A replicator may name collections explicitly or ask for every collection.
\*
\* A local-only collection must send no outbound bytes, store no inbound bytes,
\* reject an explicit replicator selection, and be skipped by an all-collection
\* replicator. A replicable collection keeps the prior behavior.
\*
\* The node may also deactivate the collection. That takes it out of the
\* in-memory catalog, while its definition and heads stay stored.
\* Peers can still ask for them, so a check that finds nothing in memory must
\* read the stored definition before it answers.
\*
\* Rust: crates/database/p2p/src/sync/coordinator/broadcast.rs
\* SyncCoordinator::broadcast_local_update_with_creator and
\* SyncCoordinator::admit_replicator_push; crates/database/p2p/src/sync/coordinator/
\* event_handler/doc_sync.rs SyncCoordinator::handle_doc_sync_request;
\* event_handler/branchable_sync.rs SyncCoordinator::handle_branchable_sync_request;
\* receive_gate.rs SyncCoordinator::gate_arrival and gate_fetched;
\* crates/database/p2p/src/sync/coordinator/event_handler/block_sync.rs
\* SyncCoordinator::handle_block_sync_block_received;
\* crates/database/p2p/src/sync/coordinator/event_handler/car.rs
\* SyncCoordinator::filter_car_response_blocks;
\* crates/surfaces/p2p-adapter/src/read_gate.rs BlockClassifier::classify;
\* crates/surfaces/p2p-adapter/src/transport_doc_pusher.rs
\* DbTransportDocPusher::list_collections, DbTransportDocPusher::validate_branchable_collection;
\* crates/surfaces/p2p-adapter/src/pinc.rs PincP2PAdapter::sync_documents and
\* PincP2PAdapter::sync_branchable_collection;
\* crates/database/db/src/chunk/follow.rs current_chunk_ids (docsync_followers);
\* crates/database/db/src/collection/ops/lookup.rs DB::is_local_collection and
\* DB::is_local_root (KnownLocal);
\* crates/surfaces/p2p-adapter/src/collection_policy.rs
\* DbCollectionReplicationPolicy::is_local_collection.
EXTENDS Naturals, FiniteSets

\* Each bug removes one guard from one path. Its RED config must violate the
\* invariant named beside it. "none" keeps every guard. A path name in an
\* outbound set violates INV_LocalNeverSent; a path name in an inbound set
\* violates INV_LocalNeverStored. "cache_only" stops every check at the
\* in-memory catalog, so a deactivated local collection looks replicable.
CONSTANT Bug

\* Every outbound lane named by the change. DocSync and BranchableSync are
\* replies, so their omitted guards would expose local bytes even though the
\* request arrived from a peer. docsync_followers is the list of chunk document
\* IDs a DocSync reply names beside the heads.
OutPaths == {"gossip_out", "push_out", "docsync_reply", "docsync_followers", "branchable_reply", "docsync_request", "branchable_request", "car_out"}
\* Every inbound lane that stores bytes.
InPaths == {"gossip_in", "push_in", "car_in", "blocksync_in"}

\* local: whether this collection is local-only.
\* active: whether the in-memory catalog holds the collection.
\* outSent: outbound paths that have sent bytes.
\* inStored: inbound paths whose bytes were stored.
\* explicitRequested: whether a replicator naming one collection was requested.
\* allRequested: whether an all-collection replicator was requested.
\* explicitRejected: whether the explicit request was refused.
\* selectedByAll: whether the all-collection request selected this collection.
VARIABLES local, active, outSent, inStored, explicitRequested, allRequested,
          explicitRejected, selectedByAll

\* Every variable, for UNCHANGED.
vars == <<local, active, outSent, inStored, explicitRequested, allRequested,
          explicitRejected, selectedByAll>>

\* The world chooses whether the collection is local. It starts active, with
\* nothing sent, stored, or selected.
Init ==
  /\ local \in BOOLEAN
  /\ active = TRUE
  /\ outSent = {}
  /\ inStored = {}
  /\ explicitRequested = FALSE
  /\ allRequested = FALSE
  /\ explicitRejected = FALSE
  /\ selectedByAll = FALSE

\* What a lane's check answers. The catalog in memory answers for an active
\* collection; the stored definition answers for a deactivated one. The
\* cache_only bug never reads the stored definition.
KnownLocal == local /\ (active \/ Bug # "cache_only")

\* The operator deactivates the collection. Its stored bytes stay.
Deactivate ==
  /\ active
  /\ active' = FALSE
  /\ UNCHANGED <<local, outSent, inStored, explicitRequested, allRequested,
                 explicitRejected, selectedByAll>>

\* One outbound lane tries to send the collection. The check keeps a local
\* collection off every lane; the outbound bug removes that check.
AttemptOut(path) ==
  /\ path \in OutPaths
  /\ path \notin outSent
  /\ IF KnownLocal /\ Bug # path
     THEN outSent' = outSent
     ELSE outSent' = outSent \cup {path}
  /\ UNCHANGED <<local, active, inStored, explicitRequested, allRequested,
                 explicitRejected, selectedByAll>>

\* One inbound lane tries to store bytes. The check rejects a local collection
\* before storage; the inbound bug removes that check.
AttemptIn(path) ==
  /\ path \in InPaths
  /\ path \notin inStored
  /\ IF KnownLocal /\ Bug # path
     THEN inStored' = inStored
     ELSE inStored' = inStored \cup {path}
  /\ UNCHANGED <<local, active, outSent, explicitRequested, allRequested,
                 explicitRejected, selectedByAll>>

\* A replicator explicitly names this collection. A local-only collection is
\* rejected; the explicit bug lets it through.
RequestExplicit ==
  /\ ~explicitRequested
  /\ explicitRequested' = TRUE
  /\ IF local /\ Bug # "explicit"
     THEN explicitRejected' = TRUE
     ELSE explicitRejected' = FALSE
  /\ UNCHANGED <<local, active, outSent, inStored, allRequested, selectedByAll>>

\* An all-collection replicator asks for everything. It skips a local-only
\* collection; the all bug selects it.
RequestAll ==
  /\ ~allRequested
  /\ allRequested' = TRUE
  /\ IF local /\ Bug # "all"
     THEN selectedByAll' = FALSE
     ELSE selectedByAll' = TRUE
  /\ UNCHANGED <<local, active, outSent, inStored, explicitRequested, explicitRejected>>

\* Every step a node or peer can take.
Next ==
  \/ (\E path \in OutPaths : AttemptOut(path))
  \/ (\E path \in InPaths : AttemptIn(path))
  \/ RequestExplicit
  \/ RequestAll
  \/ Deactivate

\* A local-only collection has sent nothing on any outbound lane.
INV_LocalNeverSent == local => outSent = {}

\* A local-only collection has stored nothing from any inbound lane.
INV_LocalNeverStored == local => inStored = {}

\* An explicit local-only replicator selection is refused.
INV_ExplicitLocalRejected == local /\ explicitRequested => explicitRejected

\* An all-collection replicator skips local-only collections.
INV_AllSkipsLocal == local /\ allRequested => ~selectedByAll

\* Explore every interleaving.
Spec == Init /\ [][Next]_vars
=========================================================================================
