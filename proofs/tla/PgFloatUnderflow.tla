--------------------------- MODULE PgFloatUnderflow ---------------------------
\* A client writes a very small number to a double precision column.
\* A nonzero significand must not silently become a stored zero.
\* True zero, representable subnormals and text must still reach the caller unchanged.
\* Rust: crates/database/pg-compat/src/bridge/expr.rs
\* `typed_literal`, `check_float8_underflow`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, literal, typed, quoted, result                          \* Track one request and the observable outcome.
vars == <<phase, literal, typed, quoted, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ literal \in {"positive", "negative", "zero", "subnormal"}    \* The first two round a nonzero value to zero.
        /\ typed \in BOOLEAN /\ quoted \in BOOLEAN                       \* A text column stores spelling, not a double.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<literal, typed, quoted>>                                \* The same request supplies the answer.
        /\ result' = IF ~typed /\ Fault # "text" THEN "spelling"             \* Text is never converted to a double.
                     ELSE IF literal = "subnormal" THEN IF Fault = "flush" THEN "zero" ELSE "subnormal"  \* A representable value survives.
                     ELSE IF literal = "zero" THEN IF Fault = "exponent" THEN "22003" ELSE "zero"   \* Ignore exponent digits in the zero test.
                     ELSE IF Fault = literal \/ (quoted /\ Fault = "quoted") THEN "zero" ELSE "22003"  \* Refuse both signs and both literal forms.
\* A typed nonzero rounded to zero must yield a range error rather than a successful write.
INV_Double == phase = "done" =>                         \* Only a finished request has a result.
    result = IF ~typed THEN "spelling" ELSE IF literal \in {"zero", "subnormal"} THEN literal ELSE "22003"  \* No successful write may lose a nonzero value.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
