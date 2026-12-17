/-!
# ProximityLinkReports: each device's latest report, and its losses

The story, in plain words. A phone's radio tells a DefraDB node what it sees
nearby, many times a second: "device d is near, saying it is node p", or
"device d is gone". The node cannot refuse these reports and cannot keep
them all, so for each device it keeps one slot: the latest report, and a
mark that says "this device was lost since you last looked". The node takes
the slot now and then, and applies what it finds to its table of devices.

What the table needs from a run of reports is two things: the latest one
(where the device is now), and whether any of them was a loss (a loss is
what lets the node open a link to a device it shut for lying, so a loss
followed at once by a new sighting must still count).

What is promised:
- taking the slot after any run of reports gives the table the same two
  things as the whole run would: the same latest report, and a loss exactly
  when the run held one (`take_effect`);
- the reports taken are themselves a run whose latest report is the run's
  latest, so applying them in order leaves the device where the run did
  (`take_last`), and they hold a loss exactly when the run did
  (`take_lost`);
- a run of reports into an empty slot queues the device exactly once, and
  none at all into a slot already full, so the queue never holds a device
  twice for one filling (`queued_once`, `full_queues_nothing`).

What goes on between threads (the radio writing while the node takes) is
the TLA+ model `proofs/tla/ProximityLinkReports.tla`; this file carries the
laws of one slot that the model takes on trust. So are the report stamps,
which only matter when a loss's mark and its slot write are seen apart.

Rust anchors: `LocalLinks::discovered`, `LocalLinks::lost`,
`LocalLinks::write` and `Shared::sightings`
(`crates/database/pinc/src/local_link/host.rs`).
-/

namespace ProximityLinkReports

-- A report about one device: near, advertising a node, or gone.
inductive Sighting where
  -- the device is in range and advertises this node.
  | near (node : Nat)
  -- the device is out of range.
  | gone
  -- two reports can be compared for equality.
  deriving DecidableEq, Repr

-- Whether a report is a loss.
def isGone : Sighting → Bool
  -- a near report is not a loss.
  | .near _ => false
  -- a gone report is.
  | .gone => true

-- One device's slot: the latest report not taken yet, and the loss mark.
structure Slot where
  -- the latest report, or none when the slot is empty.
  latest : Option Sighting
  -- set when the device was lost since the slot was last taken.
  lost : Bool

-- The slot as the node leaves it after taking it: empty, no mark.
def Slot.empty : Slot :=
  -- no report and no loss.
  ⟨none, false⟩

-- One report into a slot: the new slot, and whether the device must be
-- queued (only when the slot was empty; a full slot is queued already).
-- A loss sets the mark before it writes the slot, as `LocalLinks::lost` does.
def report (s : Slot) (x : Sighting) : Slot × Bool :=
  -- the report replaces the latest, a loss sets the mark, and an empty slot queues.
  (⟨some x, s.lost || isGone x⟩, s.latest.isNone)

-- A run of reports into a slot, oldest first.
def fill : Slot → List Sighting → Slot
  -- no report leaves the slot as it is.
  | s, [] => s
  -- each report goes in, then the rest.
  | s, x :: xs => fill (report s x).1 xs

-- How many times a run of reports queues the device.
def queued : Slot → List Sighting → Nat
  -- no report queues nothing.
  | _, [] => 0
  -- a report queues once if it found the slot empty, then the rest count.
  | s, x :: xs => (if (report s x).2 then 1 else 0) + queued (report s x).1 xs

-- The reports the node takes from a slot, in the order it applies them:
-- a loss first when the mark is set and the latest is not itself a loss,
-- then the latest. This is `Shared::sightings` for one device.
def take (s : Slot) : List Sighting :=
  -- the loss the mark stands for, unless the latest says it already.
  (if s.lost && s.latest != some .gone then [.gone] else []) ++ s.latest.toList

-- The latest report of a run, or none for no report.
def lastOf : List Sighting → Option Sighting
  -- no report has no latest.
  | [] => none
  -- the latest of the rest, or this report when the rest is empty.
  | x :: xs => match lastOf xs with
    -- the rest is empty: this report is the latest.
    | none => some x
    -- the rest has a latest: that one.
    | some y => some y

