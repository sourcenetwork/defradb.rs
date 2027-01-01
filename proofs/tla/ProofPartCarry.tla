------------------------ MODULE ProofPartCarry ------------------------
\* A structural rewrite sees a clean projection different from the old winner.
\* It must keep the winner available until a real write supplies a new one.
\* A document may still be stored at an older schema version, whose fields have
\* other part IDs. A write to a sibling field moves it to the current version:
\* this field must come along, with the lens change its readers saw, if any.
\* Rust: crates/database/db/src/collection/value.rs prepare_document_value,
\* proof_parts; crates/database/db/src/definition/migration/helpers.rs
\* changes_block_state; crates/database/db/src/write/autocommit/helpers.rs
\* name_lensed_proof_fields.
CONSTANTS Consume, Stamp, IgnoreFresh, ById, DropLens \* Each switch plants one mistake.
VARIABLES phase, part, cached, lens \* Progress, exact winner, lens write-back and whether a lens changes this field.
Init == /\ phase = "read" \* A changed projection is ready.
        /\ part = "old" \* The original bytes, priority and digest travel together.
        /\ cached = FALSE \* The reader still runs the lens.
        /\ lens \in BOOLEAN \* The change of version may rewrite this field or not.
Carry == /\ phase = "read" \* No fresh field order exists.
         /\ part' = IF Consume THEN "missing" ELSE part \* Rejecting equality must not take the part.
         /\ cached' = (~lens \/ Stamp) \* A changed lens cannot stamp this old part as migrated.
         /\ phase' = "carried" \* A later write can now arrive.
         /\ UNCHANGED lens \* The lens itself stays as it was.
\* A write to a sibling field moves the document to the current version.
Sibling == /\ phase = "read" \* The document is still stored at its older version.
           /\ part' = IF ById THEN "missing" \* The older part ID names nothing here.
                      ELSE IF lens /\ ~DropLens THEN "lensed" \* The change gets a winner in this write's block.
                      ELSE part \* Otherwise the old winner comes along, found by field name.
           /\ phase' = "moved" \* No lens runs on this document any more.
           /\ UNCHANGED <<cached, lens>> \* This is not a lens write-back.
Write == /\ phase = "carried" \* A fresh winner is available.
         /\ part' = IF IgnoreFresh THEN part ELSE "new" \* Install the ordered write.
         /\ UNCHANGED <<cached, lens>> \* This is not a lens write-back.
         /\ phase' = "done" \* The rewrite is complete.
Next == Carry \/ Write \/ Sibling
        \/ (phase \in {"done", "moved"} /\ UNCHANGED <<phase, part, cached, lens>>) \* Rest after the write.
\* No filter may consume the only evidence.
Preserved == phase = "carried" => part = "old"
\* A changed lens must still run after a structural rewrite.
Visible == lens => ~cached
\* A write to a sibling leaves this field reading as it did, with a winner.
Moved == phase = "moved" => part = IF lens THEN "lensed" ELSE "old"
\* A later ordered write replaces the old part.
Replaced == phase = "done" => part = "new"
=======================================================================
