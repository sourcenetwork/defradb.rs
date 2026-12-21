---------------------------- MODULE BlockPriority ----------------------------
\* A writer must never emit the reserved priority, and a reader must refuse it.
\* A peer can even lie about the CID of a reserved head. The receiver must
\* refuse the priority without disturbing pending work, hashing or storing it.
EXTENDS Naturals  \* Small numbers stand in for the full range of priorities.

CONSTANTS Reserved, Mode  \* The last number represents u64::MAX; Mode selects a planted bug.
Domain == 0..Reserved     \* Try every number up to and including the reserved one.

VARIABLES operation, input, result,  \* Which job, its priority, and the value it returns (if any).
          matches, evicted, hashed, stored, outcome  \* The peer's claim and what the receiver did.
vars == <<operation, input, result, matches, evicted, hashed, stored, outcome>>  \* All state.

Init == /\ operation = "idle"  \* Choose one job per run.
        /\ input = 0           \* No priority has been supplied yet.
        /\ result = {}         \* No value has been returned.
        /\ matches \in BOOLEAN \* The announced CID may or may not fit the bytes.
        /\ evicted = FALSE     \* One expired pending DAG is still present.
        /\ hashed = FALSE      \* No CID check has run.
        /\ stored = FALSE      \* No bytes have been stored.
        /\ outcome = "none"    \* No push decision has been made.

\* db/src/merge/merge_handler/composite.rs process_composite_fast and the
\* other merge readers listed in the registry reject the reserved encoding.
Admit(p) == IF p = Reserved /\ Mode # "AcceptReserved" THEN {} ELSE {p}  \* Empty means refusal.

Check(p) ==  \* Judge a priority at merge, independently of the push path.
    /\ operation = "idle"  \* Start from the untouched state.
    /\ operation' = "check"  \* This job is a reader.
    /\ input' = p  \* Remember the supplied number.
    /\ result' = Admit(p)  \* Return it only if admitted.
    /\ UNCHANGED <<matches, evicted, hashed, stored, outcome>>  \* No peer is involved.

Increment(p) ==  \* db/src/block/builder/mod.rs next_block_priority tries to advance a head.
    /\ operation = "idle"  \* Start from the untouched state.
    /\ operation' = "increment"  \* This job is a writer.
    /\ input' = p  \* Remember the old head's priority.
    /\ result' = IF p + 1 < Reserved \/ (Mode = "EmitReserved" /\ p + 1 = Reserved)  \* Does it fit?
                  THEN {p + 1} ELSE {}  \* Return the successor or refuse the write.
    /\ UNCHANGED <<matches, evicted, hashed, stored, outcome>>  \* No peer is involved.

\* p2p/src/sync/manager/process/pushlog.rs process_block_inner, after the
\* already-merged shortcut. The head decodes, space is available after expiry,
\* and the store works. Passing to DAG processing is not a merge acknowledgement.
Push(p) ==
    LET passes == Admit(p) # {}  \* Would the decoded priority pass its gate?
        late == Mode \in {"CIDFirst", "StoreFirst"}  \* These bugs wait until at least the hash.
    IN /\ operation = "idle"  \* Take a fresh push.
       /\ operation' = "push"  \* Record that this job is a push.
       /\ input' = p  \* Remember the decoded priority.
       /\ UNCHANGED matches  \* The bytes and their claimed CID are fixed.
       /\ evicted' = (passes \/ late \/ Mode = "CapacityFirst")  \* Computing cheap calls can_process_pushlog, expiring the old DAG.
       /\ hashed' = (evicted' /\ (passes \/ late))  \* verify_block_cid runs only if we got this far.
       /\ stored' = (hashed' /\ matches /\ (passes \/ Mode = "StoreFirst"))  \* Only matching bytes can reach storage.
       /\ outcome' = IF hashed' /\ ~matches THEN "cid"  \* A failed hash check stops the push immediately.
                     ELSE IF ~passes THEN "priority" ELSE "dag"  \* Otherwise refuse or continue.
       /\ result' = IF outcome' = "dag" THEN {p} ELSE {}  \* Only a surviving head goes on.

Next == \E p \in Domain : Check(p) \/ Increment(p) \/ Push(p)  \* Try each job with each priority.
Spec == Init /\ [][Next]_vars  \* Start fresh, then take a job or stay put.

\* A reader admits exactly the priorities below the reserved one.
INV_Check == operation = "check" =>  \* Look at the reader's answer.
    result = (IF input < Reserved THEN {input} ELSE {})  \* It keeps an admitted value unchanged.

\* A writer returns a successor only if that successor itself is usable.
INV_Increment == operation = "increment" =>  \* Look at the writer's answer.
    result = (IF input + 1 < Reserved THEN {input + 1} ELSE {})  \* Even the last usable number cannot advance.

\* A reserved head cannot evict an expired pending DAG by asking for capacity.
INV_PriorityBeforeCapacity == operation = "push" =>  \* Look at pending work after the push.
    evicted = (input < Reserved)  \* Only an ordinary priority reaches the cheap capacity check.

\* A reserved priority wins even when the peer sent bytes under the wrong CID.
INV_PriorityBeforeCID == operation = "push" =>  \* Check both the work and the reason for refusal.
    /\ hashed = (input < Reserved)  \* Never hash a reserved head, even one with a matching CID.
    /\ outcome = (IF input = Reserved THEN "priority"  \* The priority refusal comes first.
                   ELSE IF matches THEN "dag" ELSE "cid")  \* Otherwise identity decides.

\* Only a usable priority with matching bytes reaches storage and DAG processing.
INV_PushBeforeStorage == operation = "push" =>  \* Check the two effects separately.
    /\ stored = (input < Reserved /\ matches)  \* A later refusal cannot undo a write.
    /\ result = (IF input < Reserved /\ matches THEN {input} ELSE {})  \* Only an admitted head goes on.
=============================================================================
