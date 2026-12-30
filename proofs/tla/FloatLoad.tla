------------------------------ MODULE FloatLoad ------------------------------
\* A document receives a finite number or a list of numbers and nulls.
\* A Float32 cast can turn a finite number into infinity. A setter or CBOR
\* decoder must then refuse the field. A loader cannot fail, so it must keep
\* the entire original list, never a partly converted one. Float64 stays as is.
\* Rust: crates/building-blocks/document/src/encoding.rs
\* `try_retype_float32`, `try_retype_stored_value`
\* Rust: crates/building-blocks/document/src/document.rs
\* `set_from`, `stored_field`, `load`, `from_cbor`
EXTENDS Naturals, Sequences                       \* Use numbered positions in short lists.

CONSTANT Fault                                    \* Each red run changes one rule.
VARIABLES input, limit, caller, output, phase      \* Track one field from receipt to publication.
vars == <<input, limit, caller, output, phase>>    \* A pause leaves all five parts alone.

\* Try each caller and width on the same scalars (one item) and short arrays.
Init ==
    /\ input \in {<<"ok">>, <<"decimalMax">>, <<"decimalMin">>,  \* Both decimal endpoints round back to finite values.
                  <<"large">>, <<"negative">>,                   \* Larger magnitudes overflow in either direction.
                  <<"ok","negative">>, <<"null","large">>,       \* A number or a null can precede the bad item.
                  <<"null","decimalMax">>, <<"ok","decimalMin">>} \* Safe lists must keep their order and nulls.
    /\ limit \in {32, 64}                         \* The schema chooses the width.
    /\ caller \in {"load", "decode", "set"}       \* Only load cannot report an error.
    /\ output = <<>> /\ phase = "check"           \* No result is visible yet.

\* Model the result of rounding, not a comparison with the exact widened maximum.
Cast(x) ==
    CASE x = "decimalMax" -> "max32"              \* The positive decimal rounds down to the endpoint.
      [] x = "decimalMin" -> "min32"              \* The negative decimal rounds up to the endpoint.
      [] x = "large" -> "+inf"                    \* A larger positive number becomes infinity.
      [] x = "negative" -> "-inf"                 \* A more negative number becomes negative infinity.
      [] x = "ok" -> "ok32"                      \* An ordinary number fits.
      [] OTHER -> x                               \* A null keeps its position.

\* Prepare a candidate list without touching the source.
Rounded == [i \in DOMAIN input |-> Cast(input[i])] \* Each position gets its own cast.

\* Check the rounded numbers for either infinity before publishing the list.
Fails(i) ==
    /\ (Fault # "first" \/ i = 1)                 \* The first-only bug skips every later check.
    /\ \/ Rounded[i] = "+inf"                     \* A positive overflow always fails when checked.
       \/ (Rounded[i] = "-inf" /\ Fault # "negative") \* The one-sided bug misses negative overflow.
       \/ (Fault = "edge" /\ input[i] \in {"decimalMax", "decimalMin"}) \* A magnitude check rejects safe decimals.

\* A failed conversion returns an error without a replacement, or the whole source for load.
Reject ==
    IF caller # "load" THEN <<"refused">>          \* No field is installed on error.
    ELSE IF Fault = "partial" /\ Len(input) > 1   \* A broken loader already changed the first item.
         THEN [input EXCEPT ![1] = Rounded[1]]    \* The rest of that list is still wide.
         ELSE input                               \* Discard the candidate, including its good prefix.

\* Choose the width first, then publish just one result for the field.
Next ==
    /\ phase = "check"                            \* Process this field once.
    /\ output' = IF limit = 64                    \* Float64 bypasses all narrowing checks.
                 THEN IF Fault = "wide" THEN <<"refused">> ELSE input \* Only the wide bug refuses this field.
                 ELSE IF \E i \in DOMAIN input : Fails(i) \* A single failed cast stops the replacement.
                      THEN Reject ELSE Rounded    \* Publish the candidate only if all checks passed.
    /\ phase' = "done"                            \* The result can now be inspected.
    /\ UNCHANGED <<input, limit, caller>>         \* Keep the request for comparison.

\* Identify overflow from the original examples, independently of the cast and its checks.
Over(i) == input[i] \in {"large", "negative"}      \* These finite inputs are too large for Float32.
Overflow == \E i \in DOMAIN input : Over(i)        \* Every position counts, even after a null.

\* A successful Float32 result must pair each input with its own finite value or null.
Expected ==
    /\ DOMAIN output = DOMAIN input               \* No element may disappear or be added.
    /\ \A i \in DOMAIN input :                    \* Compare the two lists position by position.
        <<input[i], output[i]>> \in               \* Only these pairs preserve the intended values.
            {<<"ok","ok32">>, <<"null","null">>, \* Keep ordinary numbers and nulls in place.
             <<"decimalMax","max32">>, <<"decimalMin","min32">>} \* Preserve both endpoint signs.

\* Float64 stays unchanged, and Float32 either converts completely or leaves no replacement on overflow.
INV_Field == phase = "done" =>                    \* Inspect the result the caller actually receives.
    /\ (limit = 64 => output = input)             \* Even a value too big for Float32 is valid here.
    /\ (limit = 32 /\ ~Overflow => Expected)      \* Every safe field must be converted.
    /\ (limit = 32 /\ Overflow /\ caller = "load" => output = input) \* Keep the entire original list.
    /\ (limit = 32 /\ Overflow /\ caller # "load" => output = <<"refused">>) \* Set and decode must fail.

Spec == Init /\ [][Next]_vars                     \* The caller can pause before or after conversion.
=============================================================================