-- Whether a run of reports holds a loss.
def anyGone : List Sighting → Bool
  -- no report holds no loss.
  | [] => false
  -- this report is a loss, or one of the rest is.
  | x :: xs => isGone x || anyGone xs

-- Sanity: the latest of a run that ends in `x` is `x`.
theorem lastOf_append (xs : List Sighting) (x : Sighting) :
    lastOf (xs ++ [x]) = some x := by
  -- by the run's length, from the front.
  induction xs with
  -- the run is `x` alone.
  | nil => rfl
  -- a report before the rest changes nothing once the rest ends in `x`.
  | cons y ys ih => simp [lastOf, ih]

-- A run's reports leave the mark set exactly when it was set or one of them
-- was a loss.
theorem fill_lost (s : Slot) (xs : List Sighting) :
    (fill s xs).lost = (s.lost || anyGone xs) := by
  -- by the run, for every starting slot.
  induction xs generalizing s with
  -- no report: the mark is as it was.
  | nil => simp [fill, anyGone]
  -- one report, then the rest: the mark gathers each loss.
  | cons x xs ih => simp [fill, report, ih, anyGone, Bool.or_assoc]

-- A run's reports leave its latest report in the slot, or the slot's own
-- when the run is empty.
theorem fill_latest (s : Slot) (xs : List Sighting) :
    (fill s xs).latest = (match lastOf xs with | none => s.latest | some y => some y) := by
  -- by the run, for every starting slot.
  induction xs generalizing s with
  -- no report: the slot is as it was.
  | nil => simp [fill, lastOf]
  -- one report, then the rest: either the rest's latest, or this report.
  | cons x xs ih =>
    -- the rest is empty or not.
    cases h : lastOf xs <;> simp [fill, report, ih, lastOf, h]

-- A run with a loss in it has a latest report.
theorem lastOf_some_of_gone (xs : List Sighting) (h : anyGone xs = true) :
    lastOf xs ≠ none := by
  -- by the run.
  induction xs with
  -- an empty run holds no loss.
  | nil => simp [anyGone] at h
  -- a run of at least one report always has a latest.
  | cons x xs _ => cases h' : lastOf xs <;> simp [lastOf, h']

