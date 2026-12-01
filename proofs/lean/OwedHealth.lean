/-!
# OwedHealth: what the task remembers about failing items and targets

The story, in plain words. Work a write owes is done later by one task. Some
items fail. The task remembers the failing ones, to report them and to try
them again. After each turn it updates that memory from the items the turn's
pages moved and the items they left failing, even when a later page of the
turn broke. A turn that saw the log empty leaves nothing to remember. And a
target that no longer exists is forgotten with everything about it. The status
shows how many items the target still owes as far as the task knows, which is
how many it remembers as failing, however many the turn's last page took.

What must never happen:
* an item the turn moved is still remembered (`moved_forgotten`);
* an item the turn left failing is not remembered (`failing_remembered`);
* a remembered item the turn did not touch is dropped (`untouched_kept`);
* an item nobody saw fail is remembered (`only_failures`);
* an item is remembered although the log is empty (`emptied_forgets`);
* a dropped target is remembered, or one that is still there is forgotten
  (`absent_forgotten`, `listed_kept`);
* the status shows an item as owed although the turn moved every item
  (`all_moved_shows_none`), or more items than were remembered or failed
  (`shown_le`).

The memory is modelled as a list of item numbers; its order means nothing.

Rust anchors: `Health::turned`, `Health::items`, `Health::forget_absent` and
`Health::view` in `crates/database/db/src/owed/health.rs`.
-/

namespace OwedHealth

-- The memory after a turn: nothing if it saw the log empty, else the old
-- memory without the moved items, with the failing ones.
def noted (memory moved fails : List Nat) (emptied : Bool) : List Nat :=
  -- An empty log owes nothing; otherwise drop the moved and add the failing.
  if emptied then [] else memory.filter (fun i => !moved.contains i) ++ fails

-- An item the turn moved, and did not see fail again, is not remembered.
theorem moved_forgotten (memory moved fails : List Nat) (emptied : Bool) (i : Nat)
    -- The item moved and is not among the failing ones.
    (h : i ∈ moved) (hf : i ∉ fails) :
    i ∉ noted memory moved fails emptied := by
  -- Look at both kinds of turn, and at both halves of the new memory.
  cases emptied <;> simp [noted, h, hf]

-- An item the turn left failing is remembered, unless the log ended up empty.
theorem failing_remembered (memory moved fails : List Nat) (i : Nat)
    -- The item is among the failing ones.
    (h : i ∈ fails) :
    i ∈ noted memory moved fails false := by
  -- It is in the second half of the new memory.
  simp [noted, h]

-- A remembered item the turn did not move stays remembered.
theorem untouched_kept (memory moved fails : List Nat) (i : Nat)
    -- The item was remembered and did not move.
    (hm : i ∈ memory) (h : i ∉ moved) :
    i ∈ noted memory moved fails false := by
  -- It passes the filter, so it is in the first half of the new memory.
  simp [noted, hm, h]

-- Whatever is remembered was remembered before or failed in this turn.
theorem only_failures (memory moved fails : List Nat) (emptied : Bool) (i : Nat)
    -- The item is remembered after the turn.
    (h : i ∈ noted memory moved fails emptied) :
    i ∈ memory ∨ i ∈ fails := by
  -- An emptied log remembers nothing; otherwise the item is in one half.
  cases emptied with
  -- The log was empty, so nothing is remembered.
  | true => simp [noted] at h
  -- The item is in the old memory or among the failing ones.
  | false =>
    -- Unfold the new memory into its two halves.
    simp [noted] at h
    -- Take whichever half it is in.
    exact h.elim (fun kept => Or.inl kept.1) Or.inr

-- A turn that saw the log empty remembers nothing.
theorem emptied_forgets (memory moved fails : List Nat) :
    noted memory moved fails true = [] := by
  -- By definition.
  simp [noted]

-- How many items the status shows as still owed.
def shown (memory : List Nat) : Nat :=
  -- As many as are remembered.
  memory.length

-- A turn that moved every item it knew of shows none as owed, whether or not
-- it got to see the log empty.
theorem all_moved_shows_none (memory moved : List Nat) (emptied : Bool)
    -- Every remembered item moved, and none failed.
    (h : ∀ i ∈ memory, i ∈ moved) :
    shown (noted memory moved [] emptied) = 0 := by
  -- Nothing passes the filter, so nothing is left to count.
  cases emptied <;> simp_all [shown, noted]

-- A turn never shows more items than were remembered before it or failed in it.
theorem shown_le (memory moved fails : List Nat) (emptied : Bool) :
    shown (noted memory moved fails emptied) ≤ memory.length + fails.length := by
  -- Look at both kinds of turn.
  cases emptied with
  -- The log was empty, so nothing is shown.
  | true => simp [shown, noted]
  -- A filter never makes a list longer.
  | false =>
    -- The shown items are what passed the filter and the failing ones.
    have kept := List.length_filter_le (fun i => !moved.contains i) memory
    -- Count both halves.
    simp only [shown, noted, Bool.false_eq_true, if_false, List.length_append]
    -- The first half is no longer than the memory was.
    omega

-- The remembered targets of one kind after a pass listed those that exist.
def forgetAbsent (remembered listed : List Nat) : List Nat :=
  -- Keep those that are listed.
  remembered.filter listed.contains

-- A target that is not listed is not remembered.
theorem absent_forgotten (remembered listed : List Nat) (t : Nat) (h : t ∉ listed) :
    t ∉ forgetAbsent remembered listed := by
  -- It does not pass the filter.
  simp [forgetAbsent, h]

-- A remembered target that is listed stays remembered.
theorem listed_kept (remembered listed : List Nat) (t : Nat)
    -- It is remembered and listed.
    (hr : t ∈ remembered) (h : t ∈ listed) :
    t ∈ forgetAbsent remembered listed := by
  -- It passes the filter.
  simp [forgetAbsent, hr, h]

end OwedHealth
