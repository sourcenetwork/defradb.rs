------------------------ MODULE ProofPartCarry ------------------------
\* A structural rewrite sees a clean projection different from the old winner.
\* It must keep the winner available until a real write supplies a new one.
\* Rust: crates/database/db/src/collection/value.rs prepare_document_value;
\* crates/database/db/src/definition/migration/helpers.rs changes_block_state.
CONSTANTS Consume, Stamp, IgnoreFresh \* Each switch plants one mistake.
VARIABLES phase, part, cached \* Progress, exact winner and lens write-back.
Init == /\ phase = "read" \* A changed projection is ready.
        /\ part = "old" \* The original bytes, priority and digest travel together.
        /\ cached = FALSE \* The reader still runs the lens.
Carry == /\ phase = "read" \* No fresh field order exists.
         /\ part' = IF Consume THEN "missing" ELSE part \* Rejecting equality must not take the part.
         /\ cached' = Stamp \* A changed lens cannot stamp this old part as migrated.
         /\ phase' = "carried" \* A later write can now arrive.
Write == /\ phase = "carried" \* A fresh winner is available.
         /\ part' = IF IgnoreFresh THEN part ELSE "new" \* Install the ordered write.
         /\ UNCHANGED cached \* This is not a lens write-back.
         /\ phase' = "done" \* The rewrite is complete.
Next == Carry \/ Write \/ (phase = "done" /\ UNCHANGED <<phase, part, cached>>) \* Rest after the write.
\* No filter may consume the only evidence.
Preserved == phase = "carried" => part = "old"
\* A changed lens must still run after a structural rewrite.
Visible == ~cached
\* A later ordered write replaces the old part.
Replaced == phase = "done" => part = "new"
=======================================================================
