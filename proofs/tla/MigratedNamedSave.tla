------------------------- MODULE MigratedNamedSave -------------------------
\* A caller saves an existing document by ID after a lens has added a default flag.
\* A save must never skip that migration, lose a supplied false, change the ID or publish a discarded edit.
\* Both automatic and explicit transactions must patch the row at the active version.
\* Rust: crates/engine/query/src/plan/mutation/upsert.rs upsert_by_id
\* Rust: crates/engine/query/src/runner/mutation.rs execute_single_mutation
\* A stored John has no verified field. Read him at the active version, then
\* save Jane under the same ID and check what a new transaction can see.
CONSTANT Mode                                     \* Each faulty run changes one step.
VARIABLES route, supplied, phase, name, flag, id    \* Inputs, step and the row being edited.
vars == <<route,supplied,phase,name,flag,id>>       \* Remember all fields across transitions.
Init == /\ route \in {"auto","commit","discard"} \* Autocommit or a caller's transaction.
        /\ supplied \in {"absent","false","true"} \* False is a supplied value, not an omission.
        /\ phase="fetch" /\ id=1                  \* The save names John's existing ID.
        /\ name="John" /\ flag="absent"           \* No earlier read has written the migration back.
Fetch == /\ phase="fetch" /\ phase'="patch"       \* Fetch inside the mutation transaction.
         /\ flag'=IF Mode=route THEN flag ELSE "true" \* A raw fetch misses the lens default.
         /\ UNCHANGED <<route,supplied,name,id>>   \* Fetch alone does not rename John.
Patch == /\ phase="patch" /\ phase'="finish"      \* Apply only the fields the caller supplied.
         /\ name'="Jane" /\ id'=IF Mode="New" THEN 2 ELSE id \* Do not allocate another document.
         /\ flag'=IF supplied="absent" \/ Mode="Default" THEN flag ELSE supplied \* A patch wins over the default.
         /\ UNCHANGED <<route,supplied>>           \* Retain the inputs for the independent check.
Abort == route="discard" /\ Mode#"Leak"           \* A bad discard publishes its staged patch.
Finish == /\ phase="finish" /\ phase'="done"      \* Start a fresh read after the transaction ends.
          /\ name'=IF Abort THEN "John" ELSE name \* The prior version still names John.
          /\ flag'=IF Abort THEN "true" ELSE flag \* Only an old row gets the lens again.
          /\ UNCHANGED <<route,supplied,id>>       \* The original ID must still identify the result.
Next == Fetch \/ Patch \/ Finish                    \* Fetch, patch and settle exactly once.
\* Check both the staged result and the committed or discarded state independently.
INV_Save == /\ id=1                               \* Save returns the original ID.
            /\ (phase="finish" => flag=(IF supplied="absent" THEN "true" ELSE supplied)) \* Before commit.
            /\ (phase="done" => name=(IF route="discard" THEN "John" ELSE "Jane")) \* Check visibility.
            /\ (phase="done" => flag=(IF route="discard" \/ supplied="absent" THEN "true" ELSE supplied)) \* Read after commit.
Spec == Init /\ [][Next]_vars  \* Begin with the old row and follow the save through its transaction.
================================================================================
