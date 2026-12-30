------------------------------ MODULE FloatLoad ------------------------------
\* Rust: document/src/encoding.rs retype_float32 and document.rs set, load, from_cbor.
EXTENDS Naturals, Sequences                               \* One or two typed elements suffice for both orders.
CONSTANT Fault                                           \* One invalid narrowing rule.
VARIABLES input, limit, caller, output, phase              \* Observed field shape, target and result.
vars == <<input, limit, caller, output, phase>>            \* All state components.
Init == /\ input \in {<<"max">>, <<"large">>, <<"negative">>, <<"null","large">>, <<"ok","negative">>, <<"null","max">>}
        /\ limit \in {32, 64}                             \* Same bytes under a wide or narrow definition.
        /\ caller \in {"load", "decode", "set"}          \* Only the first caller cannot fail.
        /\ output = "pending" /\ phase = "check"         \* No destination updated yet.
Over(i) == input[i] \in {"large", "negative"}             \* The cast would create signed infinity.
Overflow == \E i \in DOMAIN input: Over(i)                \* A later element counts too.
Reject == IF caller = "load" THEN "wide" ELSE "refused" \* Retain the original value or report the field.
Expected == IF limit = 64 THEN "wide" ELSE IF Overflow THEN Reject ELSE "narrow" \* All-or-nothing conversion.
Next == /\ phase = "check"                              \* Commit one complete field.
        /\ output' = CASE Fault = "first" /\ Overflow /\ ~Over(1) -> "narrow" \* Ignore a later overflow.
                       [] Fault = "negative" /\ input[1] = "negative" -> "narrow" \* Miss one sign.
                       [] Fault = "partial" /\ caller = "load" /\ Overflow -> "partial" \* Replace a prefix.
                       [] Fault = "wide" /\ limit = 64 -> "refused" \* Reject a valid Float64.
                       [] Fault = "edge" /\ input[1] = "max" -> "refused" \* Reject a representable endpoint.
                       [] OTHER -> Expected              \* Preserve nulls and accepted elements.
        /\ phase' = "done" /\ UNCHANGED <<input, limit, caller>> \* No partial observation.
INV_Field == phase = "done" => output = Expected           \* Check the full field, including the retained input.
Spec == Init /\ [][Next]_vars                             \* Pausing does not publish a value.
=============================================================================
