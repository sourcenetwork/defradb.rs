---------------------------- MODULE OrderedKind ----------------------------
\* A schema built in memory can say unique in its kind but not in its legacy flag.
\* Rust: db IndexType::try_new, IndexManager::from_indexes and both storage constructors.
CONSTANT Fault                                  \* Change one decision for a negative control.
VARIABLES kind, legacy, auto, chosen, saved, generated, accepted, other, phase
vars == <<kind, legacy, auto, chosen, saved, generated, accepted, other, phase>> \* Entire state.
Init == /\ kind \in {"absent", "unique", "simple"} \* Both ordered kinds and old descriptions.
        /\ legacy \in BOOLEAN                   \* Include both conflicting flags.
        /\ auto \in BOOLEAN                     \* A marker for indexes generated at runtime.
        /\ chosen = "pending"                   \* No implementation selected yet.
        /\ saved = legacy                       \* The flag before any constructor acts.
        /\ generated = auto                     \* Preserve this even for explicit kinds.
        /\ accepted = FALSE /\ other = FALSE    \* The two constructors have not run.
        /\ phase = "select"                     \* Begin at dispatch.
Resolve == IF kind = "absent" THEN legacy ELSE (kind = "unique") \* What the caller requested.
Select == /\ phase = "select"                    \* Choose a concrete implementation.
          /\ chosen' = IF Fault = "dispatch" THEN legacy ELSE Resolve \* Never override an explicit kind.
          /\ phase' = "build"                    \* Pass along the original description.
          /\ UNCHANGED <<kind, legacy, auto, saved, generated, accepted, other>> \* Read only.
Build == /\ phase = "build"                      \* Check the selected and opposite implementations.
         /\ LET flag == IF Fault = "stale" \/ kind = "absent" THEN legacy ELSE (kind = "unique") \* Constructor input.
            IN /\ accepted' = (chosen = flag)    \* A mismatch here would panic in dispatch.
               /\ other' = (chosen # flag \/ Fault = "both") \* Opposite constructor must refuse.
               /\ saved' = IF Fault = "report" THEN legacy ELSE flag \* Diagnostics agree with behavior.
         /\ generated' = (auto /\ Fault # "clear") \* Storage normalization would lose this marker.
         /\ phase' = "done"                      \* Inspect the resulting description.
         /\ UNCHANGED <<kind, legacy, auto, chosen>> \* Retain inputs for comparison.
Next == Select \/ Build                           \* Both steps run in order.

\* The caller gets the requested index, its runtime metadata and no ambiguous second choice.
INV_Choice == phase = "done" =>                   \* Compare the result to the original inputs.
    /\ chosen = Resolve /\ accepted /\ ~other     \* Exactly the right implementation works.
    /\ saved = Resolve /\ generated = auto        \* Report its uniqueness and keep the marker.
Spec == Init /\ [][Next]_vars                     \* A pause changes nothing.
=============================================================================
