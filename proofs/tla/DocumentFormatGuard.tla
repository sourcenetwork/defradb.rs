------------------------- MODULE DocumentFormatGuard -------------------------
\* A node opens a shared or owned store or reloads its collections. Startup
\* must never write to a newer layout, prefer its document error over an
\* incompatible index, skip a required migration or convert a current store.
\* Rust: crates/database/db/src/definition/migration/document_parts.rs
\* `check_document_format`, `migrate_document_parts`
\* Rust: crates/database/db/src/database/mod.rs finish_open
\* Rust: crates/database/db/src/collection/ops/mod.rs
\* `load_collections`, `load_compatible_collections`
\* Rust: crates/database/db/src/definition/migration/format.rs check_index_format
\* A store may need catalog repairs, but even loading the catalog can
\* write keys. Refuse a newer index first, then a newer document layout,
\* before loading on either open path or a direct collection reload.
EXTENDS Naturals                                                    \* 0 missing, 1 older, 2 current, 3 future.
CONSTANT Mode                                                       \* Break one compatibility decision.
VARIABLES phase, original, entry, populated, stamp, writes, opened, newerIndex, refusal \* Keep both formats and the observed error.
vars == <<phase,original,entry,populated,stamp,writes,opened,newerIndex,refusal>> \* One store and one entry point.
Init == /\ phase="check" /\ original \in 0..3 /\ populated \in BOOLEAN \* Include empty stores with no recovery work.
        /\ entry \in {"shared","owned","reload"} /\ newerIndex \in BOOLEAN \* Either layout may be too new.
        /\ stamp=original /\ writes={} /\ opened=FALSE /\ refusal="none" \* No writes yet.
RejectIndex == newerIndex /\ ~(Mode="IndexReload" /\ entry="reload") \* Both open and reload check the index.
                          /\ ~(Mode="Order" /\ original=3)         \* Report an incompatible index first.
Accept == IF original=3 THEN Mode="Future" \/ (entry="shared" /\ Mode="Shared") \/ (~populated /\ Mode="Empty") \* No exemptions.
                                   \/ (entry="reload" /\ Mode="Reload") \* A reload can write too.
          ELSE ~(Mode="Missing" /\ original=0)                       \* Unstamped documents are legacy data.
Check == /\ phase="check"                                           \* Perform both checks before catalog access.
         /\ refusal'=(IF RejectIndex THEN "index" ELSE IF Accept THEN "none" ELSE "document") \* First incompatible format wins.
         /\ phase'=(IF refusal'="none" THEN "load" ELSE "done")    \* Refusals stop here.
         /\ writes'=(IF Mode="Late" THEN {"recovery"} ELSE {})      \* A premature repair is observable.
         /\ UNCHANGED <<stamp,entry,populated,opened,original,newerIndex>> \* Never rewrite a stamp during validation.
Load == /\ phase="load"                                             \* Loading may repair a legacy index.
        /\ phase'=(IF entry="reload" THEN "done" ELSE "recover")   \* Only startup runs recovery.
        /\ writes'=writes \cup {"load"}                             \* Record catalog work.
        /\ UNCHANGED <<stamp,entry,populated,opened,original,newerIndex,refusal>> \* No conversion yet.
Recover == /\ phase="recover" /\ phase'="open"                      \* Resume startup after loading.
           /\ writes'=writes \cup {"recovery"}                      \* Recovery can modify keys.
           /\ UNCHANGED <<stamp,entry,populated,opened,original,newerIndex,refusal>> \* Preserve the migration decision.
Convert == IF Mode="Current" THEN TRUE ELSE stamp<2 /\ Mode#"Skip" \* Only missing and older stamps need conversion.
Open == /\ phase="open" /\ phase'="done" /\ opened'=TRUE           \* Startup finishes.
        /\ stamp'=(IF Convert THEN 2 ELSE stamp)                     \* Publish the supported layout.
        /\ writes'=(IF Convert THEN writes \cup {"conversion"} ELSE writes) \* Make needless conversions observable.
        /\ UNCHANGED <<entry,populated,original,newerIndex,refusal>>  \* The input and decision are fixed.
Next == Check \/ Load \/ Recover \/ Open                                \* Advance one stage at a time.
\* Refused stores are unchanged. Compatible reloads load only; opens also recover and migrate if necessary.
INV_Open == /\ ((newerIndex \/ original=3) => stamp=original /\ writes={} /\ ~opened) \* No repair before refusal.
            /\ (phase="done" => refusal=(IF newerIndex THEN "index" ELSE IF original=3 THEN "document" ELSE "none")) \* Correct error precedence.
            /\ (phase="done" /\ ~newerIndex /\ original<3 /\ entry#"reload" => opened /\ stamp=2 /\ ("conversion" \in writes)=(original<2)) \* Upgrade older data once.
            /\ (phase="done" /\ ~newerIndex /\ original<3 /\ entry="reload" => ~opened /\ stamp=original /\ writes={"load"}) \* Reload never starts a conversion.
Spec == Init /\ [][Next]_vars                                          \* Include pauses between steps.
================================================================================
