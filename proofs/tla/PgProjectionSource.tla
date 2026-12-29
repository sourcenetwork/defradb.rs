--------------------- MODULE PgProjectionSource ---------------------
\* A client asks for two columns and can rename either one. Both positions
\* must keep their original values and types. If ORDER BY uses one label
\* for two different sources, the server must refuse rather than guess.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs translate_projection, projection_fields, translate_order
\* Rust: crates/database/pg-compat/src/encode.rs projection_schema, encode_projection
EXTENDS Naturals, Sequences \* Number the two output positions in SQL order.
CONSTANT Mode \* Break exactly one decision in each negative run.
VARIABLES src, label, phase, header, row, qualified, orderKey \* The request, binding and response.
vars == <<src, label, phase, header, row, qualified, orderKey>> \* All state in the exchange.
TypeOf == <<"text", "int", "unknown">> \* Only the first two names belong to stored columns.
ValueOf == <<"Oslo", "47", "missing">> \* The third name is legal as an alias but not as a source.
Init == /\ src \in [1..2 -> 1..2] \* Both positions may read the same column.
        /\ label \in [1..2 -> 1..3] \* An alias can also coincide with another source.
        /\ qualified \in BOOLEAN /\ orderKey = 0 \* Try ORDER BY code and ORDER BY p.code before resolving either.
        /\ phase = "bound" /\ header = <<>> /\ row = <<>> \* The SQL list is known but no data has been sent.
Matches == {i \in 1..2 : label[i] = 2} \* Which output headings have the name used for ordering?
Sources == {src[i] : i \in Matches} \* Count distinct sources, not repeated requests for one value.
Ambiguous == 3 \* A refusal marker, never a valid stored column.
Expected == IF qualified \/ Sources = {} THEN 2 \* A qualified name or a missing output label names the input.
            ELSE IF Sources = {1,2} THEN Ambiguous ELSE CHOOSE s \in Sources : TRUE \* A unique source wins, even twice.
Lookup == CASE (qualified /\ Mode # "Qualified") \/ Matches = {} -> 2 \* Normally bypass aliases for qualified input.
             [] Mode = "IgnoreAlias" -> 2 \* Deliberately miss an unqualified alias.
             [] OTHER -> IF Matches = {1,2} /\ Mode # "Ambiguous" \* Inspect both matching output positions.
                            /\ (src[1] # src[2] \/ Mode = "Repeated") \* Two distinct sources are the actual conflict.
                         THEN Ambiguous ELSE IF 1 \in Matches THEN src[1] ELSE src[2] \* Reject or return the matching field.
Describe == /\ phase = "bound" /\ orderKey' = Lookup \* Resolve ordering before announcing any result columns.
            /\ phase' = IF Lookup = Ambiguous THEN "refused" ELSE "described" \* A failed order check cannot reach Execute.
            /\ header' = IF Lookup = Ambiguous THEN <<>> ELSE \* No header on the error path.
                         [i \in 1..2 |-> <<IF Mode = "Header" THEN src[i] ELSE label[i], \* Print the requested heading.
                                           TypeOf[IF Mode = "Oid" THEN label[i] ELSE src[i]]>>] \* Describe the stored type.
            /\ UNCHANGED <<src, label, row, qualified>> \* No row during Describe.
Execute == /\ phase = "described" /\ phase' = "done" \* Only a valid description may produce a row.
           /\ row' = [i \in 1..(IF Mode = "Collapse" /\ src[1] = src[2] THEN 1 ELSE 2) |-> \* Preserve repeated positions.
                         ValueOf[IF Mode = "Label" THEN label[i] ELSE src[i]]] \* A label is never a fetch key.
           /\ UNCHANGED <<src, label, header, qualified, orderKey>> \* Keep the promised order and header.
\* A conflicting order name yields no data; otherwise every position has the requested heading and its source's type and value.
INV_Source == /\ phase # "bound" => orderKey = Expected \* Compare the lookup with the set of distinct sources.
              /\ phase # "bound" => (phase = "refused") = (Expected = Ambiguous) \* Reject just the genuine ambiguities.
              /\ phase = "refused" => header = <<>> /\ row = <<>> \* A rejected query has no partial result.
              /\ phase \in {"described", "done"} => header = [i \in 1..2 |-> <<label[i], TypeOf[src[i]]>>] \* Describe by source.
              /\ phase = "done" => row = [i \in 1..2 |-> ValueOf[src[i]]] \* Execute by the same source.
Spec == Init /\ [][Describe \/ Execute]_vars \* End at a refusal or a complete response.
=====================================================================
