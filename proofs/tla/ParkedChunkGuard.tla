\* A receiver parks a field block until it learns the custom type. Once ready,
\* replay checks the block against the chunk the node holds before any of its
\* writes become durable: a chunk cannot change the fields it was made with,
\* and a vector delta must be a vector of the length its index declares.
\* A vector may arrive later than its chunk, or replace the one the chunk
\* holds: every node that made the chunk embeds it, and the vector's register
\* keeps one on every node, so the writer's own block need not be the first.
\* The parked record therefore keeps no "first block" mark, and no composite's
\* heads decide anything at replay.
\* Models park and replay_in_txn in crates/database/db/src/merge/merge_handler/parked.rs
\* using the equality check in crates/database/db/src/chunk/guard.rs check_chunk_merge
\* and the shape check next to it, check_vector_delta.
------------------------- MODULE ParkedChunkGuard -------------------------
EXTENDS Naturals \* Small integers stand for the two values and heads.
CONSTANT Guard \* "shape" in GREEN; RED bypasses the check, or refuses a vector that changes the stored one.
VARIABLES phase, checked, candidate, vector, head \* Track the offer and durable state.
vars == <<phase, checked, candidate, vector, head>> \* The complete state for stuttering.
Init == /\ phase = "parked" \* The custom type is missing.
        /\ checked \in {"same", "changed"} \* Zero repeats the stored value of the checked fields; one changes it.
        /\ candidate \in {0, 1, 2} \* Zero repeats the stored vector; one changes it; two is no vector of the declared length.
        /\ vector = 0 /\ head = 0 \* The original value and head are durable.
Register == /\ phase = "parked" \* Install the type.
            /\ phase' = "ready"
            /\ UNCHANGED <<checked, candidate, vector, head>> \* Registration changes no data.
\* Whether replay refuses the offer, as the chunk check does. Every guard
\* refuses a change to a field the chunk was made with; they differ on vectors.
Refused == /\ Guard # "none" \* RED checks nothing at all.
           /\ \/ checked = "changed" \* A chunk cannot change a field it was made with.
              \/ Guard = "shape" /\ candidate = 2 \* The chunk check refuses a delta that is no vector of the declared length.
              \/ Guard = "stored" /\ candidate # 0 \* RED also refuses a vector that differs from the stored one, as before vectors arrived after the commit.
Replay == /\ phase = "ready" \* Only a registered type can replay.
          /\ UNCHANGED <<checked, candidate>> \* The block offers the same value throughout.
          /\ IF Refused
                THEN /\ phase' = "failed" \* Record the refusal.
                     /\ UNCHANGED <<vector, head>> \* Roll back both writes.
                ELSE /\ phase' = "merged" \* Commit the checked value and the vector.
                     /\ vector' = candidate /\ head' = 1
Next == Register \/ Replay \* Registration precedes replay.
Spec == Init /\ [][Next]_vars \* Completed work may stutter forever.
\* An offer the chunk check refuses never commits or publishes either write.
INV_ChangedRefused == (checked = "changed" \/ candidate = 2) => \* The offers the check turns away.
                          (phase # "merged" /\ vector = 0 /\ head = 0) \* Refusal has no durable write.
\* A vector of the declared length never fails, and only advances the head when it commits.
INV_EqualMerged == (checked = "same" /\ candidate # 2) => \* Any other offer the check lets through.
                       (phase # "failed" /\ vector = (IF phase = "merged" THEN candidate ELSE 0) /\ head = (IF phase = "merged" THEN 1 ELSE 0)) \* Refusing a vector violates this.
=============================================================================
