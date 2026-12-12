import TextCrdt.Compact

/-!
# Checked replay selection

These limits stand for `usize::MAX` and `isize::MAX`. Only critical-base
selection is modeled: `shortcut` collects the other prerequisites for a
successful shortcut, and `count` is abstract rather than a length reachable
in a real history. The separate version check and edit decoding are not
modeled. Under the replay law's assumptions, choosing the shortcut still
yields the same visible text as full replay.
-/

namespace TextCrdt

-- The two capacities of this host.
structure ReplayLimits where
  hostSize : Nat -- How large an unsigned host size may be.
  spanWidth : Nat -- How large a signed span width may be.

-- The decision made before building the base span.
inductive ReplayPlan where
  | fullHistory -- Use ordinary replay without a base span.
  | baseSpan -- A representable critical block is usable as a shortcut.
  deriving DecidableEq -- Lets a theorem distinguish the two plans.

def chooseReplay (limits : ReplayLimits) (count : Nat) (shortcut : Bool) : ReplayPlan :=
  if shortcut = true ∧ count ≤ limits.hostSize ∧ count ≤ limits.spanWidth then .baseSpan
  else .fullHistory

-- A shortcut is selected exactly when both host bounds and its prerequisites hold.
theorem chooseReplay_span_iff (limits : ReplayLimits) (count : Nat) (shortcut : Bool) :
    chooseReplay limits count shortcut = .baseSpan ↔
      shortcut = true ∧ count ≤ limits.hostSize ∧ count ≤ limits.spanWidth := by
  unfold chooseReplay
  split <;> simp_all

-- A base that exceeds either host bound always uses the full history.
theorem wide_base_uses_full_replay (limits : ReplayLimits) (count : Nat) (shortcut : Bool)
    (wide : limits.hostSize < count ∨ limits.spanWidth < count) :
    chooseReplay limits count shortcut = .fullHistory := by
  rcases wide with wide | wide <;> simp [chooseReplay, Nat.not_le.mpr wide]

-- Observe the visible characters after running the edits.
private def replayText (es : List Edit) (t : Tree) (dead : Nat → Bool) : List Nat :=
  let result := run es t dead
  visible result.2 result.1.trav

-- The shortcut starts from the compacted base.
private def replayByPlan (plan : ReplayPlan) (es : List Edit) (t : Tree)
    (dead : Nat → Bool) : List Nat :=
  match plan with
  | .fullHistory => replayText es t dead
  | .baseSpan => replayText es (compact t dead) dead

-- Both successful plans yield the same visible text for lawful edits.
theorem lawful_replay_preserved (limits : ReplayLimits) (count : Nat) (shortcut : Bool)
    (es : List Edit) (t : Tree) (dead : Nat → Bool)
    (hroot : dead 0 = true) (ht : Rooted t) (hok : Okay es dead) :
    replayByPlan (chooseReplay limits count shortcut) es t dead = replayText es t dead := by
  unfold chooseReplay
  split
  · simpa [replayByPlan, replayText] using run_compact es t dead hroot ht hok
  · rfl

end TextCrdt
