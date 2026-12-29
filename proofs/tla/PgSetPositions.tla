------------------------ MODULE PgSetPositions ------------------------
\* A client asks for two columns, sometimes the same one twice. The server
\* checks both SELECT lists before announcing the left header. It reads the
\* rows in each list's order and only then decides which copies to send.
\* Rust: crates/database/pg-compat/src/handler/query_set_ops.rs
\* bind_set_operation, common_type, translate_set_arm, read_set_arm, row_key and apply_set_op.
\* Integer 2 and double 2.0 must count as one value. A real displayed as
\* 0.1, in contrast, widens to a different double from the decimal 0.1.
EXTENDS Naturals, Sequences, FiniteSets             \* Count occurrences, including copies.
CONSTANT Mode                                      \* A red run breaks one decision.
VARIABLES op, shape, fault, phase, header, rows    \* The request, stage and observed answer.
vars == <<op, shape, fault, phase, header, rows>>  \* All the state of one exchange.
L == <<"name", "name">>                          \* Repeating a field still gives two positions.
R == IF shape = "repeat" THEN <<"title", "title">> ELSE <<"title", "name">> \* Right sources.
Labels == <<"writer", "name">>                   \* The first left field has an alias.
\* Both positions in a fixture have the same input types. The tag on each
\* key comes from the bound result, not the source selected at that position.
LT == CASE shape = "wide" -> "real" [] shape = "mixed" -> "integer" [] OTHER -> "text" \* Left source.
RT == IF shape \in {"wide", "mixed"} THEN "double" ELSE "text" \* Right source.
BindType(a, b) == IF a = b THEN a ELSE IF "double" \in {a, b} THEN "double" ELSE "real" \* Compatible numeric pairs widen.
ExpectedType == IF shape \in {"repeat", "reverse"} THEN "text" ELSE "double" \* Independent header oracle.
Common == CASE shape = "wide" -> "widened" [] shape = "mixed" -> "two" [] OTHER -> "Ada" \* Equal after conversion.
A == [name |-> Common, title |-> "Dr"]            \* Two left rows read the same field twice.
B == CASE shape = "wide" -> [name |-> "decimal", title |-> "decimal"] \* A distinct double.
       [] shape = "mixed" -> [name |-> "oneHalf", title |-> "oneHalf"] \* 1.5 is not two.
       [] OTHER -> [name |-> "null", title |-> "Notes"] \* The text example includes a real null.
C == [name |-> Common, title |-> Common]           \* The matching right document.
Project(doc, fields, t) == << <<t, doc[fields[1]]>>, <<t, doc[fields[2]]>> >> \* Tag each position.
Left == <<Project(A, L, ExpectedType), Project(A, L, ExpectedType)>> \* Expected left keys.
Right == <<Project(B, R, ExpectedType), Project(C, R, ExpectedType)>> \* Expected right keys.
Keys == {Left[1], Right[1], Right[2], Project(B, L, ExpectedType), Project(A, L, LT)} \* Include the wrongly tagged key too.
Count(seq, k) == Cardinality({i \in DOMAIN seq : seq[i] = k}) \* Count positions, not labels.
Copies(a, b) == CASE op = "all" -> a + b          \* Keep every copy for UNION ALL.
                  [] op = "union" -> IF a + b > 0 THEN 1 ELSE 0 \* Present anywhere.
                  [] op = "intersect" -> IF a > 0 /\ b > 0 THEN 1 ELSE 0 \* Present in both.
                  [] OTHER -> IF a > 0 /\ b = 0 THEN 1 ELSE 0 \* Present only on the left.
Init == /\ op \in {"all", "union", "intersect", "except"} \* Try each supported operator.
        /\ shape \in {"repeat", "reverse", "wide", "mixed"} \* Text, real/double, integer/double.
        /\ fault \in {"ok", "width", "type", "read"} \* Either binding or reading can fail.
        /\ phase = "bind"                        \* Start before Describe.
        /\ header = <<>> /\ rows = <<>>          \* Nothing has been promised yet.
Bind == /\ phase = "bind"                        \* Check width and types before any reads.
        /\ LET valid == fault \in {"ok", "read"} \/ fault = Mode \* A mutation misses one error.
           IN /\ phase' = IF valid THEN "read" ELSE "error" \* Refuse invalid shapes.
              /\ header' = IF ~valid THEN <<>> ELSE \* Announce labels and a single type for both arms.
                    <<IF Mode = "header" THEN R ELSE Labels, BindType(LT, RT)>> \* The left names survive.
        /\ UNCHANGED <<op, shape, fault, rows>>   \* Describe produces no rows.
Read == /\ phase = "read"                        \* Execute after binding both lists.
        /\ phase' = IF fault = "read" /\ Mode # "partial" THEN "error" ELSE "done" \* Fail the whole request.
        /\ LET armType(t) == IF Mode = "local" /\ op # "all" THEN t ELSE header[2] \* Compare at the result type.
               source == IF Mode = "decimal" /\ shape = "wide" THEN B ELSE A \* Losing precision changes the left value.
               key == Project(source, L, armType(LT)) \* Apply the shared type after reading the source.
               left == <<key, key>>               \* Keep both occurrences until the set operator runs.
               fields == IF Mode = "names" THEN L ELSE R \* The right columns need their own source list.
               right == IF fault = "read" THEN <<>> ELSE \* A failed read has no usable rows.
                         <<Project(B, fields, armType(RT)), Project(C, fields, armType(RT))>> \* The same result type.
               combined == left \o right          \* UNION ALL concatenates the two streams.
               kept(k) == CASE op = "all" -> Count(combined, k) \* All occurrences count.
                            [] op = "union" -> IF k \in {combined[i] : i \in DOMAIN combined} THEN 1 ELSE 0 \* Insert once.
                            [] OTHER -> IF Count(left, k) > 0 /\ ((Count(right, k) > 0) = (op = "intersect")) \* Keep left keys present for INTERSECT or absent for EXCEPT.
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
INV_Header == phase \in {"read", "done"} => header = <<Labels, ExpectedType>> \* Left names, shared comparison type.
\* Read failure cannot silently turn into a partial answer.
INV_Error == fault = "read" => (phase # "done" /\ rows = <<>>) \* No delivery on error.
\* Each key has the mathematical multiplicity of the operator on the intended tuples.
INV_Rows == phase = "done" => \A k \in Keys : rows[k] = Copies(Count(Left, k), Count(Right, k)) \* Includes nulls.
=======================================================================
