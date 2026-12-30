\* The story, in plain words.
\*
\* A node receives two documents ("a" and "b") whose DAGs share one block.
\* Only one block store write may own a block at a time:
\*   * Acquire: an idle root starts storing the shared block and owns it;
\*   * Park: the other root sees the block is owned elsewhere, so it cannot
\*     store it now. It is parked: recorded in the pending table with its
\*     storage blocker, or left unrecorded (the old bug);
\*   * Drop: the pending table, or that peer's share of it, is full, so the
\*     park is refused: nothing is written, the reason is logged and counted,
\*     and a root that had no record is dropped. A later push or the sweep of
\*     the durable records brings such a root back; that is not modelled;
\*   * PushLog: a push for a root that is already parked arrives; the root's
\*     registration is made durable, unless the code mistakes the parked
\*     placeholder for a registration the pusher already made;
\*   * Release: the owner finishes storing and releases the block; it wakes
\*     the parked roots that have a record, unless that wake is broken;
\*   * AttemptEnd: an attempt that was refused for storage ends later and
\*     re-arms its retry clock, unless the refusal kept the wake;
\*   * Restart: the node restarts; the pending table is rebuilt from the
\*     durable registrations, so a parked root with only a memory placeholder
\*     is forgotten and its obligation is dropped;
\*   * Retry: a woken parked root retries and is stored.
\* A parked root ends by being stored (Release then Retry), by a restart
\* forgetting a root whose placeholder was never made durable, or - only for a
\* root with no record at all - by a refused park dropping it.
\*
\* On the periodic clock: the real node also runs a retry clock (2 s in
\* production, `run_pending_dag_retry_clock`) and a failed attempt sets a
\* backoff of some seconds. The model leaves that clock out on purpose,
\* because the requirement is that the release itself wakes the root. So the
\* bug runs below (noWake, attemptEndOverwritesWake) show a root that is not
\* retried until the clock comes round, not one that sleeps forever: the real
\* node is late, it is not stuck.
\*
\* What must never happen:
\*   - a root is parked (blocked by another root's storage) without a record
\*     in the pending table - INV_NoParkedRootWithoutRecord;
\*   - a pushed root's registration is replaced by a placeholder, or never
\*     made durable - INV_PushedRootStaysRegistered;
\*   - once parked, a root stays parked past the release - EveryParkedRootIsStoredOrDropped:
\*     every parked root eventually is stored, or dropped by a restart. The
\*     model has no retry clock on purpose, so a root whose wake is broken is
\*     not retried here; in the real node the 2 s clock fetches it late.
\*
\* Rust owners: crates/database/p2p/src/sync/manager/process/pending_dag.rs
\* SyncManager::defer_pending_dag_for_storage (park, drop, wake list),
\* SyncManager::due_pending_dag_retries and
\* SyncManager::clear_released_storage_blockers (the release wake); crates/
\* database/p2p/src/sync/coordinator/event_handler/car.rs
\* handle_car_fetch_response_inner (the StorageContended call); crates/
\* database/p2p/src/sync/manager/process/pushlog.rs (the PushLog covered
\* check); crates/database/p2p/src/sync/coordinator/dag_fetcher.rs (the
\* clock-owned attempt end that returns contended). Not modelled: the 2 s
\* `run_pending_dag_retry_clock`, the failure backoff, and the repush or
\* durable-record sweep that brings back a dropped root.
------------------------- MODULE ParkedDagWake -------------------------
CONSTANT Bug \* "none" in GREEN; RED plants one bug by naming it here.
Roots == {"a", "b"} \* The two roots; "a" is registered first, "b" arrives second.
VARIABLES phase, record, durable, pushed, awake, owned \* The whole state of the model.
vars == <<phase, record, durable, pushed, awake, owned>> \* The tuple stuttering is checked on.

\* Initially both roots are idle, only "a" was pushed and has a durable
\* registration, nobody owns the shared block, and nothing is awake.
Init == /\ phase = [r \in Roots |-> "idle"] \* Every root starts idle.
        /\ record = [r \in Roots |-> IF r = "a" THEN "registration" ELSE "none"] \* In memory, "a" has a registration and "b" nothing.
        /\ durable = [r \in Roots |-> r = "a"] \* Only "a" has a durable registration in the pending store.
        /\ pushed = [r \in Roots |-> r = "a"] \* Only "a" has been pushed to this node.
        /\ awake = [r \in Roots |-> FALSE] \* Nothing is woken yet.
        /\ owned = "none" \* The shared block has no storage owner.

\* A root starts storing the shared block when nobody owns it.
Acquire(r) == /\ phase[r] = "idle" \* Only an idle root takes the block.
              /\ owned = "none" \* Only a free block can be acquired.
              /\ phase' = [phase EXCEPT ![r] = "storing"] \* The root now owns the block.
              /\ owned' = r \* Record which root owns it.
              /\ UNCHANGED <<record, durable, pushed, awake>> \* Acquiring writes no pending record.

\* The other root arrives, finds the block owned elsewhere, and is parked.
\* GREEN records the parking without replacing a registration that is already
\* there; RED plants one of the record bugs:
\*   unregisteredDropped - a root with no record gets none (the old park step);
\*   placeholderReplaces - the placeholder overwrites an existing registration.
Park(r) == /\ phase[r] = "idle" \* Only an idle root contends for the block.
            /\ owned /= "none" /\ owned /= r \* Some other root owns the block.
            /\ phase' = [phase EXCEPT ![r] = "parked"] \* The root is now parked.
            /\ record' = [record EXCEPT ![r] = \* The parked root's record is set below.
                 IF Bug = "unregisteredDropped" \* RED: the old park step wrote no record.
                   THEN record[r] \* RED: no record is written.
                 ELSE IF Bug = "placeholderReplaces" \* RED: the park step overwrites what is there.
                   THEN "placeholder" \* RED: an existing registration is replaced.
                 ELSE IF record[r] = "none" \* GREEN: only a root with nothing recorded is touched.
                   THEN "placeholder" \* GREEN: a root with no record gets a placeholder.
                   ELSE record[r]] \* GREEN: an existing registration is kept as it is.
            /\ UNCHANGED <<durable, pushed, awake, owned>> \* Parking wakes nothing, owns nothing, persists nothing.

