/-!
A native runtime owner may start draining while a task sleeps.
The sleeper must never wake from a mere scope close or stay asleep through
root shutdown. Its wake must never shorten the drain deadline or hide unrelated work.

Rust: crates/foundation/edge/src/handle.rs
`Edge::sleep`, `drain_gate`
-/
namespace SleepDrain -- A native runtime owner may start draining while a task sleeps.

def ready (due rootClosing : Bool) := due || rootClosing -- Ordinary sleeps observe the root event.
def timedOut (due : Bool) := due -- The drain deadline listens only to its clock.

-- A running runtime waits for the requested time, even when a child closes.
theorem running (due : Bool) : ready due false = due := by cases due <;> rfl -- No scope signal is an input.

-- Root closure makes even a far-off timer ready.
theorem wake (due : Bool) : ready due true = true := by cases due <;> rfl -- Drain can make progress.

-- Waking a sleeper must leave an unexpired drain budget intact.
theorem budget : ready false true = true ∧ timedOut false = false := by -- A single instant has two distinct observations.
  exact ⟨rfl, rfl⟩ -- Only the ordinary sleep sees root shutdown.

end SleepDrain -- A root close wakes sleepers without changing deadlines or remaining counts.
