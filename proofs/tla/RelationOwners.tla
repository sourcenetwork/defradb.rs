--------------------------- MODULE RelationOwners ------------------------------
\* crates/foundation/schema/src/relation.rs finalize_relations and finalize_relations_hashmap.
\* Rust: finalize_relations and finalize_relations_hashmap. A completed field
\* edit may remain on failure; no key or collection identity can disappear.
EXTENDS Naturals                                          \* Two ordered collection identities.
CONSTANT Fault                                            \* An incorrect return path.
VARIABLES hashed, failure, keys, phase, active, result       \* Map form, first rejected index, map, cursor, status.
vars == <<hashed, failure, keys, phase, active, result>>     \* Complete state.
Original == {<<1, "posts">>, <<2, "users">>}               \* Bind identities to the keys.
Init == /\ hashed \in BOOLEAN /\ failure \in {1, 2, 3}      \* Three means both collections succeed.
        /\ keys = Original /\ active = 1 /\ result = "pending" /\ phase = "work" \* Initial ownership.
Step == /\ phase = "work" /\ active < 3 /\ active # failure \* Successful edit advances the cursor.
        /\ active' = active + 1 /\ UNCHANGED <<keys, result, phase>> \* No identity change.
Return == /\ phase = "work" /\ (active = failure \/ active = 3) \* Stop at first refusal or end.
          /\ keys' = CASE Fault = "drain" /\ hashed /\ active < 3 -> {} \* Hash map not refilled.
                       [] Fault = "remove" /\ active < 3 -> {p \in keys : p[1] # active} \* Current entry lost.
                       [] OTHER -> keys                    \* Return every entry on error too.
          /\ result' = IF active = 3 \/ Fault = "ignore" THEN "ok" ELSE "error" \* Preserve the original failure.
          /\ phase' = "done" /\ UNCHANGED active            \* Return to caller.
Next == (Step \/ Return) /\ UNCHANGED <<hashed, failure>>   \* Fixed map type and failure point.
\* Both return paths keep every entry and report the actual status.
INV_Owners == phase = "done" => (keys = Original /\ (result = "ok") = (failure = 3)) \* Identity and status.
Spec == Init /\ [][Next]_vars                              \* No work after return.
=============================================================================
