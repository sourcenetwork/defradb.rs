------------------------- MODULE DocumentIdIndex -------------------------
\* A writer stores two documents in reverse public order. An old store can
\* still have null keys. Opening it, moving an owed row and deleting a row
\* must keep exactly the public names, never the local numbers or stale keys.
\* Rust: crates/database/db/src/index/manager/value_extraction.rs index_field_values,
\* crates/database/db/src/index/manager/live.rs get_for_index,
\* crates/database/db/src/index/manager/read.rs read_index,
\* crates/database/db/src/index/deferred/drain.rs apply and
\* crates/database/db/src/definition/migration/format.rs rebuild_indexes_owed.
EXTENDS Naturals  \* Compare format numbers and ID order.
CONSTANT Fault  \* Each red run changes one choice below.
VARIABLES version, kind, keys, phase, rebuilt  \* Store layout, column, entries and progress.
vars == <<version, kind, keys, phase, rebuilt>>  \* One snapshot.
Docs == {1,2}  \* Local numbers in creation order.
Id(d) == 30 - 10*d  \* The first name sorts after the second.
IsId == kind = "id"  \* Only this column uses the public name.
Expected(d) == IF IsId THEN Id(d) ELSE 0  \* Zero is the absent ordinary field's null.
Term(d,source) ==  \* A short-ID read needs a mapping; a live write already has a name.
    IF ~IsId /\ Fault # "Ordinary" THEN 0  \* Keep nullable fields nullable.
    ELSE IF source = "missing" /\ Fault # "Missing" THEN 99  \* No ID is not a null entry.
    ELSE IF Fault = "MapOnly" THEN 0  \* Wrongly read the ID from the bag of fields.
    ELSE IF Fault = source THEN 0  \* Forget the mapping on this route alone.
    ELSE Id(d)  \* The real public value.
Rows(source) == {<<Term(d,source),d>> : d \in Docs}  \* The second component is the owner.
Wanted(ds) == {<<Expected(d),d>> : d \in ds}  \* Exactly these documents should be visible.
Stale == (version < 9 /\ IsId) \/ (version < 8 /\ kind = "json")  \* Independent upgrade debts.
Plan ==  \* Decide which indexes get a fresh walk.
    \/ (version < 9 /\ IsId /\ Fault # "SkipId")  \* Replace obsolete identity keys.
    \/ (version < 8 /\ kind = "json" /\ Fault # "SkipJson")  \* Preserve the earlier repair.
    \/ Fault = "All"  \* Wrongly rebuild unrelated indexes.
\* UniqueSurvivor models the additional unique-slot repair through version 9.
Init == /\ version \in {5,7,8,9,10}  \* Column encoding boundaries and current stores.
        /\ kind \in {"id","ordinary","json"}  \* An ID, a nullable field or older JSON.
        /\ keys = IF Stale THEN {<<0,1>>,<<0,2>>} ELSE Rows("live")  \* Old or live keys.
        /\ phase = "open" /\ rebuilt = FALSE  \* No repair yet.
Open == /\ phase = "open"  \* Before queries can see the index.
        /\ rebuilt' = Plan  \* Remember the rebuild choice.
        /\ keys' = IF Plan THEN Rows("backfill") \cup (IF Fault = "NoClear" THEN keys ELSE {}) ELSE keys  \* Clear, then write again.
        /\ phase' = "read" /\ UNCHANGED <<version,kind>>  \* The overlay can now serve reads.
Move(from,to) ==  \* The owed counter changes, not its sibling identity.
        /\ phase = from  \* First read the overlay, then drain it.
        /\ keys' = Rows(from)  \* Project just the identity or nullable column.
        /\ phase' = to /\ UNCHANGED <<version,kind,rebuilt>>  \* One step forward.
Delete == /\ phase = "delete"  \* Remove only the first document.
          /\ keys' = keys \ {<<Term(1,"delete"),1>>}  \* Use the write's exact term.
          /\ phase' = "done" /\ UNCHANGED <<version,kind,rebuilt>>  \* The survivor remains.
Next == Open \/ Move("read","drain") \/ Move("drain","delete") \/ Delete  \* One full lifecycle.
Spec == Init /\ [][Next]_vars  \* Pausing cannot change the store.
\* A missing ID is an error only for an identity column.
INV_Missing == Term(1,"missing") = (IF IsId THEN 99 ELSE 0)  \* No fake identity.
\* Only indexes with stale encodings need format work.
INV_Plan == phase # "open" => rebuilt = Stale  \* No skipped or extra walk.
\* Every visible key has the right owner, with no duplicate null left behind.
INV_Rows == phase # "open" => keys = Wanted(IF phase = "done" THEN {2} ELSE Docs)  \* Check every step.
=============================================================================
