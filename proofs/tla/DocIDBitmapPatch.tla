---- MODULE DocIDBitmapPatch ----
\* A JSON Patch runs in order before bitmap flags propagate across a root.
\* A move removes its source even when its destination is another member.
\* Only final values of affected versions decide propagation and disagreement.
\* A disabled root must discard its marker before a later create and re-enable.
\* Rust: crates/database/db/src/definition/patch/docid_bitmap.rs track, apply_docid_bitmap_to_every_version.
EXTENDS Naturals, FiniteSets
\* Each RED configuration removes one required part of the patch contract.
CONSTANTS TrackMoveSource, UseFinalValues, IgnoreUnusedValue, RejectFinalConflict
\* One finite example names each public bug and a genuine conflicting result.
Cases == {"move_source", "ordered_leaf", "whole_restore", "copy_bool", "copy_text", "final_conflict"}
\* The stale-marker witness has one version, so consistency validation cannot mask it.
Versions(case) == IF case = "move_source" THEN {1} ELSE {1,2}
\* The engine has already applied every operation to these two version flags.
Engine(case) == [v \in Versions(case) |-> IF v = 1 THEN case \notin {"move_source", "ordered_leaf", "final_conflict"} ELSE TRUE]
\* The versions explicitly affected by those operations, not their historical values.
Touched(case) == IF case = "final_conflict" THEN {1,2} ELSE {1}
\* The root flag the final non-conflicting patch requests.
Desired(case) == Engine(case)[1]
\* The example, phase, flags, acceptance, marker, rows and bitmap are the whole state.
VARIABLES example, phase, flags, accepted, built, rows, bitmap
\* All variables for steps that leave part of the state unchanged.
vars == <<example, phase, flags, accepted, built, rows, bitmap>>
\* Begin with a complete bitmap and no visible effects of the next patch.
Init == /\ example \in Cases \* Pick a bounded public example.
        /\ phase = 0 \* The patch has not propagated yet.
        /\ flags = [v \in Versions(example) |-> TRUE] \* Every version starts enabled.
        /\ accepted = FALSE \* No patch has returned yet.
        /\ built = TRUE /\ rows = {1} /\ bitmap = {1} \* The old count is complete.
\* A missing source guard forgets that the move disabled its source root.
Affected == IF example = "move_source" /\ ~TrackMoveSource THEN {} ELSE Touched(example)
\* Reading historical writes instead of final values breaks restoration.
Chosen == IF ~UseFinalValues /\ example = "whole_restore" THEN FALSE
          ELSE IF ~IgnoreUnusedValue /\ example = "copy_bool" THEN FALSE
          ELSE Desired(example)
\* Only genuine final disagreement may refuse an otherwise valid patch.
Accepts == /\ ~(RejectFinalConflict /\ example = "final_conflict")
           /\ ~(~UseFinalValues /\ example = "ordered_leaf")
           /\ ~(~IgnoreUnusedValue /\ example = "copy_text")
\* Publish one effective root flag and invalidate only a final disabled root.
Apply == /\ phase = 0 \* Apply the complete ordered patch once.
         /\ accepted' = Accepts \* Return the final disagreement decision.
         /\ flags' = IF ~Accepts THEN flags
                     ELSE IF Affected = {} THEN Engine(example)
                     ELSE [v \in Versions(example) |-> Chosen] \* Propagate the engine's final value.
         /\ built' = IF Accepts /\ Affected # {} /\ ~Chosen THEN FALSE ELSE built
         /\ phase' = 1 \* The patch is committed before the next write.
         /\ UNCHANGED <<example, rows, bitmap>> \* Propagation creates no document.
\* A document created while the moved-away flag is disabled does not enter the bitmap.
Create == /\ example = "move_source" /\ phase = 1 \* Only the lifecycle example writes.
          /\ rows' = rows \cup {2} /\ phase' = 2 \* Add one live row.
          /\ UNCHANGED <<example, flags, accepted, built, bitmap>> \* Leave the old bitmap alone.
\* Re-enabling cannot make the old bitmap complete.
Enable == /\ example = "move_source" /\ phase = 2 \* Re-enable after the create.
          /\ flags' = [v \in Versions(example) |-> TRUE] /\ phase' = 3 \* Every version now opts in.
          /\ UNCHANGED <<example, accepted, built, rows, bitmap>> \* No open rebuilt the bitmap.
\* The engine and lifecycle may take these steps, then stutter.
Next == Apply \/ Create \/ Enable
\* Every finite execution of the public examples.
Spec == Init /\ [][Next]_vars
\* Successful propagation preserves final patch intent; only final conflicts refuse.
INV_Semantics == phase >= 1 /\ example # "move_source" =>
                 (accepted = (example # "final_conflict") /\
                  (accepted => flags[1] = Desired(example)))
\* A count after disable, create and enable still sees every live row.
INV_Count == phase = 3 =>
             (IF flags[1] /\ built THEN Cardinality(bitmap) ELSE Cardinality(rows)) = Cardinality(rows)
====
