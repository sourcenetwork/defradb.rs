------------------------ MODULE PendingReplicatorRevocation ------------------------
\* A queued push may wait for admission or be replayed after a deferral.
\* Its mutation transaction reads the durable peer grant. Removal changes that
\* same key. Regolith validates the read at commit, so a removal that wins
\* forces a fresh attempt; a commit that wins keeps its durable outcome.
\* Rust: crates/database/db/src/merge/merge_handler/replicator_grant.rs
\* check_replicator_grant; crates/database/db/src/merge/merge_handler/grant_input.rs
\* prepare_grant_fallback, answer_grant_input; crates/surfaces/p2p-adapter/src/pinc_peer/peer.rs
\* PincPeer::assemble; crates/database/p2p/src/sync/coordinator/access.rs is_registered_replicator.
\* Admission: crates/database/p2p/src/sync/coordinator/event_handler/pushlog.rs handle_two_stream_request.
\* Queue: crates/database/p2p/src/sync/replication/handlers.rs handle_block_received, process_merge_batch.
\* Redrive: crates/database/db/src/merge/merge_handler/dispatch.rs redrive_deferred, which reaches
\* check_replicator_grant again in its fresh transaction.
EXTENDS Naturals
\* Stale keeps ingress trust; Unvalidated rechecks but omits commit validation.
CONSTANTS Mode
\* The phase tracks one root; generation changes once when its grant is removed.
VARIABLES phase, registered, generation, observed, trust, bad, restored, queuedTrust, prepared, lost, remoteInside
\* Every variable belongs to one mutation attempt or its durable result.
vars == <<phase, registered, generation, observed, trust, bad, restored, queuedTrust, prepared, lost, remoteInside>>
\* The root starts with a grant and no mutation attempt.
Init == /\ phase = "new" /\ registered = TRUE /\ generation = 0
        /\ observed = 0 /\ trust = FALSE /\ bad = FALSE
        /\ restored = FALSE /\ queuedTrust = FALSE /\ prepared = FALSE
        /\ lost = FALSE /\ remoteInside = FALSE
\* Each field stays in the finite domain the implementation uses here.
TypeOK == /\ phase \in {"new", "queued", "need", "read", "parked", "done"}
          /\ registered \in BOOLEAN /\ generation \in {0, 1}
          /\ observed \in {0, 1} /\ trust \in BOOLEAN /\ bad \in BOOLEAN
          /\ restored \in BOOLEAN /\ queuedTrust \in BOOLEAN /\ prepared \in BOOLEAN
          /\ lost \in BOOLEAN /\ remoteInside \in BOOLEAN
\* Receipt queues the root before a worker owns its transaction.
Queue == /\ phase = "new" /\ (restored \/ Mode = "EarlyRestore")
         /\ phase' = "queued" /\ queuedTrust' = restored
         /\ UNCHANGED <<registered, generation, observed, trust, bad, restored, prepared, lost, remoteInside>>
\* A durable grant removal can interleave with admission or the attempt.
Revoke == /\ registered /\ registered' = FALSE /\ generation' = 1
          /\ UNCHANGED <<phase, observed, trust, bad, restored, queuedTrust, prepared, lost, remoteInside>>
\* The transaction reads the grant key, not a saved receiving-side boolean.
EffectiveTrust == IF Mode = "Stale" THEN queuedTrust ELSE queuedTrust /\ registered
\* A current grant needs no remote fallback. Missing fallback ends the attempt.
Read == /\ phase = "queued"
        /\ phase' = (IF ~EffectiveTrust /\ ~prepared /\ Mode # "InsideInput" THEN "need" ELSE "read")
        /\ observed' = generation
        /\ trust' = EffectiveTrust
        /\ lost' = (lost \/ (registered /\ ~queuedTrust))
        /\ remoteInside' = (remoteInside \/ (Mode = "InsideInput" /\ ~prepared /\ ~EffectiveTrust))
        /\ UNCHANGED <<registered, generation, bad, restored, queuedTrust, prepared>>
\* Regolith commits only if the deciding read still describes the current key.
Commit == /\ phase = "read"
          /\ (Mode # "Recheck" \/ observed = generation)
          /\ phase' = (IF trust THEN "done" ELSE "parked")
          /\ bad' = (bad \/ (trust /\ ~registered))
          /\ UNCHANGED <<registered, generation, observed, trust, restored, queuedTrust, prepared, lost, remoteInside>>
\* Regolith owns the retry after a conflicting grant change.
Retry == /\ phase = "read" /\ Mode = "Recheck" /\ observed # generation
         /\ phase' = "queued"
         /\ UNCHANGED <<registered, generation, observed, trust, bad, restored, queuedTrust, prepared, lost, remoteInside>>
\* A deferred root must enter a fresh transaction when it is replayed.
Redrive == /\ phase = "parked" /\ phase' = "queued"
           /\ UNCHANGED <<registered, generation, observed, trust, bad, restored, queuedTrust, prepared, lost, remoteInside>>
\* Startup publishes durable grants before any receiving loop starts.
Restore == /\ ~restored /\ restored' = TRUE
           /\ UNCHANGED <<phase, registered, generation, observed, trust, bad, queuedTrust, prepared, lost, remoteInside>>
\* A missing remote answer ends the attempt before the answer is fetched.
Prepare == /\ phase = "need" /\ ~prepared /\ prepared' = TRUE /\ phase' = "queued"
           /\ UNCHANGED <<registered, generation, observed, trust, bad, restored, queuedTrust, lost, remoteInside>>
\* collection.rs process_collection_delta_merge must receive the linked document's request.
\* A broken collection walk parks the link instead of asking for its missing answer.
Swallow == /\ Mode = "Swallow" /\ phase = "need"
           /\ phase' = "parked" \* The caller no longer knows which answer to fetch.
           /\ UNCHANGED <<registered, generation, observed, trust, bad, restored, queuedTrust, prepared, lost, remoteInside>>
\* These are all interleavings between the peer and the merge transaction.
Next == Restore \/ Prepare \/ Queue \/ Revoke \/ Read \/ Commit \/ Retry \/ Redrive \/ Swallow
\* Waiting for admission or a remote input changes no durable state.
Spec == Init /\ [][Next]_vars
\* No durable commit uses a grant removed before that commit.
INV_NoRevokedBypass == ~bad
\* A durable grant is not lost because the receiving registry was not restored.
INV_RetainedGrant == ~lost
\* No attempt fetches a remote fallback while it holds its mutation snapshot.
INV_InputBeforeAttempt == ~remoteInside
\* A parked document has an actual fallback decision, not an unanswered request.
INV_FallbackAnswered == phase = "parked" => prepared
=============================================================================
