\* A receiver parks a field block until it learns the custom type. Once
\* ready, an unchanged checked value can publish a head; a changed one
\* must fail without publishing either write. Assume valid chunk shape.
\* A first block may name another node's vector, and the composite that
\* admitted the block says whether it was first, as in a live merge: a
\* field block with no heads under a composite with heads is not first.
\* A later composite may park the same block again; the record keeps the
\* first admission's mark, or a first block's vector would be refused.
\* Models park and replay_in_txn in crates/database/db/src/merge/merge_handler/parked.rs
\* using the equality check in crates/database/db/src/chunk/guard.rs check_chunk_merge.
------------------------- MODULE ParkedChunkGuard -------------------------
EXTENDS Naturals \* Small integers stand for the two values and heads.
CONSTANT Guard \* RED bypasses the immutability check at replay.
CONSTANT FirstFrom \* "composite" in GREEN; RED lets the field block's own heads decide.
CONSTANT KeepFirst \* TRUE in GREEN; RED lets a relinking composite overwrite the stored mark.
VARIABLES phase, candidate, vector, head \* Track the offer and durable state.
VARIABLES compositeFirst, fieldFirst \* Whether the first admitting composite, and the field block, had no heads.
VARIABLES stored, relinked \* The parked record's first mark, and whether a later composite parked the block again.
vars == <<phase, candidate, vector, head, compositeFirst, fieldFirst, stored, relinked>> \* The complete state for stuttering.
Init == /\ phase = "parked" \* The custom type is missing.
        /\ candidate \in {0, 1} \* Zero repeats the stored value; one changes it.
        /\ vector = 0 /\ head = 0 \* The original value and head are durable.
        /\ compositeFirst \in BOOLEAN /\ fieldFirst \in BOOLEAN \* Any mix of heads can arrive.
        /\ compositeFirst => fieldFirst \* A first composite links only first field blocks.
        /\ stored = compositeFirst /\ relinked = FALSE \* The first park records its composite's mark.
\* A later composite with heads links the same block, and park writes its record again.
Relink == /\ phase = "parked" /\ ~relinked \* Once is enough to show the overwrite.
          /\ relinked' = TRUE \* The second park happened.
          /\ stored' = IF KeepFirst THEN stored ELSE FALSE \* GREEN keeps a first mark; RED takes the later one.
          /\ UNCHANGED <<phase, candidate, vector, head, compositeFirst, fieldFirst>> \* Parking writes no data.
Register == /\ phase = "parked" /\ phase' = "ready" \* Install the type.
            /\ UNCHANGED <<candidate, vector, head, compositeFirst, fieldFirst, stored, relinked>> \* Registration changes no data.
\* Whether replay treats the block as first, and so lets it name the vector.
First == IF FirstFrom = "composite" THEN stored ELSE fieldFirst \* GREEN reads the record's composite mark.
Replay == /\ phase = "ready" \* Only a registered type can replay.
          /\ UNCHANGED <<candidate, compositeFirst, fieldFirst, stored, relinked>> \* The block offers the same value throughout.
          /\ IF Guard /\ ~First /\ candidate # vector \* The chunk check refuses a change from a later block.
                THEN /\ phase' = "failed" \* Record the refusal.
                     /\ UNCHANGED <<vector, head>> \* Roll back both writes.
                ELSE /\ phase' = "merged" \* Accept the unchanged value (or bypass in RED).
                     /\ vector' = candidate /\ head' = 1 \* Commit the value and head.
Next == Relink \/ Register \/ Replay \* Registration precedes replay.
Spec == Init /\ [][Next]_vars \* Completed work may stutter forever.
\* A changed offer from a block under a composite with heads never commits or publishes either write.
INV_ChangedRefused == candidate = 1 /\ ~compositeFirst => \* Only a later block's change is refused.
                          (phase # "merged" /\ vector = 0 /\ head = 0) \* Refusal has no durable write.
\* An equal offer never fails and only advances the head when it commits.
INV_EqualMerged == candidate = 0 => \* Only the equal offer can advance the head.
                       (phase # "failed" /\ vector = 0 /\ head = (IF phase = "merged" THEN 1 ELSE 0)) \* Refusing all offers violates this.
\* A block a first composite admitted is never refused, however often it was parked.
INV_FirstMerges == phase = "failed" => ~compositeFirst \* Losing the first mark violates this.
=============================================================================
