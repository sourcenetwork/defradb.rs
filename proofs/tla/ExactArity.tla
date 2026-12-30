---------------------------- MODULE ExactArity ------------------------------
\* Rust: crates/engine/storage/src/index/eq_iterator.rs, build_indexed_fields;
\* in_iterator/mod.rs, prefetch_all. Distinguish equality from leading-field access.
EXTENDS Naturals                                              \* Compare tuple lengths.
CONSTANT Fault                                                 \* Break one dispatch decision.
VARIABLES phase, unique, mode, fields, supplied, lookup         \* Describe a request and the selected probe.
vars == <<phase, unique, mode, fields, supplied, lookup>>        \* Complete state.
Init == /\ phase = "start" /\ lookup = "none"                  \* No storage access yet.
        /\ unique \in BOOLEAN /\ fields \in 1..2               \* Both kinds of ordered index.
        /\ mode \in {"exact", "prefix", "in"}                  \* Equality, explicit prefix, or one IN candidate.
        /\ supplied \in (CASE mode = "exact" -> 0..3           \* Include short and long tuples.
                             [] mode = "in" -> {1}              \* IN probes one candidate at a time.
                             [] OTHER -> 1..fields)             \* Legal caller-selected prefixes.
Next == /\ phase = "start" /\ phase' = "done"                  \* Choose before key construction.
        /\ lookup' = CASE mode = "prefix" -> "range"           \* Prefixes always use a range.
                       [] mode = "in" /\ fields > 1 -> IF Fault = "singleton" THEN "reject" ELSE "range" \* Composite membership.
                       [] supplied = fields -> "key"            \* Complete key.
                       [] Fault = "extra" /\ supplied > fields -> "key" \* Silently ignore trailing values.
                       [] Fault = "short" /\ supplied < fields /\ ~unique -> "key" \* Probe an incomplete simple key.
                       [] Fault = "unique" /\ unique -> "key"  \* Bypass validation for unique reads.
                       [] OTHER -> "reject"                     \* Mismatches cannot reach the store.
        /\ UNCHANGED <<unique, mode, fields, supplied>>          \* Keep the original request.
\* Only a complete exact tuple is a key; partial membership and prefixes remain ranges.
INV_Arity == phase = "done" =>                                 \* Check the actual choice.
    /\ (lookup = "reject") = (mode = "exact" /\ supplied # fields) \* Both mismatches fail.
    /\ (lookup = "range") = (mode = "prefix" \/ (mode = "in" /\ fields > 1)) \* Legal prefixes survive.
    /\ (lookup = "key") = (mode # "prefix" /\ supplied = fields) \* Equality never truncates.
Spec == Init /\ [][Next]_vars                                   \* Stuttering is harmless.
=============================================================================
