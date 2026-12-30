------------------------- MODULE VersionDeleteScope -------------------------
\* A client asks the HTTP handler to delete one or two collection versions.
\* The batch commits on its own. A nonempty transaction header must stop it
\* before the service runs, even for a malformed ID. No version may disappear
\* on refusal or when the client discards the transaction. A missing or empty
\* header must allow the batch to delete all and only the requested versions.
\* Rust: crates/surfaces/http/src/handlers/collections.rs delete_collection_versions
\* Rust: crates/surfaces/http/src/handlers/txn_header.rs txn_id_from_headers
EXTENDS Naturals                                        \* Use numbers as version IDs.
CONSTANT Mode                                           \* Follow the normal rules or plant one bug.
VARIABLES phase, header, targets, refused, called, visible \* Track the stage, request, refusal, service call and versions still visible.
vars == <<phase,header,targets,refused,called,visible>>  \* These values describe one moment in the request.
Catalog == {1,2,3}                                      \* All three versions start visible; the client never asks to delete 3.
Init == /\ phase="route" /\ header \in {"absent","empty","live","malformed"} \* Start with one of four transaction header cases.
        /\ targets \in {{1},{1,2}} /\ visible=Catalog /\ called=FALSE /\ refused=FALSE \* Choose one or two targets before the handler acts.
Selected == header \in {"live","malformed"}             \* Any nonempty value counts, without parsing the ID.
Route == /\ phase="route" /\ phase'="outside"           \* Handle the request, then look from outside the transaction.
         /\ refused'=(IF Mode=header THEN ~Selected ELSE Selected) \* A header-specific bug reverses only that case's decision.
         /\ called'=(~refused' \/ Mode="Late")           \* Normally only accepted requests reach the service; Late calls it even on refusal.
         /\ visible'=(IF ~called' THEN Catalog ELSE IF Mode="Extra" THEN {} ELSE \* No call leaves all versions intact; Extra deletes everything.
                      Catalog \ (IF Mode="Split" THEN {1} ELSE targets)) \* Split deletes only version 1 instead of the whole batch.
         /\ UNCHANGED <<header,targets>>                 \* Keep the original request for comparison.
Discard == /\ phase="outside" /\ phase'="done"           \* Look again after discard, or simply look again for a standalone request.
           /\ visible'=(IF Mode="Discard" /\ Selected THEN Catalog \ targets ELSE visible) \* Only the discard bug applies refused work at this point.
           /\ UNCHANGED <<header,targets,refused,called>> \* Keep the request and the handler's decisions on record.
Next == Route \/ Discard                                 \* The current stage determines which step can run.
\* Both before and after discard, a refusal must leave every version intact and a standalone call must remove exactly its targets.
INV_Scope == phase#"route" =>                            \* Check both observations once the handler has answered.
    /\ refused=Selected /\ called=(~Selected)             \* Refuse exactly the nonempty headers and never call the service for them.
    /\ visible=(IF Selected THEN Catalog ELSE Catalog \ targets) \* Compare the remaining versions with the original request.
Spec == Init /\ [][Next]_vars                            \* Start with a fresh request and allow either a step or no change.
================================================================================
