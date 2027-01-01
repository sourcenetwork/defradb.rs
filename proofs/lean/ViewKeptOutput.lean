/-!
# ViewKeptOutput: a refresh that keeps a version serves only items the node stored

The story, in plain words. A Single view's output is stored in versions, one per source
document. A version names its view items by their CIDs, and the node stores each item under its
CID. A refresh runs the view's query and lens over every document again. When a document has
not changed since the version it serves was written, its member root is the same, and the
refresh keeps that version and writes nothing for the document.

Who acts: refreshes, one after another. Each one writes a new version of a document or keeps
the version served. What can happen: the document did not change, and the refresh still
computes other output for it, because something the member root does not cover changed: a
migration of the source collection had not reached the stored document when the version was
written, and has now (#5090). What must never happen: the refreshed view points at an item
that the node never stored, so every read of the view fails.

What is promised:
- a refresh that writes a version, or keeps one, leaves every served item stored
  (`write_readable`, `keep_readable`), and so does any run of refreshes (`run_readable`);
- a refresh that keeps a version serves exactly what was served before (`keep_same`);
- as a RED check, keeping the version while pointing at the items the refresh computed leaves
  a view that cannot be read (`red_computed_items`).

Code it models: `crates/database/views/src/single/page.rs`, `Target::write_group` (`write`
is its branch that writes a version, `keep` the one that keeps the current heads) and
`crates/database/views/src/single/winner.rs`, `read_served` (what `keep` copies).
-/

namespace ViewKeptOutput

-- What a node holds for one document's group. `C` names items.
structure Node (C : Type) where
  -- The items the node stored, by CID.
  stored : C → Prop
  -- The items the view serves, in output order.
  served : List C

-- Any item names.
variable {C : Type}

-- The view can be read: every item it serves is stored.
def Readable (n : Node C) : Prop := ∀ c ∈ n.served, n.stored c

-- A refresh of a document that changed: it stores a version's items and serves them.
def write (n : Node C) (items : List C) : Node C :=
  -- What was stored stays, and the new items join it.
  { stored := fun c => n.stored c ∨ c ∈ items, served := items }

-- A refresh of a document that did not change: the items served are copied as they are.
def keep (n : Node C) : Node C := { stored := n.stored, served := n.served }

-- Promise: after a refresh wrote a version, the view can be read.
theorem write_readable (n : Node C) (items : List C) : Readable (write n items) := by
  -- Every served item is one the refresh has just stored.
  intro c h
  exact Or.inr h

-- Promise: after a refresh kept a version, a view that could be read still can.
theorem keep_readable (n : Node C) (h : Readable n) : Readable (keep n) := h

-- Promise: a refresh that keeps a version changes nothing the view returns.
theorem keep_same (n : Node C) : (keep n).served = n.served := rfl

-- One refresh: `some items` when it writes a version of those items, `none` when it keeps one.
def refresh (n : Node C) (step : Option (List C)) : Node C :=
  -- Write or keep.
  match step with
  | some items => write n items
  | none => keep n

-- Promise: however many refreshes run, the view can be read after the last one.
theorem run_readable (steps : List (Option (List C))) (n : Node C) (h : Readable n) :
    Readable (steps.foldl refresh n) := by
  -- Go through the refreshes one by one.
  induction steps generalizing n with
  -- No refresh: nothing changed.
  | nil => exact h
  -- One more refresh: it either wrote or kept, and both leave a readable view.
  | cons step rest next =>
    apply next
    cases step with
    | some items => exact write_readable n items
    | none => exact keep_readable n h

-- RED: the version is kept and nothing is stored, yet the computed items are served.
def keepComputed (n : Node C) (items : List C) : Node C :=
  -- The store stays as it was; only what is served changes.
  { stored := n.stored, served := items }

-- Promise: that refresh can break a view that could be read. The view serves item 1, which is
-- stored; the refresh computes item 2 and points at it, and item 2 was never stored.
theorem red_computed_items :
    ∃ (n : Node Nat) (items : List Nat), Readable n ∧ ¬ Readable (keepComputed n items) := by
  -- The node stored item 1 alone, and serves it.
  refine ⟨{ stored := fun c => c = 1, served := [1] }, [2], ?_, ?_⟩
  -- It can be read: its one item is item 1.
  · intro c h
    simpa using h
  -- After the bug it serves item 2, and item 2 is not item 1.
  · intro h
    have two : (2 : Nat) = 1 := h 2 (by simp [keepComputed])
    omega

end ViewKeptOutput
