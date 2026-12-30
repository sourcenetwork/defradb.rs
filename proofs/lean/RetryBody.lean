/-!
A retry writer returns its scoped callbacks and then the attempt body may fail.
The engine must never skip abort work, run validation or publish the write on
that path. It must preserve the original caller or storage error.

Rust: crates/engine/storage/src/backends/regolith/retry.rs run_attempt
Rust: crates/engine/storage/src/corekv/callbacks.rs TxnCallbacks::into_ends, Ended::run
-/
namespace RetryBody -- Model the callback owner at the end of one attempt body.

inductive Failure where -- Keep caller and storage errors distinct.
  | caller (code : Nat) -- Typed refusal.
  | storage (code : Nat) -- Backend error.

def finish (outcome : Option Failure) (aborts : List Nat) : Option Failure × List Nat × Bool := -- Error, abort calls, validation permitted.
  match outcome with -- Decide before before-commit work runs.
  | some error => (some error, aborts, false) -- Drain only the abort side and keep the cause.
  | none => (none, [], true) -- Continue to the existing commit protocol.

-- Every failed body preserves its error and dispatches the full abort list once.
theorem rejected (error : Failure) (aborts : List Nat) : finish (some error) aborts = (some error, aborts, false) := by -- No validation can run.
  rfl -- Both error kinds use the same cleanup.

-- An accepted body is not aborted just for returning its scope.
theorem accepted (aborts : List Nat) : finish none aborts = (none, [], true) := by -- Validation still decides whether the write can commit.
  rfl -- The callbacks pass to the owner of the commit decision.

end RetryBody -- A real conflict can lose later, after validation.