\* The pending table, or that peer's share of it, is full, so the park of a
\* root with no record at all is refused: no entry is written, the reason is
\* logged and counted, and the root is dropped. A later push or the sweep of
\* the durable records brings it back; that is not modelled, so the root
\* stays dropped here.
Drop(r) == /\ phase[r] = "idle" \* Only an idle root can be refused a park.
            /\ owned /= "none" /\ owned /= r \* The block must be held by another root.
            /\ record[r] = "none" \* Only a root with no record has its park refused.
            /\ phase' = [phase EXCEPT ![r] = "dropped"] \* The root is dropped.
            /\ UNCHANGED <<record, durable, pushed, awake, owned>> \* A refused park writes nothing of its own.

\* The owner finishes storing, releases the block, and wakes parked roots that have a record.
\* RED_NoWake skips the wake, so the released root is not woken at the release
\* and waits for the omitted retry clock.
Release == /\ owned /= "none" \* Only an outstanding owner can release.
           /\ phase' = [phase EXCEPT ![owned] = "stored"] \* The owner's root is stored.
           /\ owned' = "none" \* The shared block is free again.
           /\ awake' = [r \in Roots |-> awake[r] \/ (IF Bug = "noWake" \* The release either wakes the parked roots or is broken.
                                                    THEN FALSE \* RED: no wake is sent.
                                                    ELSE phase[r] = "parked" /\ record[r] /= "none")] \* GREEN: parked recorded roots wake.
           /\ UNCHANGED <<record, durable, pushed>> \* Releasing changes no record.

\* The attempt that was refused for storage ends, possibly after the release.
\* GREEN leaves the wake alone; RED_AttemptEndOverwritesWake re-arms the retry
\* clock, so a root woken by the release goes back to sleep until the omitted
\* clock comes round.
AttemptEnd(r) == /\ phase[r] = "parked" \* Only a parked root had a refused attempt.
                 /\ awake[r] \* The attempt only ends once the release woke the root.
                 /\ awake' = [awake EXCEPT ![r] = IF Bug = "attemptEndOverwritesWake" \* The attempt end either keeps the wake or overwrites it.
                                                  THEN FALSE \* RED: the attempt end writes a backoff over the wake.
                                                  ELSE awake[r]] \* GREEN: the wake survives the attempt end.
                 /\ UNCHANGED <<phase, record, durable, pushed, owned>> \* Ending an attempt changes nothing else.

\* A push for a root arrives and should make its registration durable.
\* GREEN persists the registration unless the root already has one; RED
\* placeholderCountedDurable mistakes the parked placeholder for a registration
\* the pusher already made, so nothing is persisted and a restart forgets the root.
PushCovered(r) == record[r] = "registration" \* The root already has a registration in memory.
                  \/ (Bug = "placeholderCountedDurable" /\ record[r] = "placeholder") \* RED: the placeholder is counted as a registration.
