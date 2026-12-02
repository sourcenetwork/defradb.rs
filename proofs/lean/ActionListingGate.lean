-- A test releases an action once it has read the listing. The deadline
-- can expire first. Both runners must preserve which event won.
-- This models HeldAction::end_hold in tools/integration-test/src/action_gate.rs
-- and the armed file consumed by gate.go and Release::open.

-- The Rust atomic starts waiting and records the winning terminal outcome.
inductive HoldOutcome where
  | waiting
  | released
  | expired

-- Only a waiting hold can change, just as in the Rust compare-and-exchange.
def endHold (current : HoldOutcome) (expiry : Bool) : HoldOutcome :=
  match current with
  | .waiting => if expiry then .expired else .released
  | finished => finished

-- Go starts with the armed file present and the expired marker absent.
-- Release removes the armed file. Expiry renames it to the marker.
def endFileHold (armed expired expiry : Bool) : Bool × Bool :=
  (false, expired || (armed && expiry))

-- These are the file states corresponding to each Rust outcome.
def holdFiles : HoldOutcome → Bool × Bool
  | .waiting => (true, false)
  | .released => (false, false)
  | .expired => (false, true)

-- From any corresponding state, a release or timeout preserves correspondence.
theorem endHold_matches_files (state : HoldOutcome) (expiry : Bool) :
    holdFiles (endHold state expiry) =
      endFileHold (holdFiles state).1 (holdFiles state).2 expiry := by
  -- Check each initial state with both possible requests to end the hold.
  cases state <;> cases expiry <;> rfl

-- Once either event wins, a second event cannot change its outcome.
theorem endHold_keeps_winner (first second : Bool) :
    endHold (endHold .waiting first) second = endHold .waiting first := by
  -- The first event leaves a terminal state, which the second keeps.
  cases first <;> rfl
