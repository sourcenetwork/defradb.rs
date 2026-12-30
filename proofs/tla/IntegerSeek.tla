---------------------------- MODULE IntegerSeek ----------------------------
\* Rust: query/src/planner/index_selection/{values,filter_to_scan}.rs
\* Half units make both integral floats and fractions exact. Two rows share 2.
EXTENDS Integers                                         \* Small signed range with an exclusive upper bound.
CONSTANT Fault                                           \* One broken rule per control.
VARIABLES inputs, keys, phase                             \* Operands and candidate lookup keys.
vars == <<inputs, keys, phase>>                          \* All mutable state.
Rows == {"A", "B", "C", "D"}                             \* A duplicate, an upper and a lower endpoint.
Value(r) == CASE r = "D" -> -4 [] r = "C" -> 3 [] OTHER -> 2 \* Values from a signed 3-bit store.
Init == /\ inputs \in {{4}, {5}, {4,6}, {4,5}, {-8}, {8}, {-10,4}} \* Twice each equality or list value.
        /\ keys = {}                                     \* Empty means no narrowing.
        /\ phase = "plan"                                \* Begin before index selection.
Fits(x) == -8 <= x /\ x < 8                               \* Signed endpoints in half units.
Safe(x) == (Fits(x) \/ Fault = "clamp") /\ (x % 2 = 0 \/ Fault = "truncate") \* Check every key.
Key(x) == CASE Fault = "tag" -> 99                       \* A floating key never hits an integer entry.
              [] x >= 8 -> 3 [] x < -8 -> -4             \* A saturated endpoint would be unsound.
              [] OTHER -> x \div 2                       \* Only exact integers are safe here.
Next == /\ phase = "plan"                                \* Build an exact seek or a membership scan.
        /\ keys' = IF \A x \in inputs : Safe(x) THEN {Key(x) : x \in inputs} ELSE {} \* No partial list.
        /\ phase' = "done"                               \* Evaluate candidates before any residual filter.
        /\ UNCHANGED inputs                              \* Preserve the original numeric predicate.

\* A scan must include every match and never manufacture a key by rounding or clamping.
INV_Seek == phase = "done" =>                             \* Compare the lookup with full evaluation.
    /\ (\A r \in Rows : 2 * Value(r) \in inputs => keys = {} \/ Value(r) \in keys) \* Include both A and B.
    /\ (\A k \in keys : 2 * k \in inputs)                 \* Every actual key denotes a requested value.
    /\ ((\A x \in inputs : Fits(x) /\ x % 2 = 0) => keys # {}) \* Keep representable exact seeks.
Spec == Init /\ [][Next]_vars                             \* Pauses preserve the decision.
=============================================================================