PushLog(r) == /\ phase[r] /= "stored" \* A stored root owes nothing more.
              /\ phase[r] /= "dropped" \* A dropped root comes back by re-arrival, which is not modeled.
              /\ pushed' = [pushed EXCEPT ![r] = TRUE] \* The push is known to have happened.
              /\ record' = IF PushCovered(r) \* The push either writes a registration or finds one.
                             THEN record \* Nothing to write: the root is already covered.
                             ELSE [record EXCEPT ![r] = "registration"] \* The registration is written.
              /\ durable' = IF PushCovered(r) \* Only a push that writes persists its registration.
                               THEN durable \* Nothing is persisted.
                               ELSE [durable EXCEPT ![r] = TRUE] \* The registration is persisted.
              /\ UNCHANGED <<phase, awake, owned>> \* A push does not change what is parked or woken.

\* The node restarts: the pending table is rebuilt from the durable
\* registrations alone, so a parked root whose only record was a memory
\* placeholder is forgotten and its obligation is dropped. The wake signals
\* and the pushes are left as they are.
Restart == /\ owned = "none" \* A restart between operations: nobody is mid-write.
           /\ record' = [r \in Roots |-> IF durable[r] THEN "registration" ELSE "none"] \* Memory is rebuilt from the pending store.
           /\ phase' = [r \in Roots |-> IF phase[r] = "parked" /\ ~durable[r] \* A parked root with no durable registration is forgotten.
                                         THEN "dropped" \* A parked root with no durable registration is forgotten.
                                         ELSE phase[r]] \* Everything else keeps its position.
           /\ UNCHANGED <<durable, pushed, awake, owned>> \* Restarting changes no durable record.

\* A woken, recorded, parked root retries and is stored.
Retry(r) == /\ phase[r] = "parked" \* Only a parked root retries.
             /\ record[r] /= "none" \* Only a root with a pending record can retry.
             /\ awake[r] \* Only a woken root retries.
             /\ owned = "none" \* The blocker must be released.
             /\ phase' = [phase EXCEPT ![r] = "stored"] \* The root is stored.
             /\ record' = [record EXCEPT ![r] = "none"] \* Its record is discharged.
             /\ durable' = [durable EXCEPT ![r] = FALSE] \* Its durable registration is discharged.
             /\ awake' = [awake EXCEPT ![r] = FALSE] \* It is no longer waiting.
             /\ UNCHANGED <<pushed, owned>> \* Retrying owns nothing.

\* Every possible step.
Next == \E r \in Roots: Acquire(r) \/ Park(r) \/ Drop(r) \/ Retry(r) \/ AttemptEnd(r) \/ PushLog(r) \* Any per-root step.
        \/ Release \/ Restart \* Or either whole-node step.

\* Every parked root is retried when woken, and the blocker is eventually released.
Spec == Init /\ [][Next]_vars \* The behaviour starts at Init and always takes a Next step.
        /\ \A r \in Roots: WF_vars(Retry(r)) \* A retry that stays enabled happens.
        /\ WF_vars(Release) \* An owner that holds the block releases it.
        /\ \A p \in Roots: WF_vars(Park(p)) \* An arriving root that can park does so.

\* A parked root is never outside the pending table: it always has a record.
INV_NoParkedRootWithoutRecord == \A r \in Roots: phase[r] = "parked" => record[r] /= "none" \* A parked root is never forgotten while parked.

\* A pushed root's registration is never replaced by a placeholder and never
\* left unpersisted: until it is stored or dropped it stays a durable
\* registration, so a restart cannot lose a push the pusher was acked for.
INV_PushedRootStaysRegistered == \* What a pushed root's record must always be.
    \A r \in Roots: pushed[r] /\ phase[r] /= "stored" /\ phase[r] /= "dropped" \* For every root still owing its push.
                    => record[r] = "registration" /\ durable[r] \* Its record is a durable registration.

\* Every parked root eventually leaves the parked state: it is stored, or a
\* restart drops it. (A refused park drops a root that had no record, before
\* it is ever parked, and that drop is not part of this property.) The model
\* has no retry clock on purpose, so a root that is not woken at the release
\* is not retried here until the release wakes it; in the real node the 2 s
\* clock would fetch it late.
EveryParkedRootIsStoredOrDropped == \* What every parked root must eventually reach.
    \A r \in Roots: (phase[r] = "parked") ~> (phase[r] = "stored" \/ phase[r] = "dropped") \* A parked root eventually ends.
=============================================================================
