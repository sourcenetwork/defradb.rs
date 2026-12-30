---------------------------- MODULE RetryPhases -----------------------------
\* A writer returns two scoped registries to one attempt. A later scope must
\* never erase an earlier validator, commit a refused write or reorder callbacks.
\* Rust: crates/engine/storage/src/backends/regolith/retry.rs RegolithRetryTxn::finish_attempt_io, run_attempt
EXTENDS Sequences                                              \* Keep registration order visible.
CONSTANT Fault                                                 \* Choose a broken registry merge.
VARIABLES phase, refuse, second, held, checked, committed, aborted, rows \* Two writes and their effects.
vars == <<phase,refuse,second,held,checked,committed,aborted,rows>> \* Entire attempt.
Init == /\ phase = "first" /\ refuse \in BOOLEAN                 \* The first validator may refuse.
        /\ second \in {<<>>,<<"B">>}                           \* The next registry can be empty.
        /\ held = <<>> /\ checked = <<>> /\ committed = <<>>    \* A new attempt starts empty.
        /\ aborted = <<>> /\ rows = {}                          \* Neither write is durable yet.
First == /\ phase = "first" /\ phase' = "second"                \* Finish phase A.
         /\ held' = <<"A">>                                    \* Its validator and callbacks are present.
         /\ UNCHANGED <<refuse,second,checked,committed,aborted,rows>> \* No outcome yet.
Second == /\ phase = "second" /\ phase' = "validate"            \* Return the next registry.
          /\ held' = CASE Fault = "replace" -> second [] Fault = "reverse" -> second \o held [] OTHER -> held \o second \* Append to the previous work.
          /\ UNCHANGED <<refuse,second,checked,committed,aborted,rows>> \* Only registration changes.
Finish == /\ phase = "validate" /\ phase' = "done"             \* Validate in order and choose one outcome.
          /\ LET reject == refuse /\ held # <<>> /\ Head(held) = "A" /\ Fault # "bypass" IN \* The first refusal stops validation.
             /\ checked' = IF reject THEN <<"A">> ELSE held     \* Check through the first error only.
             /\ committed' = IF reject THEN <<>> ELSE held      \* Successful return runs commit work.
             /\ aborted' = IF reject /\ Fault # "drop" THEN held ELSE <<>> \* Deliver abort work on refusal.
             /\ rows' = IF reject THEN {} ELSE {"a","b"}        \* Both writes are atomic.
          /\ UNCHANGED <<refuse,second,held>>                   \* Keep the original choices.
Next == First \/ Second \/ Finish                               \* Terminal after the decision.
\* A second return must never drop or reorder callbacks from either phase.
INV_Phases == phase = "done" => LET all == <<"A">> \o second IN \* Compare with the ordered registration history.
    /\ held = all                                              \* Include the first phase even with an empty suffix.
    /\ checked = (IF refuse THEN <<"A">> ELSE all)              \* Stop on validation failure.
    /\ committed = (IF refuse THEN <<>> ELSE all)               \* Commit work runs only on success.
    /\ aborted = (IF refuse THEN all ELSE <<>>)                 \* Abort work runs only on refusal.
    /\ rows = (IF refuse THEN {} ELSE {"a","b"})                \* No write leaks past refusal.
Spec == Init /\ [][Next]_vars                                  \* Permit pauses between scopes.
=============================================================================
