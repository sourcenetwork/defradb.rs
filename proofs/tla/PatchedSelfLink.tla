------------------------- MODULE PatchedSelfLink -------------------------
\* Rust: crates/database/db/src/definition/patch/mod.rs self_kind, prepare_changed
\* Rust: crates/database/db/src/definition/patch/store.rs store_new_version
\* Person has a mentor and a mentee, both added by one patch. The first
\* link must survive restart. A second link to the same mentor must fail
\* unless the other end is a list. A sibling's field is not a local end.
EXTENDS Naturals                                         \* track the number of indexes and links
CONSTANT Mode                                            \* isolate one broken decision per run
VARIABLES target, other, primary, phase, indexes, key, links  \* the patch and its durable result
vars == <<target,other,primary,phase,indexes,key,links>>   \* complete state across opens
Init == /\ target \in {"local","external","sibling"}       \* empty self, named target, nonempty set reference
        /\ other \in {"one","many","missing"}            \* opposite side in the target definition
        /\ primary \in BOOLEAN                           \* examine each side of the relation
        /\ phase = "patch" /\ indexes = 0 /\ key = "" /\ links = 0 \* no relation on the previous version
Expected == primary /\ other = "one"                     \* only a primary with a singular opposite qualifies
Patch == /\ phase = "patch"                              \* resolve before publishing the schema
         /\ LET endKind == CASE target = "local" /\ Mode = "Old" -> "missing"  \* old host had no opposite
                             [] target = "sibling" /\ Mode = "Sibling" -> "one" \* a local decoy would mislead us
                             [] target = "external" /\ Mode = "External" -> "missing" \* preserve ordinary lookups
                             [] OTHER -> other             \* inspect the correct collection
                ensure == (primary \/ Mode = "Secondary")  \* ignore the non-primary side
                          /\ (endKind = "one" \/ (Mode = "Array" /\ endKind = "many") \* never constrain a list
                              \/ (Mode = "Scalar" /\ endKind = "missing")) \* a backing scalar is not an end
            IN /\ indexes' = IF ensure THEN (IF Mode = "Double" THEN 2 ELSE 1) ELSE 0 \* exactly one index
               /\ key' = IF ensure THEN (IF Mode = "Field" THEN "mentor" ELSE "_mentorID") ELSE "" \* physical key
         /\ phase' = "write" /\ UNCHANGED <<target,other,primary,links>> \* expose the patched schema
Write == /\ phase = "write" /\ links' = 1                \* the first link is allowed
         /\ phase' = "restart" /\ UNCHANGED <<target,other,primary,indexes,key>> \* persist the relationship
Open == /\ phase = "restart" /\ phase' = "second"        \* reopen before the second write
        /\ indexes' = IF Mode = "Lose" THEN 0 ELSE indexes \* keep the index across restart
        /\ UNCHANGED <<target,other,primary,key,links>>    \* reload the same link and key
Second == /\ phase = "second" /\ Mode # "Stop"           \* attempt a conflicting write
          /\ links' = IF indexes = 1 /\ Mode # "Bypass" THEN links ELSE links + 1 \* check existing ID
          /\ phase' = "done" /\ UNCHANGED <<target,other,primary,indexes,key>> \* successful and failed writes finish
Next == Patch \/ Write \/ Open \/ Second                    \* one patch, two writes and a restart
INV_Unique == /\ (phase # "done" => ENABLED Next)          \* the second write must be attempted
              /\ (phase # "patch" =>                      \* the index is visible immediately and after restart
                    /\ indexes = (IF Expected THEN 1 ELSE 0) \* exactly one when needed
                    /\ key = (IF Expected THEN "_mentorID" ELSE "")) \* enforce the backing ID
              /\ (phase = "done" => links = (IF Expected THEN 1 ELSE 2)) \* reject exactly the duplicate
Spec == Init /\ [][Next]_vars                            \* check the original link and the next claim after reopening
================================================================================
