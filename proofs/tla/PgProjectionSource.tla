--------------------- MODULE PgProjectionSource ---------------------
\* A client asks for two columns and can rename either one. Both positions
\* must keep their original values and types. If ORDER BY uses one label
\* for two different sources, Describe can still report the two columns.
\* Execute must then refuse the sort without sending a row. A GROUP BY
\* without an aggregate or HAVING still uses the ordinary projection.
\* If both arms read matching sources, the left list gives the set its headings and types.
\* Rust: crates/database/pg-compat/src/bridge/dml.rs
\* `describe_target`, `uses_aggregate_path`, `translate_query`.
\* Rust: crates/database/pg-compat/src/handler/query_set_ops.rs
\* `translate_set_arm`, `handle_set_operation`.
\* Rust: crates/database/pg-compat/src/handler/mod.rs
\* `translation_error`.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs
\* `translate_projection`, `projection_fields`, `translate_order`.
\* Rust: crates/database/pg-compat/src/encode.rs
\* `projection_schema`, `encode_projection`.
EXTENDS Naturals, Sequences \* Number the two output positions in SQL order.
CONSTANT Mode \* Break exactly one decision in each negative run.
VARIABLES shape, src, label, phase, header, resultHeader, row, qualified, orderKey \* Request, descriptions, execution.
vars == <<shape, src, label, phase, header, resultHeader, row, qualified, orderKey>> \* All state in the exchange.
TypeOf == <<"text", "int", "unknown">> \* Only the first two names belong to stored columns.
ValueOf == <<"Oslo", "47", "missing">> \* The third name is legal as an alias but not as a source.
Init == /\ src \in [1..2 -> 1..2] \* Both positions may read the same column.
        /\ shape \in {"plain", "group", "set"} \* Group has no aggregate or HAVING. Set uses ordinary arms.
        /\ label \in [1..2 -> 1..3] \* Output names after folding, from the left arm for a set.
        /\ qualified \in BOOLEAN /\ orderKey = 0 \* Try ORDER BY code and ORDER BY p.code before resolving either.
        /\ phase = "bound" /\ header = <<>> /\ resultHeader = <<>> /\ row = <<>> \* No data has been sent.
Matches == {i \in 1..2 : label[i] = 2} \* Which output headings have the name used for ordering?
Sources == {src[i] : i \in Matches} \* Count distinct sources, not repeated requests for one value.
Ambiguous == 42702 \* The SQLSTATE for an ambiguous column, never a valid stored column.
Expected == IF shape = "set" THEN 0 \* No sort on the set result.
            ELSE IF qualified \/ Sources = {} THEN 2 \* A qualified name or a missing output label names the input.
            ELSE IF Sources = {1,2} THEN Ambiguous ELSE CHOOSE s \in Sources : TRUE \* A unique source wins, even twice.
Lookup == IF shape = "set" THEN 0 ELSE \* Only single-table queries resolve ORDER BY here.
          CASE (qualified /\ Mode # "Qualified") \/ Matches = {} -> 2 \* Normally bypass aliases for qualified input.
             [] Mode = "IgnoreAlias" -> 2 \* Deliberately miss an unqualified alias.
             [] OTHER -> IF Matches = {1,2} /\ Mode # "Ambiguous" \* Inspect both matching output positions.
                            /\ (src[1] # src[2] \/ Mode = "Repeated") \* Two distinct sources are the actual conflict.
                         THEN Ambiguous ELSE IF 1 \in Matches THEN src[1] ELSE src[2] \* Reject or return the matching field.
WrongType == Mode = "Oid" \/ (Mode = "Group" /\ shape = "group") \* Look up types by label everywhere or just for a group.
             \/ (Mode = "SetOid" /\ shape = "set") \* Lose source information only when describing a set.
Slots == IF src[1] = src[2] /\ (Mode = "Collapse" \/ (Mode = "Set" /\ shape = "set")) \* A broken encoder reuses the shorter fetch list.
         THEN 1..1 ELSE 1..2 \* Normally every SQL position survives.
Describe == /\ phase = "bound" \* Statement and portal share one description of the projection, not its sort.
            /\ phase' = IF Mode = "Early" /\ Lookup = Ambiguous THEN "refused" ELSE "described" \* Only a bug rejects during Describe.
            /\ header' = [i \in 1..2 |-> <<IF Mode = "Header" THEN src[i] ELSE label[i], \* Print each requested heading.
                                           TypeOf[IF WrongType THEN label[i] ELSE src[i]]>>] \* Describe its stored type.
            /\ UNCHANGED <<shape, src, label, resultHeader, row, qualified, orderKey>> \* There is no row or order binding yet.
Execute == /\ phase = "described" \* Translation resolves the order at execution.
           /\ orderKey' = IF Lookup = Ambiguous /\ Mode = "State" THEN 42601 ELSE Lookup \* A bad error mapping reports a syntax error.
           /\ resultHeader' = IF Lookup = Ambiguous THEN <<>> ELSE \* An error is not a query result.
                              [i \in Slots |-> <<label[i], TypeOf[src[i]]>>] \* The encoder builds the wire fields independently.
           /\ phase' = IF Lookup = Ambiguous THEN "refused" ELSE "done" \* Do not guess between different sources.
           /\ row' = IF Lookup = Ambiguous /\ Mode # "Leak" THEN <<>> ELSE \* A failed sort yields no row.
                     [i \in Slots |-> \* Preserve repeated positions.
                         ValueOf[IF Mode = "Label" THEN label[i] ELSE src[i]]] \* A label is never a fetch key.
           /\ UNCHANGED <<shape, src, label, header, qualified>> \* The previously described columns stay in position.
\* Describe reports both fields. Execute either refuses an ambiguous order without a row or sends both source values.
INV_Source == /\ phase # "bound" => header = [i \in 1..2 |-> <<label[i], TypeOf[src[i]]>>] \* The schema never depends on sorting.
              /\ phase = "described" => orderKey = 0 /\ row = <<>> \* Describe has not attempted execution.
              /\ phase \in {"done","refused"} => orderKey = Expected \* Check the distinct sources at execution.
              /\ phase \in {"done","refused"} => (phase = "refused") = (Expected = Ambiguous) \* Reject only genuine ambiguities.
              /\ phase = "refused" => row = <<>> \* No partial data after a sort error.
              /\ phase = "done" => resultHeader = header \* The executed columns agree with both descriptions.
              /\ phase = "done" => row = [i \in 1..2 |-> ValueOf[src[i]]] \* Execute by the same source.
Spec == Init /\ [][Describe \/ Execute]_vars \* End at a refusal or a complete response.
=====================================================================
