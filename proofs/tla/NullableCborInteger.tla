------------------------- MODULE NullableCborInteger -------------------------
\* Rust: crates/building-blocks/document/src/encoding_cbor.rs
\* `cbor_to_normal_value`, `normal_value_to_cbor`, `cbor_to_register_value`
\* Rust: crates/building-blocks/crdt/src/stored.rs
\* `Part::materialize_for`
\* Rust: crates/building-blocks/crdt/src/field/lww.rs
\* `LwwField::materialize`
\* Rust: crates/database/db/src/merge/merge_handler/field_state.rs
\* `DbMergeHandler::reseed_from_document`
\* A client sends a nullable integer list twice. A leading null must not
\* obscure the integer, later mixed items must prevent a typed decode,
\* and an actual JSON number must retain its usual representation.
\* Whether replayed from an old block or seeded from a whole document,
\* the untyped register vote must agree with a node using the older reader.
EXTENDS Naturals, Sequences                               \* model the item types, not float arithmetic
CONSTANT Mode                                            \* one faulty codec rule per run
VARIABLES input, phase, typed, output, legacy             \* the client result and a peer's untyped vote
vars == <<input,phase,typed,output,legacy>>               \* all state used by a round trip
Cases == {<<>>,<<"n","n">>,<<"n","i">>,<<"i","n">>,  \* missing values before or after an integer
          <<"n","n","i">>,<<"n","i","s">>,<<"n","f">>} \* repeated holes, mixed text, real JSON float
Ints(s) == /\ \E i \in DOMAIN s : s[i]="i"              \* a present integer gives evidence of type
           /\ \A i \in DOMAIN s : s[i] \in {"n","i"}   \* every other item must be integer or null
Init == /\ input \in Cases /\ phase="read"              \* one complete original list
        /\ typed=FALSE /\ output = <<>> /\ legacy=FALSE  \* no decision has been made
Decode == /\ phase="read" /\ phase'="write"             \* choose the representation before re-encoding
          /\ typed'=(CASE Mode="First" -> IF Len(input)>0 THEN input[1]="i" ELSE FALSE \* the old first-item rule
                        [] Mode="Mixed" -> \E i \in DOMAIN input : input[i]="i" \* ignores trailing text
                        [] Mode="Empty" -> \A i \in DOMAIN input : input[i] \in {"n","i"} \* never asks if any integer exists
                        [] OTHER -> Ints(input))          \* require a homogeneous nullable integer list
          /\ legacy'=(IF Mode="Vote" THEN Ints(input)   \* incorrectly use the client decoder for a register
                      ELSE IF Len(input)=0 THEN FALSE    \* an empty list carries no integer type
                      ELSE input[1]="i" /\ Ints(input)) \* the old reader only inferred integers from item one
          /\ UNCHANGED <<input,output>>                  \* decoding never changes the input
Encode == /\ phase="write" /\ phase'="done"            \* produce the next CBOR list
          /\ output'=(IF typed /\ Mode="Drop" THEN SelectSeq(input,LAMBDA x : x#"n") \* faulty compaction
                       ELSE [i \in DOMAIN input |-> \* one output per original position
                           CASE input[i]="i" /\ (~typed \/ Mode="Round") -> "f" \* JSON numbers use floating point
                             [] input[i]="f" /\ Mode="Json" -> "i" \* wrongly rewrite a JSON number
                             [] OTHER -> input[i]])        \* keep the original reading or hole
          /\ UNCHANGED <<input,typed,legacy>>            \* keep both decisions
Next == Decode \/ Encode                                 \* one decode followed by one encode
\* Exact integers stay integers, with holes in place, and other lists are not retyped.
INV_Integer == phase="done" => /\ typed=Ints(input)     \* no false integer classifications
                               /\ (typed => output=input) \* preserve the integer tag and all positions
                               /\ (input = <<"n","f">> => output = input) \* a JSON number stays a float
                               /\ (input = <<"n","i">> => ~legacy) \* the old vote stays JSON, not integer
                               /\ (input = <<"i","n">> => legacy)  \* an integer first stays typed on every node
Spec == Init /\ [][Next]_vars                            \* stop after one round trip
================================================================================
