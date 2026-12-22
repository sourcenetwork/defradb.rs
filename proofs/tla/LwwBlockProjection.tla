------------------------- MODULE LwwBlockProjection -------------------------
\* A winning value must reach the index, and a visible repair must reach
\* the update journal even when the incoming write loses.
\* Scope: ranks stand for stored values, not CBOR or index byte encodings.
\* Only live LWW fields with an available raw vote are in scope. No parked
\* fields or chunks. When a field arrives first, the new vote belongs to
\* its own composite, not the replay that happens to materialize it.
\* crates/database/db/src/collection/index.rs: Collection::create_prepared_with_indexes,
\* Collection::update_with_indexes_parts index the same projection as a reload.
\* crates/database/db/src/merge/merge_handler/composite_persist.rs:
\* DbMergeHandler::persist_merged_document records visible changes.
\* Rust field_contract tests cover typed envelopes, nullable children and NaN.
\* DB merge_handler_tests cover legacy type preservation, incumbent rewrites,
\* relation reseeding and the resolved put when an old part sorts higher.
\* Each writer has a local value and receives only the other writer's block.
\* They wrote at equal priority. Even a peer holding a legacy document part
\* must read back the register winner, regardless of delivery order or repeats.
\* crates/building-blocks/crdt/src/field/lww.rs: LwwField::state, block_state, merge.
\* crates/database/db/src/collection/value.rs: Collection::merge_resolved_document_value.
\* crates/database/db/src/merge/merge_handler/field_state.rs: DbMergeHandler::merge_field_state.
EXTENDS Naturals   \* Numbers stand for the bytewise order of CBOR spellings.
CONSTANTS ProjectBlock, RepairPart, RepairRegister  \* One switch per repair.
VARIABLES seen, ahead, reg, doc, keys, changed, journal  \* Track field-first delivery separately.
vars == <<seen, ahead, reg, doc, keys, changed, journal>>  \* One snapshot of both peers.
Peers == {1, 2}  \* Peer i's own value has canonical rank i.
Wire(i) == i + 2  \* Both array Blobs (81 01, 81 02) sort above byte strings (41 01, 41 02).
Canonical(rank) == IF rank > 2 THEN rank - 2 ELSE rank  \* The declared Blob kind recovers its value.
Join(a, b) == IF a > b THEN a ELSE b  \* At equal priority, greater bytes win.
Init == /\ seen = {}  \* Initially the peers are disconnected.
        /\ ahead = {}  \* No field has arrived before its composite yet.
        /\ reg \in [Peers -> 1..4]  \* Registers too may contain a legacy wire spelling.
        /\ \A i \in Peers : Canonical(reg[i]) = i  \* Each register holds its writer's local value.
        /\ doc \in [Peers -> 1..4]  \* An older document may still hold the wire form.
        /\ \A i \in Peers : Canonical(doc[i]) = i  \* Both forms mean the same local value.
        /\ keys = [i \in Peers |-> {doc[i]}]  \* A reload finds the original index key.
        /\ changed = {} /\ journal = {}  \* No peer has yet reported a visible transition.
\* The larger vote can reach the register before its composite arrives.
FieldFirst == /\ 1 \notin (seen \cup ahead)
              /\ reg' = [reg EXCEPT ![1] = 2]
              /\ ahead' = {1}
              /\ UNCHANGED <<seen, doc, keys, changed, journal>>
Deliver(i, mode) ==  \* Let peer i receive or replay the other peer's update.
    LET raw == Wire(3 - i)  \* Only the other writer's bytes travel.
        incoming == IF ProjectBlock THEN Canonical(raw) ELSE raw  \* Read the block as declared.
        incumbent == IF RepairRegister THEN Canonical(reg[i]) ELSE reg[i]  \* Repair the old vote before comparing.
        winner == Join(incumbent, incoming)  \* Merge into the register first.
        part == IF RepairPart THEN Canonical(doc[i]) ELSE doc[i]  \* Repair an ambiguous old part before comparison.
        stored == Join(part, winner)  \* The materialized vote after legacy repair.
        applied == incoming > incumbent  \* An ordinary winning update.
        repair == doc[i] # stored /\ (mode = "AnyChange" \/ Canonical(doc[i]) = winner)
        report == applied \/ (mode # "AppliedOnly" /\ repair)  \* Only a new spelling of the old vote is a repair.
        key == IF mode = "RawKey" THEN raw ELSE stored  \* Index the value that reload will see.
    IN /\ reg' = [reg EXCEPT ![i] = winner]  \* Save the register's choice.
       /\ doc' = [doc EXCEPT ![i] = stored]  \* Install the resolved part.
       /\ keys' = [keys EXCEPT ![i] = (@ \ {doc[i]}) \cup {key}]  \* Remove by the old stored value.
       /\ changed' = IF doc[i] # stored /\ i \notin ahead THEN {i} ELSE {}  \* Independent delivery-order oracle.
       /\ ahead' = ahead \ {i}  \* A later replay sees the materialized value.
       /\ journal' = IF report THEN {i} ELSE {}  \* A replay without a change adds no row.
       /\ seen' = seen \cup {i}  \* This writer has now heard both values.
Next(mode) == FieldFirst \/ (\E i \in Peers : Deliver(i, mode))  \* Either writer may receive next.
Spec == Init /\ [][Next("Projected")]_vars  \* Both consumers use the stored result.
RawKeySpec == Init /\ [][Next("RawKey")]_vars  \* The index uses the unconverted input.
AppliedOnlySpec == Init /\ [][Next("AppliedOnly")]_vars  \* The journal ignores repairs.
AnyChangeSpec == Init /\ [][Next("AnyChange")]_vars  \* The journal misattributes a field-first vote.
\* A reload finds exactly the key that deletion must remove.
IndexAgrees == \A i \in Peers : keys[i] = {doc[i]}
\* Only deliveries that visibly change a document add a journal row.
RepairReported == journal = changed
\* A writer that heard both values holds the larger canonical Blob, not the larger spelling.
CanonicalWinner == \A i \in seen : reg[i] = 2
\* No legacy part can cause the stored document to disagree with the register.
DocumentAgrees == \A i \in seen : doc[i] = reg[i]
=============================================================================
