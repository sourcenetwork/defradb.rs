--------------------------- MODULE LensInventory ---------------------------
\* A CLI user lists the lenses stored by a node. The response must name the inventory.
\* An absent member or a wrong type must never look like a successful empty listing.
\* Every stored ID and module must survive. An explicit null still means an empty map.
\* Rust: crates/entry-points/cli/src/commands/client/http_client/definitions.rs
\* `list_lenses`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, reply, result                          \* Track one request and the observable outcome.
vars == <<phase, reply, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ reply \in {"missing", "array", "wrong", "null", "empty", "full"}  \* Distinguish outer shape and member type.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<reply>>                                \* The same request supplies the answer.
        /\ result' = CASE reply = "missing" /\ Fault = "missing" -> "{}"  \* Invent an empty result for an unrelated object.
                       [] reply = "array" /\ Fault = "array" -> "{}"      \* Ignore the outer array.
                       [] reply = "wrong" /\ Fault = "wrong" -> "{}"      \* Ignore an ill-typed member.
                       [] reply = "null" /\ Fault = "null" -> "error"     \* Lose compatibility with explicit null.
                       [] reply = "empty" /\ Fault = "empty" -> "error"   \* Mistake an empty map for absence.
                       [] reply = "full" -> IF Fault = "drop" THEN "A:1" ELSE "A:1,B:2"  \* Keep both IDs and modules.
                       [] reply \in {"null", "empty"} -> "{}"              \* Only explicit emptiness succeeds.
                       [] OTHER -> "error"                              \* Print no fabricated map.
\* No listing can succeed without a member, and supplied entries must be preserved.
INV_Inventory == phase = "done" =>                         \* Only a finished request has a result.
    result = CASE reply = "full" -> "A:1,B:2"                     \* The complete inventory is observable.
                [] reply \in {"missing", "array", "wrong"} -> "error"    \* Invalid responses fail the command.
                [] OTHER -> "{}"                                       \* Both empty representations work.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
