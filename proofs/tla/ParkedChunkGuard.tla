\* A receiver parks a field block until it learns the custom type. Once
\* ready, an unchanged checked value can publish a head; a changed one
\* must fail without publishing either write. Assume valid chunk shape.
\* The checked value is every field of the chunk but its vectors; a vector
\* delta is checked on its own by check_vector_delta, as in a live merge.
\* Models replay_in_txn in crates/database/db/src/merge/merge_handler/parked.rs
\* using the equality check in crates/database/db/src/chunk/guard.rs check_chunk_merge.
------------------------- MODULE ParkedChunkGuard -------------------------
EXTENDS Naturals \* Small integers stand for the two values and heads.
CONSTANT Guard \* RED bypasses the immutability check at replay.
VARIABLES phase, candidate, stored, head \* Track the offer and durable state.
vars == <<phase, candidate, stored, head>> \* The complete state for stuttering.
Init == /\ phase = "parked" \* The custom type is missing.
        /\ candidate \in {0, 1} \* Zero repeats the stored value; one changes it.
        /\ stored = 0 /\ head = 0 \* The original value and head are durable.
Register == /\ phase = "parked" /\ phase' = "ready" \* Install the type.
            /\ UNCHANGED <<candidate, stored, head>> \* Registration changes no data.
Replay == /\ phase = "ready" \* Only a registered type can replay.
          /\ UNCHANGED candidate \* The block offers the same value throughout.
          /\ IF Guard /\ candidate # stored \* The chunk check refuses a change.
                THEN /\ phase' = "failed" \* Record the refusal.
                     /\ UNCHANGED <<stored, head>> \* Roll back both writes.
                ELSE /\ phase' = "merged" \* Accept the unchanged value (or bypass in RED).
                     /\ stored' = candidate /\ head' = 1 \* Commit the value and head.
Next == Register \/ Replay \* Registration precedes replay.
Spec == Init /\ [][Next]_vars \* Completed work may stutter forever.
\* A changed offer never commits or publishes either write.
INV_ChangedRefused == candidate = 1 => \* Only the changed offer is subject to refusal.
                          (phase # "merged" /\ stored = 0 /\ head = 0) \* Refusal has no durable write.
\* An equal offer never fails and only advances the head when it commits.
INV_EqualMerged == candidate = 0 => \* Only the equal offer can advance the head.
                       (phase # "failed" /\ stored = 0 /\ head = (IF phase = "merged" THEN 1 ELSE 0)) \* Refusing all offers violates this.
=============================================================================
