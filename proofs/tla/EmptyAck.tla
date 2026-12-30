------------------------------ MODULE EmptyAck ------------------------------
\* A peer completes a scope directly, in a batch or during isolated replay.
\* An empty acknowledgment must never create heads, clear a clock or steal the next result.
\* Rust: crates/engine/storage/src/stores/peerstore.rs Peerstore::complete_marker_attempt, Peerstore::complete_scope
\* Rust: crates/engine/storage/src/stores/peerstore/scope_batch.rs Peerstore::scope_step, Step::apply
EXTENDS Sequences                                              \* Ordered results.
CONSTANT Fault                                                 \* Choose an unchecked route.
VARIABLES phase, route, fenced, collection, heads, clock, results \* A known peer with an elapsed clock.
vars == <<phase,route,fenced,collection,heads,clock,results>>    \* Entire state.
Init == /\ phase = "empty" /\ route \in {"direct","batch","replay"} \* Each path can receive an empty scope.
        /\ fenced \in BOOLEAN /\ collection \in BOOLEAN           \* Generation and scope kind are independent.
        /\ heads = {} /\ clock = TRUE /\ results = <<>>         \* No acknowledgment has run.
Empty == /\ phase = "empty" /\ phase' = "valid"                 \* Both logical IDs are empty.
         /\ LET applied == Fault = route \/ (Fault = "fenced" /\ fenced) IN \* Correct handling is independent of route and generation.
            /\ heads' = IF applied THEN {"empty"} ELSE heads    \* No phantom acknowledgment.
            /\ clock' = ~applied                               \* An elapsed clock is still state to preserve.
            /\ results' = IF Fault = "omit" THEN <<>> ELSE <<applied>> \* Emit a false outcome in place.
         /\ UNCHANGED <<route,fenced,collection>>               \* Same caller and kind.
Valid == /\ phase = "valid" /\ phase' = "done"                  \* The following scope is real and current.
         /\ LET accepted == ~(collection /\ Fault = "collection") IN \* An empty document alone is legitimate.
            /\ heads' = IF accepted THEN heads \cup {"real"} ELSE heads \* Preserve valid work.
            /\ results' = Append(results,accepted)              \* Keep both outcomes in order.
         /\ UNCHANGED <<route,fenced,collection,clock>>         \* Clock effects of valid scopes are outside this check.
Next == Empty \/ Valid                                         \* Stop after the valid control.
\* An empty record must never have a durable effect or disappear from the output.
INV_Ack == /\ (phase = "valid" => (heads = {} /\ clock /\ results = <<FALSE>>)) \* No change even before the next record.
           /\ (phase = "done" => (heads = {"real"} /\ results = <<FALSE,TRUE>>)) \* A real scope still succeeds.
Spec == Init /\ [][Next]_vars                                  \* Permit pauses.
=============================================================================
