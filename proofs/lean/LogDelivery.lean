/-!
An operator sends text or JSON logs to stdout or stderr while a command runs.
Losing any event must never go unnoticed when logging finishes, even after a successful retry.
Repeated failures must not flood the operator, change the command result, recurse through the
logger or append a diagnostic to machine-readable output. A healthy writer must not cause warnings.

Rust: crates/entry-points/cli/src/logging/mod.rs
`finish`, `log_layer`
Rust: crates/entry-points/cli/src/logging/writer.rs
`write`, `write_all`, `flush`
Rust: crates/entry-points/cli/src/main.rs
`run`
-/
namespace LogDelivery -- An operator sends text or JSON logs to stdout or stderr while a command runs.

def lost : List Bool → Bool -- True means a write failed.
  | [] => false -- No lost events to report.
  | failed :: tail => failed || lost tail -- Any failure marks the whole run.

def finish (attempts : List Bool) (exit : Nat) : Nat × Nat := -- Observe the command exit status and diagnostic count.
  (exit, if lost attempts then 1 else 0) -- Never change the command result or count every failure.

-- A failure cannot be erased by later successful writes.
theorem sticky (tail : List Bool) (exit : Nat) : finish (true :: tail) exit = (exit, 1) := by -- Repeated losses are also coalesced.
  rfl -- The first failure already determines the report.

-- A successful write preserves any later report without adding one.
theorem success (tail : List Bool) (exit : Nat) : finish (false :: tail) exit = finish tail exit := by -- Success alone cannot warn.
  rfl -- The remaining events decide the outcome.

-- No log activity must leave the command result alone.
theorem silent (exit : Nat) : finish [] exit = (exit, 0) := by -- The healthy case is quiet.
  rfl -- There is no failure to announce.

end LogDelivery -- One failure indication preserves the original result.
