/-!
# Broadcast failure log gate preserves every failure and isolates categories

Each coordinator owns two rate-limit gates: one for expected transport or
backpressure failures (`WARN`) and one for unexpected failures (`ERROR`).
Each atomic step either opens a new summary window (returning the exact prior
suppressed count and advancing `nextEmit` to `now + window`) or suppresses the
call inside the active window (incrementing `suppressed` by 1).

Rust anchors: `crates/database/p2p/src/sync/coordinator/failure_gate.rs`
`BroadcastFailureGate::admit`, `BroadcastFailureGates::admit`.
-/

namespace BroadcastFailureGate

-- Atomic state held by one rate-limit gate.
structure GateState where
  -- Monotonic millisecond timestamp when the next summary may emit.
  nextEmit : Nat
  -- Failures suppressed since the last emitted summary.
  suppressed : Nat
  deriving DecidableEq

-- One pure state transition of `BroadcastFailureGate::admit`.
def admitStep (state : GateState) (now window : Nat) : GateState × Option Nat :=
  if state.nextEmit ≤ now then
    -- Window elapsed: emit one summary carrying the prior suppressed count.
    ({ nextEmit := now + window, suppressed := 0 }, some state.suppressed)
  else
    -- Inside the active window: suppress and count this failure.
    ({ nextEmit := state.nextEmit, suppressed := state.suppressed + 1 }, none)

-- Paired gates owned by one coordinator (`BroadcastFailureGates`).
structure Gates where
  -- Expected transport and backpressure failures (`WARN`).
  expected : GateState
  -- Unexpected signing, codec, or internal failures (`ERROR`).
  unexpected : GateState
  deriving DecidableEq

-- Category-scoped step of `BroadcastFailureGates::admit`.
def admitCategory (gates : Gates) (isExpected : Bool) (now window : Nat) :
    Gates × Option Nat :=
  if isExpected then
    let (nextExpected, out) := admitStep gates.expected now window
    ({ gates with expected := nextExpected }, out)
  else
    let (nextUnexpected, out) := admitStep gates.unexpected now window
    ({ gates with unexpected := nextUnexpected }, out)

-- Promise: once `now` reaches `nextEmit`, the gate emits the prior suppressed
-- count, advances `nextEmit` by `window`, and resets `suppressed` to 0.
theorem admitStep_emits_when_due (state : GateState) (now window : Nat)
    (due : state.nextEmit ≤ now) :
    admitStep state now window =
      ({ nextEmit := now + window, suppressed := 0 }, some state.suppressed) := by
  -- The `if` guard holds by `due`, selecting the emit branch.
  simp [admitStep, due]

-- Promise: while `now` is strictly before `nextEmit`, the gate suppresses the
-- failure, keeps `nextEmit` unchanged, and increments `suppressed` by 1.
theorem admitStep_suppresses_inside_window (state : GateState) (now window : Nat)
    (inside : now < state.nextEmit) :
    admitStep state now window =
      ({ nextEmit := state.nextEmit, suppressed := state.suppressed + 1 }, none) := by
  -- `now < state.nextEmit` refutes `state.nextEmit ≤ now`, selecting suppress.
  have notDue : ¬ state.nextEmit ≤ now := Nat.not_le.mpr inside
  simp [admitStep, notDue]

-- Promise: every failure is conserved 1-for-1 across any `admitStep` (either
-- reported in the emitted summary together with this failure, or stored in the
-- new suppressed counter).
theorem admitStep_conserves_failures (state : GateState) (now window : Nat) :
    let (next, out) := admitStep state now window
    next.suppressed + (match out with | some s => s + 1 | none => 0) =
      state.suppressed + 1 := by
  -- Split on whether the window is due; both branches sum to `state.suppressed + 1`.
  by_cases due : state.nextEmit ≤ now
  · simp [admitStep, due]
  · simp [admitStep, due]

-- Promise: admitting an expected failure leaves the unexpected gate untouched.
theorem admitCategory_expected_leaves_unexpected (gates : Gates) (now window : Nat) :
    (admitCategory gates true now window).1.unexpected = gates.unexpected := by
  -- The `isExpected = true` branch updates only the `expected` field.
  simp [admitCategory]

-- Promise: admitting an unexpected failure leaves the expected gate untouched.
theorem admitCategory_unexpected_leaves_expected (gates : Gates) (now window : Nat) :
    (admitCategory gates false now window).1.expected = gates.expected := by
  -- The `isExpected = false` branch updates only the `unexpected` field.
  simp [admitCategory]

end BroadcastFailureGate
