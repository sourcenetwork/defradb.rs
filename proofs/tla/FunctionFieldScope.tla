------------------------- MODULE FunctionFieldScope -------------------------
\* Scoping a reader must retain NAC and its function computation capability.
\* A guest failure must end evaluation without replaying consumed input.
\* Rust: crates/engine/query/src/runner/scoped_fetcher.rs ScopedFetcher::computing
\* and compute_function_fields; runner/prepare.rs prepare_mutations_under.
EXTENDS Naturals
\* Each RED removes one boundary guarantee.
CONSTANTS KeepGuard, ForwardScope, NoReplay
\* Record the caller, guest outcome and number of guest executions.
VARIABLES allowed, failing, phase, guarded, computing, runs, answer
\* All state belongs to the next-state relation.
vars == <<allowed, failing, phase, guarded, computing, runs, answer>>
\* Check both access decisions and both guest outcomes.
Init == /\ allowed \in BOOLEAN /\ failing \in BOOLEAN /\ phase = 0
        /\ guarded = TRUE /\ computing = FALSE /\ runs = 0 /\ answer = "none"
\* Add the requested field scope without dropping the guard.
Scope == /\ phase = 0 /\ phase' = 1 /\ guarded' = KeepGuard
         /\ computing' = ForwardScope /\ UNCHANGED <<allowed, failing, runs, answer>>
\* Refuse the denied call before it reaches the guest.
Deny == /\ phase = 1 /\ guarded /\ ~allowed /\ phase' = 2 /\ answer' = "denied"
        /\ UNCHANGED <<allowed, failing, guarded, computing, runs>>
\* A permitted call derives its value or reports the guest's failure.
Run == /\ phase = 1 /\ (~guarded \/ allowed) /\ phase' = 2
       /\ runs' = IF computing THEN runs + 1 ELSE runs
       /\ answer' = IF ~computing THEN "missing" ELSE IF failing THEN "error" ELSE "value"
       /\ UNCHANGED <<allowed, failing, guarded, computing>>
\* RED re-executes a guest after its input effects already occurred.
Replay == /\ ~NoReplay /\ phase = 2 /\ answer = "error" /\ phase' = 1
          /\ UNCHANGED <<allowed, failing, guarded, computing, runs, answer>>
\* One actor takes an enabled step, or the scheduler pauses.
Next == Scope \/ Deny \/ Run \/ Replay \/ UNCHANGED vars
\* Denied documents cannot execute the guest or expose its answer.
INV_Guard == ~allowed => runs = 0 /\ answer \in {"none", "denied"}
\* Scoping must not erase a permitted function's result.
INV_Value == allowed /\ phase = 2 => answer = IF failing THEN "error" ELSE "value"
\* Failure never causes a second guest execution.
INV_Once == runs <= 1
\* This checks safety, not fairness of the scheduler.
Spec == Init /\ [][Next]_vars
=============================================================================
