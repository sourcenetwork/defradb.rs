------------------------ MODULE PgSetPositions ------------------------
\* A client asks for two columns, sometimes the same one twice. The server
\* checks both SELECT lists before announcing the left header. It reads the
\* rows in each list's order and only then decides which copies to send.
\* Rust: crates/database/pg-compat/src/handler/query_set_ops.rs
\* bind_set_operation, translate_set_arm, read_set_arm and apply_set_op.
EXTENDS Naturals, Sequences, FiniteSets             \* Count occurrences, including copies.
CONSTANT Mode                                      \* A red run breaks one decision.
VARIABLES op, shape, fault, phase, header, rows    \* The request, stage and observed answer.
vars == <<op, shape, fault, phase, header, rows>>  \* All the state of one exchange.
L == <<"name", "name">>                          \* Repeating a field still gives two positions.
R == IF shape = "repeat" THEN <<"title", "title">> ELSE <<"title", "name">> \* Right sources.
Labels == <<"writer", "name">>                   \* The first left field has an alias.
\* For the numeric pair, use separate symbols for the exact widening of 0.1f32 and the decimal 0.1.
Common == IF shape = "wide" THEN "widened" ELSE "Ada" \* The shared value after column conversion.
A == [name |-> Common, title |-> "Dr"]            \* A left document.
B == IF shape = "wide" THEN [name |-> "decimal", title |-> "decimal"] \* An actual double is distinct.
     ELSE [name |-> "null", title |-> "Notes"]    \* The text example has a real null.
C == [name |-> Common, title |-> Common]           \* The right document matches after widening.
Project(doc, fields) == <<doc[fields[1]], doc[fields[2]]>> \* Look up by source at each ordinal.
Left == <<Project(A, L), Project(A, L)>>           \* Two rows with the same projected key.
Right == <<Project(B, R), Project(C, R)>>          \* A distinct row and a common row.
Keys == {Left[1], Right[1], Right[2], Project(B, L)} \* All possible correct and faulty keys.
Count(seq, k) == Cardinality({i \in DOMAIN seq : seq[i] = k}) \* Count positions, not labels.
Copies(a, b) == CASE op = "all" -> a + b          \* Keep every copy for UNION ALL.
                  [] op = "union" -> IF a + b > 0 THEN 1 ELSE 0 \* Present anywhere.
                  [] op = "intersect" -> IF a > 0 /\ b > 0 THEN 1 ELSE 0 \* Present in both.
                  [] OTHER -> IF a > 0 /\ b = 0 THEN 1 ELSE 0 \* Present only on the left.
Init == /\ op \in {"all", "union", "intersect", "except"} \* Try each supported operator.
        /\ shape \in {"repeat", "reverse", "wide"} \* Try both list shapes and a mixed-precision pair.
        /\ fault \in {"ok", "width", "type", "read"} \* Either binding or reading can fail.
        /\ phase = "bind"                        \* Start before Describe.
        /\ header = <<>> /\ rows = <<>>          \* Nothing has been promised yet.
Bind == /\ phase = "bind"                        \* Check width and types before any reads.
        /\ LET valid == fault \in {"ok", "read"} \/ fault = Mode \* A mutation misses one error.
           IN /\ phase' = IF valid THEN "read" ELSE "error" \* Refuse invalid shapes.
              /\ header' = IF ~valid THEN <<>> ELSE IF Mode = "header" THEN R ELSE Labels \* Left header.
        /\ UNCHANGED <<op, shape, fault, rows>>   \* Describe produces no rows.
Read == /\ phase = "read"                        \* Execute after binding both lists.
        /\ phase' = IF fault = "read" /\ Mode # "partial" THEN "error" ELSE "done" \* Fail the whole request.
        /\ LET right == IF fault = "read" THEN <<>> ELSE \* A failed read has no usable rows.
                         CASE Mode = "names" -> <<Project(B, L), Project(C, L)>> \* Wrong source list.
                           [] Mode = "decimal" /\ shape = "wide" -> <<Right[1], Right[1]>> \* Lose the match by reading the short decimal.
                           [] OTHER -> Right      \* Use the right-hand projection.
               combined == Left \o right          \* UNION ALL concatenates the two streams.
               kept(k) == CASE op = "all" -> Count(combined, k) \* All occurrences count.
                            [] op = "union" -> IF k \in {combined[i] : i \in DOMAIN combined} THEN 1 ELSE 0 \* Insert once.
                            [] OTHER -> IF Count(Left, k) > 0 /\ ((Count(right, k) > 0) = (op = "intersect")) \* Keep left keys present for INTERSECT or absent for EXCEPT.
                                        THEN 1 ELSE 0 \* Each qualifying left key survives once.
           IN rows' = IF phase' = "error" THEN    \* An error cannot send a partial answer.
              (IF Mode = "leak" THEN Left ELSE <<>>) ELSE \* A broken server sends rows before the error.
              [k \in Keys |-> IF Mode = "copies" /\ op # "all" /\ kept(k) > 0 /\ Count(Left, k) > 1 \* Wrong: send left copies too.
                            THEN Count(Left, k) ELSE kept(k)] \* Normally send only the retained rows.
        /\ UNCHANGED <<op, shape, fault, header>> \* Execute keeps the described header.
Next == Bind \/ Read                               \* Only the next stage can run.
Spec == Init /\ [][Next]_vars                      \* Stop after the request or wait at any stage.
\* Neither width nor type errors permit a header or a read.
INV_Shape == fault \in {"width", "type"} => (phase \in {"bind", "error"} /\ header = <<>>) \* No false success.
\* The output labels come from the left, including its alias.
INV_Header == phase \in {"read", "done"} => header = Labels \* Never use right sources as labels.
\* Read failure cannot silently turn into a partial answer.
INV_Error == fault = "read" => (phase # "done" /\ rows = <<>>) \* No delivery on error.
\* Each key has the mathematical multiplicity of the operator on the intended tuples.
INV_Rows == phase = "done" => \A k \in Keys : rows[k] = Copies(Count(Left, k), Count(Right, k)) \* Includes nulls.
=======================================================================
