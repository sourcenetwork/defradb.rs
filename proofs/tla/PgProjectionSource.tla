--------------------- MODULE PgProjectionSource ---------------------
\* A client asks for two columns and can rename either one. Both positions
\* must keep their original values and types. If ORDER BY uses one label
\* for two different sources, Describe can still report the two columns.
\* Execute must then refuse the sort without sending a row.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs describe_target, translate_query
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
Describe == /\ phase = "bound" \* A single-table statement describes its projection, not its sort.
            /\ phase' = IF Mode = "Early" /\ Lookup = Ambiguous THEN "refused" ELSE "described" \* Only a bug rejects during Describe.
            /\ header' = [i \in 1..2 |-> <<IF Mode = "Header" THEN src[i] ELSE label[i], \* Print each requested heading.
                                           TypeOf[IF Mode = "Oid" THEN label[i] ELSE src[i]]>>] \* Describe its stored type.
            /\ UNCHANGED <<src, label, row, qualified, orderKey>> \* There is no row or order binding yet.
Execute == /\ phase = "described" /\ orderKey' = Lookup \* Translation resolves the order at execution.
           /\ phase' = IF Lookup = Ambiguous THEN "refused" ELSE "done" \* Do not guess between different sources.
           /\ row' = IF Lookup = Ambiguous /\ Mode # "Leak" THEN <<>> ELSE \* A failed sort yields no row.
                     [i \in 1..(IF Mode = "Collapse" /\ src[1] = src[2] THEN 1 ELSE 2) |-> \* Preserve repeated positions.
                         ValueOf[IF Mode = "Label" THEN label[i] ELSE src[i]]] \* A label is never a fetch key.
           /\ UNCHANGED <<src, label, header, qualified>> \* The previously described columns stay in position.
\* Describe reports both fields. Execute either refuses an ambiguous order without a row or sends both source values.
INV_Source == /\ phase # "bound" => header = [i \in 1..2 |-> <<label[i], TypeOf[src[i]]>>] \* The schema never depends on sorting.
              /\ phase = "described" => orderKey = 0 /\ row = <<>> \* Describe has not attempted execution.
              /\ phase \in {"done","refused"} => orderKey = Expected \* Check the distinct sources at execution.
              /\ phase \in {"done","refused"} => (phase = "refused") = (Expected = Ambiguous) \* Reject only genuine ambiguities.
              /\ phase = "refused" => row = <<>> \* No partial data after a sort error.
              /\ phase = "done" => row = [i \in 1..2 |-> ValueOf[src[i]]] \* Execute by the same source.
Spec == Init /\ [][Describe \/ Execute]_vars \* End at a refusal or a complete response.
=====================================================================