-- The latest report of a run is one of its reports, so a run with no loss
-- has a latest that is no loss.
theorem lastOf_not_gone (xs : List Sighting) (h : anyGone xs = false) (y : Sighting)
    (hy : lastOf xs = some y) : isGone y = false := by
  -- by the run.
  induction xs with
  -- an empty run has no latest.
  | nil => simp [lastOf] at hy
  -- the latest is this report or the rest's latest, and neither is a loss.
  | cons x xs ih =>
    -- what the run holds splits into this report and the rest.
    simp [anyGone] at h
    -- the rest is empty or not.
    cases h' : lastOf xs with
    -- the latest is this report, which is no loss.
    | none =>
      -- read the latest off the definition.
      simp [lastOf, h'] at hy
      -- it is `x`.
      subst hy
      -- and `x` is no loss.
      simpa using h.1
    -- the latest is the rest's, which is no loss.
    | some z =>
      -- read the latest off the definition.
      simp [lastOf, h'] at hy
      -- it is `z`.
      subst hy
      -- the rest holds no loss either.
      exact ih (by simpa [anyGone] using h.2) h'

-- What a run tells the table: whether it held a loss, and its latest report.
def effect (xs : List Sighting) : Bool × Option Sighting :=
  -- the two things the table needs.
  (anyGone xs, lastOf xs)

-- From an empty slot, a run leaves the mark set exactly when it held a loss.
theorem empty_lost (xs : List Sighting) : (fill Slot.empty xs).lost = anyGone xs := by
  -- the general law, from a clear mark.
  simpa [Slot.empty] using fill_lost Slot.empty xs

-- From an empty slot, a run leaves its latest report in the slot.
theorem empty_latest (xs : List Sighting) : (fill Slot.empty xs).latest = lastOf xs := by
  -- the general law, from an empty slot.
  rw [fill_latest]
  -- the run is empty or not; either way the slot holds the run's latest.
  cases lastOf xs <;> rfl

-- Taking the slot after a run, from empty, holds a loss exactly when the run did.
theorem take_lost (xs : List Sighting) :
    anyGone (take (fill Slot.empty xs)) = anyGone xs := by
  -- the slot's mark and latest, read off the run.
  have hl := empty_lost xs
  -- its latest.
  have hr := empty_latest xs
  -- from here on, only the slot's mark and latest matter.
  generalize fill Slot.empty xs = s at hl hr ⊢
  -- the run holds a loss or not.
  cases hg : anyGone xs with
  -- no loss: the mark is clear, and the latest is no loss.
  | false =>
    -- the run is empty or not.
    cases hx : lastOf xs with
    -- an empty run: nothing to take.
    | none => simp [take, hl, hr, hg, hx, anyGone]
    -- a latest that is no loss.
    | some y =>
      -- the latest is no loss.
      have := lastOf_not_gone xs hg y hx
      -- so what is taken is it alone, and holds no loss.
      simp [take, hl, hr, hg, hx, anyGone, this]
  -- a loss: the mark is set, so a loss is taken, from the mark or the latest.
  | true =>
    -- the run has a latest.
    have hne := lastOf_some_of_gone xs hg
    -- the latest is a loss or not.
    cases hx : lastOf xs with
    -- impossible: a run with a loss has a latest.
    | none => exact absurd hx hne
    -- either way, a loss is among what is taken.
    | some y => cases y <;> simp [take, hl, hr, hg, hx, anyGone, isGone]

-- Taking the slot after a run, from empty, ends with the run's latest report,
-- so applying what is taken in order leaves the device where the run did.
theorem take_last (xs : List Sighting) :
    lastOf (take (fill Slot.empty xs)) = lastOf xs := by
  -- the slot's mark and latest, read off the run.
  have hl := empty_lost xs
  -- its latest.
  have hr := empty_latest xs
  -- from here on, only the slot's mark and latest matter.
  generalize fill Slot.empty xs = s at hl hr ⊢
  -- the run is empty or not.
  cases hx : lastOf xs with
  -- an empty run: the mark is clear and the slot empty, so nothing is taken.
  | none =>
    -- an empty run holds no loss.
    have hg : anyGone xs = false := by
      -- a loss would give the run a latest.
      cases hg : anyGone xs with
      -- no loss: done.
      | false => rfl
      -- a loss: impossible.
      | true => exact absurd hx (lastOf_some_of_gone xs hg)
    -- nothing is taken, so the taken run has no latest.
    simp [take, hr, hx, hl, hg, lastOf]
  -- a latest: what is taken ends with it.
  | some y =>
    -- the taken run is a possible loss, then the latest.
    simp only [take, hr, hx, Option.toList]
    -- whichever prefix, the run ends with the latest.
    split <;> simp [lastOf_append, lastOf]

-- Taking the slot after a run gives the table what the whole run would.
theorem take_effect (xs : List Sighting) :
    effect (take (fill Slot.empty xs)) = effect xs := by
  -- both halves, from the two theorems above.
  simp [effect, take_lost, take_last]

-- Into a slot already full, a run of reports queues nothing.
theorem full_queues_nothing (s : Slot) (h : s.latest.isSome = true) (xs : List Sighting) :
    queued s xs = 0 := by
  -- by the run, for every full slot.
  induction xs generalizing s with
  -- no report queues nothing.
  | nil => rfl
  -- a report into a full slot queues nothing and leaves it full.
  | cons x xs ih =>
    -- the slot was not empty.
    have hn : s.latest.isNone = false := by
      -- full is the opposite of empty.
      cases hs : s.latest <;> simp_all
    -- this report queues nothing, and the rest find the slot full.
    simp [queued, report, hn, ih]

-- Into an empty slot, a run of reports queues the device once, or not at
-- all for no report.
theorem queued_once (xs : List Sighting) :
    queued Slot.empty xs = if xs = [] then 0 else 1 := by
  -- the run is empty or not.
  cases xs with
  -- no report queues nothing.
  | nil => rfl
  -- the first report queues, and leaves the slot full for the rest.
  | cons x xs =>
    -- the rest find the slot full.
    have := full_queues_nothing ⟨some x, isGone x⟩ rfl xs
    -- one in all.
    simp [queued, report, Slot.empty, this]

end ProximityLinkReports
