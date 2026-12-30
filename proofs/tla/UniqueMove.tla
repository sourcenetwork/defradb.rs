--------------------------- MODULE UniqueMove ---------------------------
\* Two users can share an old value after a merge. Only the winner owns its slot.
\* A move must keep the winner, check the destination first and isolate nulls.
\* Rust: crates/engine/storage/src/index/unique.rs UniqueIndex::update and remove_entry.
CONSTANT Fault                                            \* Break just one rule.
VARIABLES source, target, phase, old, dest, nulls, refused \* Starting owners and transaction state.
vars == <<source, target, phase, old, dest, nulls, refused>> \* Every part of the state.
Owners == {"free", "writer", "other"}                      \* An ordinary value has at most one owner.
Init == /\ source \in Owners \cup {"null"}                 \* A null instead gets per-user entries.
        /\ target \in Owners                              \* Try each destination owner.
        /\ old = source                                   \* The source starts untouched.
        /\ dest = target                                  \* The destination starts untouched.
        /\ nulls = {"writer", "other"}                    \* Both users have a private null key.
        /\ refused = FALSE                                \* The check has not run yet.
        /\ phase = "check"                                \* Start with the new value.
Check == /\ phase = "check"                               \* Validate before freeing the old slot.
         /\ refused' = (target = "other" /\ Fault # "steal") \* Another holder must block the move.
         /\ phase' = "remove"                             \* Decide what, if anything, to release.
         /\ UNCHANGED <<source, target, old, dest, nulls>>  \* This is just a read.
Remove == /\ phase = "remove"                             \* Release only an admitted writer's entry.
          /\ old' = IF (~refused \/ Fault = "early") /\    \* An early delete can damage a refused move.
                       (old = "writer" \/ (Fault = "erase" /\ old = "other")) \* Do not erase the winner.
                    THEN "free" ELSE old                  \* Leave the other ordinary slots alone.
          /\ nulls' = IF ~refused /\ source = "null" THEN \* A null key includes the document ID.
                         IF Fault = "nulls" THEN {} ELSE {"other"} \* Only one should disappear.
                      ELSE nulls                          \* Ordinary moves never touch these keys.
          /\ phase' = "save"                              \* The last step publishes the new holder.
          /\ UNCHANGED <<source, target, dest, refused>>    \* Keep the original inputs and decision.
Save == /\ phase = "save"                                 \* Apply the prior decision.
        /\ dest' = IF refused THEN dest ELSE "writer"      \* Only a successful writer gets the slot.
        /\ phase' = "done"                                \* A fresh transaction can observe the result.
        /\ UNCHANGED <<source, target, old, nulls, refused>> \* No further source changes.
Next == Check \/ Remove \/ Save                             \* Move in storage order, then finish.

\* An occupied destination refuses without damage; success moves only the writer's entry.
INV_Move == phase = "done" =>                             \* Compare the result to the starting owners.
    /\ refused = (target = "other")                        \* No theft and no spurious refusal.
    /\ dest = IF target = "other" THEN target ELSE "writer" \* Preserve or install the right holder.
    /\ old = IF target # "other" /\ source = "writer" THEN "free" ELSE source \* Protect the winner.
    /\ nulls = IF target # "other" /\ source = "null" THEN {"other"} \* Remove only our own null.
               ELSE {"writer", "other"}                   \* Otherwise leave both null entries.
Spec == Init /\ [][Next]_vars                              \* A pause changes no state.
=============================================================================
