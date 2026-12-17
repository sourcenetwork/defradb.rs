--------------------------- MODULE ExportDirective ---------------------------
\* A request reads a value, then uses it. A retry must start with an empty
\* notebook, and a failed statement must leave the store as it found it.
\* Rust: runner/export.rs execute_export_query and execute_export_mutations,
\* runner/turn.rs run_turn_with_delegation, and query_parse/export.rs capture.
EXTENDS Naturals \* We count attempts with natural numbers.
CONSTANTS Order, Fresh, Atomic \* Each switch protects one rule.
\* StartGuard, RetryGuard and CommitGuard keep the stage checks of Produce,
\* Retry and Commit; a RED turns one off.
CONSTANTS StartGuard, RetryGuard, CommitGuard
VARIABLES stage, attempt, binding, used, durable \* The current attempt and its effects.
vars == <<stage, attempt, binding, used, durable>> \* Keep all state together.
Init == /\ stage = "start" \* No root has run yet.
        /\ attempt = 1 \* Start with the first snapshot.
        /\ binding = 0 \* Zero stands for no value.
        /\ used = 0 \* Nothing has consumed a value.
        /\ durable = FALSE \* No write is visible.
Produce == /\ (stage = "start" \/ ~StartGuard) \* Only the first root binds a value.
           /\ stage' = "bound" \* The next root can now run.
           /\ binding' = attempt \* Stand in for a value read in this attempt.
           /\ UNCHANGED <<attempt, used, durable>> \* The write remains private.
Consume == /\ stage = "bound" \/ (~Order /\ stage = "start") \* Wait for the producer.
           /\ stage' = "used" \* The dependent root has run.
           /\ used' = binding \* It reads the notebook.
           /\ UNCHANGED <<attempt, binding, durable>> \* Nothing commits yet.
Retry == /\ (stage \in {"bound", "used"} \/ ~RetryGuard) /\ attempt = 1 \* Retry a live attempt, once.
         /\ stage' = "start" /\ attempt' = 2 \* Reenter at the first root.
         /\ binding' = IF Fresh THEN 0 ELSE binding \* Throw away the notebook.
         /\ used' = 0 /\ UNCHANGED durable \* Throw away local effects.
Fail == /\ stage \in {"start", "bound", "used"} \* A root may fail at any point.
        /\ stage' = "failed" \* End the statement.
        /\ durable' = ~Atomic /\ stage # "start" \* Discard earlier writes.
        /\ UNCHANGED <<attempt, binding, used>> \* No further work runs.
Commit == /\ (stage = "used" \/ ~CommitGuard) \* Every root succeeded.
          /\ stage' = "committed" /\ durable' = TRUE \* Publish the write together.
          /\ UNCHANGED <<attempt, binding, used>> \* Keep the completed trace.
Done == /\ stage \in {"failed", "committed"} /\ UNCHANGED vars \* A settled request rests.
Next == Produce \/ Consume \/ Retry \/ Fail \/ Commit \/ Done \* These are the possible steps.
Spec == Init /\ [][Next]_vars \* Start empty and follow those steps.
\* The dependent root always sees the value from this very attempt.
Ordered == stage \in {"used", "committed"} => used = attempt
\* Each attempt starts without any old binding.
FreshAttempt == stage = "start" => binding = 0
\* Only a successful block publishes a write.
AtomicBlock == durable => stage = "committed"
=============================================================================
