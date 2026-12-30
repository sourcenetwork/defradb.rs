--------------------------- MODULE OptionalList ---------------------------
\* Rust: document/src/encoding.rs normal_value_to_json and Document::to_map.
EXTENDS Naturals                                         \* A nullable list is not a list of nullable elements.
CONSTANT Fault                                           \* One rendering error per control.
VARIABLES width, shape, token, phase                       \* Width, input kind and JSON or error.
vars == <<width, shape, token, phase>>                     \* Full state.
Init == /\ width \in {"32", "64"}                         \* Both native input widths.
        /\ shape \in {"missing", "empty", "some", "nullItem", "nan", "posInf", "negInf"}
        /\ token = "pending" /\ phase = "render"          \* Bad elements follow a finite prefix.
Invalid == shape \in {"nan", "posInf", "negInf"}           \* Errors are not null tokens.
Expected == CASE Invalid -> "error"                       \* Reject the entire list.
                 [] shape = "missing" -> "null"           \* Only absence emits a null list.
                 [] shape = "empty" -> "[]"               \* No values, but a present list.
                 [] shape = "nullItem" -> "[1.2,null]"     \* Explicit null in the separate nullable-element form.
                 [] OTHER -> "[1.2,3]"                    \* Same spelling as an ordinary list.
Next == /\ phase = "render"                               \* Choose a single observable result.
        /\ token' = CASE Fault = "null" /\ Invalid -> "[1.2,null]" \* Silently lose a non-finite value.
                      [] Fault = "empty" /\ shape = "empty" -> "null" \* Conflate absence and emptiness.
                      [] Fault = "widen" /\ shape = "some" /\ width = "32" -> "[1.2000000476837158,3]"
                      [] Fault = "reject" /\ shape = "nullItem" -> "error" \* Refuse a genuine null.
                      [] OTHER -> Expected               \* Use the checked element renderer.
        /\ phase' = "done" /\ UNCHANGED <<width, shape>>   \* No partial result.
INV_List == phase = "done" => token = Expected             \* One error or one complete JSON token.
Spec == Init /\ [][Next]_vars                             \* Input and result stay recorded.
=============================================================================
