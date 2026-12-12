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
\* PincP2PAdapter::sync_branchable_collection.
EXTENDS Naturals, FiniteSets

\* Each bug removes one guard from one path. Its RED config must violate the
\* invariant named beside it. "none" keeps every guard. A path name in an
\* outbound set violates INV_LocalNeverSent; a path name in an inbound set
\* violates INV_LocalNeverStored.
CONSTANT Bug

\* Every outbound lane named by the change. DocSync and BranchableSync are
\* replies, so their omitted guards would expose local bytes even though the
\* request arrived from a peer.
OutPaths == {"gossip_out", "push_out", "docsync_reply", "branchable_reply", "docsync_request", "branchable_request", "car_out"}
\* Every inbound lane that stores bytes.
InPaths == {"gossip_in", "push_in", "car_in", "blocksync_in"}

\* local: whether this collection is local-only.
\* outSent: outbound paths that have sent bytes.
\* inStored: inbound paths whose bytes were stored.
\* explicitRequested: whether a replicator naming one collection was requested.
\* allRequested: whether an all-collection replicator was requested.
\* explicitRejected: whether the explicit request was refused.
\* selectedByAll: whether the all-collection request selected this collection.
VARIABLES local, outSent, inStored, explicitRequested, allRequested,
          explicitRejected, selectedByAll

\* Every variable, for UNCHANGED.
vars == <<local, outSent, inStored, explicitRequested, allRequested,
          explicitRejected, selectedByAll>>

\* The world chooses whether the collection is local and starts with nothing
\* sent, stored, or selected.
Init ==
  /\ local \in BOOLEAN
  /\ outSent = {}
  /\ inStored = {}
  /\ explicitRequested = FALSE
  /\ allRequested = FALSE
  /\ explicitRejected = FALSE
  /\ selectedByAll = FALSE

\* One outbound lane tries to send the collection. The check keeps a local
\* collection off every lane; the outbound bug removes that check.
AttemptOut(path) ==
  /\ path \in OutPaths
  /\ path \notin outSent
  /\ IF local /\ Bug # path
     THEN outSent' = outSent
     ELSE outSent' = outSent \cup {path}
  /\ UNCHANGED <<local, inStored, explicitRequested, allRequested,
                 explicitRejected, selectedByAll>>

\* One inbound lane tries to store bytes. The check rejects a local collection
\* before storage; the inbound bug removes that check.
AttemptIn(path) ==
  /\ path \in InPaths
  /\ path \notin inStored
  /\ IF local /\ Bug # path
     THEN inStored' = inStored
     ELSE inStored' = inStored \cup {path}
  /\ UNCHANGED <<local, outSent, explicitRequested, allRequested,
                 explicitRejected, selectedByAll>>

\* A replicator explicitly names this collection. A local-only collection is
\* rejected; the explicit bug lets it through.
RequestExplicit ==
  /\ ~explicitRequested
  /\ explicitRequested' = TRUE
  /\ IF local /\ Bug # "explicit"
     THEN explicitRejected' = TRUE
     ELSE explicitRejected' = FALSE
  /\ UNCHANGED <<local, outSent, inStored, allRequested, selectedByAll>>

\* An all-collection replicator asks for everything. It skips a local-only
\* collection; the all bug selects it.
RequestAll ==
  /\ ~allRequested
  /\ allRequested' = TRUE
  /\ IF local /\ Bug # "all"
     THEN selectedByAll' = FALSE
     ELSE selectedByAll' = TRUE
  /\ UNCHANGED <<local, outSent, inStored, explicitRequested, explicitRejected>>

\* Every step a node or peer can take.
Next ==
  \/ (\E path \in OutPaths : AttemptOut(path))
  \/ (\E path \in InPaths : AttemptIn(path))
  \/ RequestExplicit
  \/ RequestAll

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
