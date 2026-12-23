-------------------------- MODULE IndexDirection --------------------------
\* A request is checked, then either refused without residue or allowed to stage an index.
\* Autocommit reports permission refusals before kind errors; CLI parsing checks shape first.
\* Kind classification is pure: the ordering modeled here is the observable refusal order.
\* Rust: crates/surfaces/http/src/handlers/index/go_api.rs go_create_index;
\* crates/database/db/src/index/client.rs DB::create_index_as;
\* crates/database/db/src/index/manager/mod.rs IndexManager::requested_kind;
\* crates/entry-points/cli/src/commands/client/index.rs IndexNewArgs::indexed_fields.
EXTENDS Naturals
\* Each switch removes one safety rule, making its own RED counterexample.
CONSTANTS AuthFirst, DirectionGuard, NoResidue, ShapeFirst
\* Request fields, checked status, response, publication and parser result.
VARIABLES request, checked, response, staged, parsed
\* All state used by the next-state relation.
vars == <<request, checked, response, staged, parsed>>
\* Pick permissions, kind, direction, another kind error, segment count and valid order.
Init == /\ request \in BOOLEAN \X BOOLEAN \X BOOLEAN \X BOOLEAN \X BOOLEAN \X {1,2,3} \X BOOLEAN
        /\ checked = FALSE /\ response = "none" /\ staged = FALSE /\ parsed = "none"
\* Existing invalid kinds keep their precedence within kind validation.
Kind == IF request[5] THEN "kind" ELSE
        IF request[3] /\ request[4] /\ DirectionGuard THEN "direction" ELSE "ok"
\* Collection permission is checked before index creation permission.
Auth == IF ~request[1] THEN "get" ELSE IF ~request[2] THEN "create" ELSE "ok"
\* The HTTP mutant exposes a kind error to a caller who should be denied.
Reply == IF ~AuthFirst /\ Kind # "ok" THEN Kind ELSE IF Auth # "ok" THEN Auth ELSE Kind
\* The CLI mutant examines an invalid order before noticing an extra colon.
Parse == IF request[6] > 2 /\ ShapeFirst THEN "malformed" ELSE
         IF request[6] > 1 /\ ~request[7] THEN "order" ELSE
         IF request[6] > 2 THEN "malformed" ELSE "ok"
\* Validation decides the response and only an accepted request may stage a definition.
Check == /\ ~checked /\ checked' = TRUE /\ response' = Reply /\ parsed' = Parse
         /\ staged' = (Reply = "ok" \/ (~NoResidue /\ Reply = "direction"))
         /\ UNCHANGED request
\* Execution can check once or pause, without inventing any second commit.
Next == Check \/ UNCHANGED vars
\* Denied callers see the appropriate authorization error before any kind error.
INV_Authorization == checked /\ Auth # "ok" => response = Auth
\* A descending vector with no earlier kind error cannot be accepted.
INV_Direction == checked /\ Auth = "ok" /\ ~request[5] /\ request[3] /\ request[4] => response = "direction"
\* A refused creation cannot leave a staged definition.
INV_NoResidue == checked /\ response # "ok" => ~staged
\* An extra colon always wins over an invalid order.
INV_Shape == checked /\ request[6] > 2 => parsed = "malformed"
\* This safety model permits a pause at either stage.
Spec == Init /\ [][Next]_vars
=============================================================================
