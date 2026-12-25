\* The story, in plain words.
\*
\* A node receives two documents ("a" and "b") whose DAGs share one block.
\* Only one block store write may own a block at a time:
\*   * Acquire: an idle root starts storing the shared block and owns it;
\*   * Park: the other root sees the block is owned elsewhere, so it cannot
\*     store it now. It is parked: recorded in the pending table with its
\*     storage blocker, or left unrecorded (the old bug);
\*   * Release: the owner finishes storing and releases the block; it wakes
\*     the parked roots that have a record, unless that wake is broken;
\*   * Retry: a woken parked root retries and is stored.
\* A parked root ends only by being stored (Release then Retry) or by the
\* table's cap refusing it at Park; there is no TTL drop for a parked root.
\*
\* What must never happen:
\*   - a root is parked (blocked by another root's storage) without a record
\*     in the pending table - INV_NoParkedRootWithoutRecord;
\*   - once parked, a root stays parked forever - EveryParkedRootIsStoredOrDropped:
\*     every parked root eventually is stored (after the blocker is released).
\*
\* Rust owners: crates/database/p2p/src/sync/manager/process/pending_dag.rs
\* SyncManager::defer_pending_dag_for_storage (park, wake); crates/database/p2p/src/
\* sync/coordinator/event_handler/car.rs handle_car_fetch_response_inner (the
\* StorageContended call).
------------------------- MODULE ParkedDagWake -------------------------
CONSTANT Bug \* "none" in GREEN; RED plants one bug by naming it here.
Roots == {"a", "b"} \* The two roots; "a" is registered first, "b" arrives second.
VARIABLES phase, record, awake, owned \* The whole state of the model.
vars == <<phase, record, awake, owned>> \* The tuple stuttering is checked on.

\* Initially both roots are idle, only "a" has a pending record (it was pushed first),
\* nobody owns the shared block, and nothing is awake.
Init == /\ phase = [r \in Roots |-> "idle"] \* Every root starts idle.
        /\ record = [r \in Roots |-> r = "a"] \* Only the first root has a record.
        /\ awake = [r \in Roots |-> FALSE] \* Nothing is woken yet.
        /\ owned = "none" \* The shared block has no storage owner.

\* A root starts storing the shared block when nobody owns it.
Acquire(r) == /\ phase[r] = "idle" \* Only an idle root takes the block.
              /\ owned = "none" \* Only a free block can be acquired.
              /\ phase' = [phase EXCEPT ![r] = "storing"] \* The root now owns the block.
              /\ owned' = r \* Record which root owns it.
              /\ UNCHANGED <<record, awake>> \* Acquiring writes no pending record.

\* The other root arrives, finds the block owned elsewhere, and is parked.
\* GREEN records the parking; RED_UnregisteredDropped records nothing for a
\* root that had no record yet, which is the old defer_pending_dag_for_storage.
Park(r) == /\ phase[r] = "idle" \* Only an idle root contends for the block.
            /\ owned /= "none" /\ owned /= r \* Some other root owns the block.
            /\ phase' = [phase EXCEPT ![r] = "parked"] \* The root is now parked.
            /\ record' = [record EXCEPT ![r] = IF Bug = "unregisteredDropped"
                                               THEN record[r] \* RED: no record is written.
                                               ELSE TRUE] \* GREEN: the root gets its record.
            /\ UNCHANGED <<awake, owned>> \* Parking wakes nothing and owns nothing.

\* The owner finishes storing, releases the block, and wakes parked roots that have a record.
\* RED_NoWake skips the wake, so a released root stays parked forever.
Release == /\ owned /= "none" \* Only an outstanding owner can release.
           /\ phase' = [phase EXCEPT ![owned] = "stored"] \* The owner's root is stored.
           /\ owned' = "none" \* The shared block is free again.
           /\ awake' = [r \in Roots |-> awake[r] \/ (IF Bug = "noWake"
                                                    THEN FALSE \* RED: no wake is sent.
                                                    ELSE phase[r] = "parked" /\ record[r])] \* GREEN: parked recorded roots wake.
           /\ UNCHANGED <<record>> \* Releasing changes no record.

\* A woken, recorded, parked root retries and is stored.
Retry(r) == /\ phase[r] = "parked" \* Only a parked root retries.
             /\ record[r] \* Only a root with a pending record can retry.
             /\ awake[r] \* Only a woken root retries.
             /\ owned = "none" \* The blocker must be released.
             /\ phase' = [phase EXCEPT ![r] = "stored"] \* The root is stored.
             /\ record' = [record EXCEPT ![r] = FALSE] \* Its record is discharged.
             /\ awake' = [awake EXCEPT ![r] = FALSE] \* It is no longer waiting.
             /\ UNCHANGED <<owned>> \* Retrying owns nothing.

\* Every possible step.
Next == \E r \in Roots: Acquire(r) \/ Park(r) \/ Retry(r)
        \/ Release \* The system may do any of these.

\* Every parked root is retried when woken, and the blocker is eventually released.
Spec == Init /\ [][Next]_vars
        /\ \A r \in Roots: WF_vars(Retry(r)) \* A retry that stays enabled happens.
        /\ WF_vars(Release) \* An owner that holds the block releases it.
        /\ \A p \in Roots: WF_vars(Park(p)) \* An arriving root that can park does so.

\* A parked root is never outside the pending table: it always has a record.
INV_NoParkedRootWithoutRecord == \A r \in Roots: phase[r] = "parked" => record[r]

\* Every parked root eventually leaves the parked state by being stored.
EveryParkedRootIsStoredOrDropped ==
    \A r \in Roots: (phase[r] = "parked") ~> (phase[r] = "stored")
=============================================================================
