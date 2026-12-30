--------------------------- MODULE CounterOperand ---------------------------
\* Rust: crdt/src/field/counter.rs block_data, decode, merge.
\* Half units distinguish a transmitted increment of 2 from a local total of 2.5.
EXTENDS Integers                                          \* Signed deltas and exact half units.
CONSTANT Fault                                            \* One broken wire rule per check.
VARIABLES width, source, base, delta, tag, payload, peer, phase \* One local write and one peer replay.
vars == <<width, source, base, delta, tag, payload, peer, phase>> \* Every modeled component.
Init == /\ width \in {32, 64}                              \* Both floating counter types.
        /\ source \in {"integer", "native"}                \* Act on integer increments only.
        /\ base \in {0, 1} /\ delta \in {-4, 0, 4}          \* Nonzero bases expose sending the sum.
        /\ tag = "unset" /\ payload = 0 /\ peer = base     \* The peer has the prior total.
        /\ phase = "write"                                \* Local application has succeeded.
Wire == CASE Fault = "int" /\ source = "integer" -> "int" \* Reproduce a rejected integer wire item.
             [] Fault = "native" /\ source = "native" -> "int" \* Break an existing valid encoding.
             [] OTHER -> "float"                          \* Both widths encode a CBOR float.
Send == /\ phase = "write"                                \* Encode the delta, never the applied total.
        /\ tag' = Wire /\ payload' = IF Fault = "sum" THEN base + delta ELSE delta
        /\ phase' = "merge" /\ UNCHANGED peer             \* Publish without applying it twice.
Apply == /\ phase = "merge"                               \* Interpret the wire item at the field width.
         /\ peer' = IF tag = "float" THEN peer + payload ELSE peer \* Integer items are not readable here.
         /\ phase' = "done" /\ UNCHANGED <<tag, payload>>  \* Preserve the published bytes.
Next == (Send \/ Apply) /\ UNCHANGED <<width, source, base, delta>> \* Write then merge.
INV_Replay == phase = "done" =>                           \* Check the payload as well as the total.
    tag = "float" /\ payload = delta /\ peer = base + delta \* Even zero must have a readable tag.
Spec == Init /\ [][Next]_vars                              \* Stuttering preserves the wire item.
=============================================================================
