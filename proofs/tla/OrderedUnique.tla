-------------------------- MODULE OrderedUnique -------------------------------
\* Rust: crates/foundation/schema/src/index.rs, as_unique and normalized.
\* The order in which the builder is called must not change the stored index.
CONSTANT Fault                                               \* One wrong flag update.
VARIABLES phase, kind, legacy, config, before                  \* Current flags and operation order.
vars == <<phase, kind, legacy, config, before>>                \* Complete state.
Init == /\ kind \in {"legacy", "ordered", "vector", "fulltext"} \* All supported kinds.
        /\ legacy \in BOOLEAN /\ config \in BOOLEAN          \* Include disagreeing starting flags.
        /\ before \in BOOLEAN /\ phase = "start"            \* Normalize first or last.
Ordered == kind \in {"legacy", "ordered"}                    \* Supports uniqueness.
Prepare == /\ phase = "start" /\ phase' = "request"          \* Possibly normalize before the request.
           /\ kind' = IF before /\ kind = "legacy" THEN "ordered" ELSE kind \* Expose the authoritative flag.
           /\ config' = IF kind = "legacy" THEN legacy ELSE config \* A missing kind inherits the legacy flag.
           /\ UNCHANGED <<legacy, before>>                    \* The request overwrites the old flag.
Set == /\ phase = "request" /\ phase' = "applied"             \* Apply the builder.
       /\ legacy' = (Ordered \/ Fault = "other")             \* Non-ordered kinds stay nonunique.
       /\ config' = IF Fault = "kind" THEN config ELSE Ordered \* Ordered metadata changes too.
       /\ UNCHANGED <<kind, before>>                          \* Preserve kind.
Store == /\ phase = "applied" /\ phase' = "done"             \* Materialize the stored description.
         /\ kind' = IF Ordered THEN "ordered" ELSE kind       \* Normalize the legacy kind.
         /\ legacy' = IF kind = "legacy" THEN legacy ELSE Ordered /\ config \* Stored flag follows the kind.
         /\ config' = IF kind = "legacy" THEN legacy ELSE config \* Preserve authoritative metadata.
         /\ UNCHANGED before                                  \* Remember the order.
Next == Prepare \/ Set \/ Store                                 \* Three steps to a stored result.
\* Both the immediate and normalized descriptions must reflect the request exactly for ordered indexes.
INV_Unique == phase \in {"applied", "done"} => /\ legacy = Ordered \* Correct compatibility flag.
                                               /\ (kind = "ordered" => config) \* Ordered kind also unique.
Spec == Init /\ [][Next]_vars                                 \* Terminal steps may stutter.
=============================================================================
