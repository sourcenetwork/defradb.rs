import ViewGroupMerge

/-!
# A group that returns to an earlier state writes a new version

The story. A group's members can return to an earlier state: a book moves to
another author and back, a value is edited and then undone. The member root is
then equal to that of an ancestor version. #3647 ("Equivalent group versions")
says the node writes a new version on its current head rather than reusing the
ancestor, because reusing it would move the head back in its own history.

Under head-hash leaves a returned state has a new root, since the changes
that brought it back are new writes with new CIDs; the root equals an
ancestor's only when the node holds exactly that ancestor's changes. A drain
or refresh in that case writes nothing, as the head already includes it
(`ViewGroupMergePrecondition.drain_adds_nothing`). The rule here is for a root
that does come back, as under the value leaves #3647 had before.

Who acts: a node writing a group's next version. What can happen: the new
member root equals the root of an older version of the group. What must never
happen: the node's head goes back to an ancestor, so that every other node,
which holds the newer head, serves something else forever.

We prove, on the group history of `ViewGroupMerge`:

* a new version written on the current head is above it and beats it, so
  every node holding it serves it or something better
  (`new_version_moves_forward`), while having the earlier version's member
  root (`new_version_equivalent`);
* an ancestor never beats a head it is below, so no node that received the
  newer head serves the ancestor (`ancestor_never_served`);
* concretely, a node that reuses the ancestor serves it while a peer holding
  the same versions serves the newer head, and neither changes: the nodes
  disagree for good (`reuse_diverges`). The new version settles both on it
  (`new_version_agrees`).

The Rust this models. Planned: the "whichever version exists first" match in
`db::view::group::heads` (planned `match_existing_head`), which compares
the root it would build with the current heads only, never their ancestors.
Existing code it follows: the head set operand
`crates/engine/storage/src/backends/regolith/merge/head_set.rs` (`fold`).
-/

namespace ViewGroupMergeNoReuse

open ViewHeadChoice ViewGroupMerge

-- Some lemmas below do not compare versions; that is fine.
set_option linter.unusedSectionVars false

variable {V : Type} [DecidableEq V] (G : Dag V)

/-- **A new version moves the head forward.** A version listing the current
    head as a parent is above it and beats it in head choice. -/
theorem new_version_moves_forward (h n : V) (hp : h ∈ G.parents n) :
    G.le h n = true ∧ beats (G.head n) (G.head h) = true := by
  -- A listed parent is a strict ancestor, and a descendant beats its ancestor.
  obtain ⟨le, ne⟩ := G.parent_below n h hp
  exact ⟨le, desc_beats G h n le ne⟩

/-- The new version may carry an ancestor's member root and definition: it is
    then equivalent to that ancestor while being a different, newer version. -/
theorem new_version_equivalent (a h n : V) (ah : G.le a h = true) (hp : h ∈ G.parents n)
    (root : G.root n = G.root a) (view : G.view n = G.view a) :
    Equiv G n a ∧ n ≠ a ∧ G.prio a < G.prio n := by
  -- `a ≤ h < n`, so `a` is a strict ancestor of `n`.
  obtain ⟨hn, ne⟩ := G.parent_below n h hp
  have an : G.le a n = true := G.le_trans _ _ _ ah hn
  have ane : a ≠ n := by
    intro e; subst e
    exact ne (le_antisymm G _ _ hn ah)
  exact ⟨⟨root, view⟩, fun e => ane e.symm, G.rises a n an ane⟩

/-- **An ancestor is never served by a node that holds the newer head.** Any
    head set that sandwiches received versions including a strict descendant
    of `a` serves something other than `a`. -/
theorem ancestor_never_served (R H : List V) (inv : Sandwich G R H)
    (a h : V) (hR : h ∈ R) (ah : G.le a h = true) (ne : a ≠ h) :
    served G H ≠ some (G.head a) := by
  -- The served version beats or equals every received one, `h` included.
  obtain ⟨w, _, sw, best⟩ := served_is_best G R H inv (by intro e; rw [e] at hR; cases hR)
  intro sa
  rw [sw] at sa
  have wa : G.head w = G.head a := Option.some.inj sa
  -- So `a` would beat or equal `h`, but `h` beats `a`.
  have := best h hR
  rw [wa] at this
  rcases this with e | b
  · exact ne (head_inj G _ _ e).symm
  · rw [beats_asymm _ _ (desc_beats G a h ah ne)] at b; cases b

/-! ## Reusing the ancestor, concretely -/

/-- Three versions: state X, then Y, then X again. -/
inductive Three where
  | g1
  | g2
  | g3
  deriving DecidableEq

/-- `g1 → g2 → g3`, where `g3` returns to `g1`'s member root. -/
def threeDag : Dag Three where
  -- A chain: earlier is below later.
  le := fun a b => match a, b with
    | .g1, _ => true
    | .g2, .g1 => false
    | .g2, _ => true
    | .g3, .g3 => true
    | .g3, _ => false
  le_refl := by intro a; cases a <;> rfl
  le_trans := by intro a b c; cases a <;> cases b <;> cases c <;> decide
  -- Heights 1, 2, 3.
  prio := fun a => match a with | .g1 => 1 | .g2 => 2 | .g3 => 3
  rises := by intro a b; cases a <;> cases b <;> decide
  -- Distinct one-byte CIDs.
  cid := fun a => match a with | .g1 => [1] | .g2 => [2] | .g3 => [3]
  cid_inj := by intro a b; cases a <;> cases b <;> simp
  -- Each lists the one before.
  parents := fun a => match a with | .g1 => [] | .g2 => [.g1] | .g3 => [.g2]
  parent_below := by intro v p; cases v <;> cases p <;> decide
  -- X is root 1, Y is root 2; `g3` is X again.
  root := fun a => match a with | .g1 => 1 | .g2 => 2 | .g3 => 1
  -- One view definition.
  view := fun _ => 0

/-- **Counterexample: reuse diverges.** The node returning to X sets its head
    back to `g1` and serves it; a peer that received `g1` and `g2` serves `g2`,
    and the head-choice rule keeps it there, since `g2` beats `g1`. -/
theorem reuse_diverges :
    served threeDag [.g1] = some (threeDag.head .g1) ∧
    (run (addExact threeDag) [.g1, .g2]).heads = [.g2] ∧
    served threeDag (run (addExact threeDag) [.g1, .g2]).heads = some (threeDag.head .g2) ∧
    -- Even the node's own received versions put `g2` above its reused head.
    beats (threeDag.head .g2) (threeDag.head .g1) = true := by
  -- Computed on the concrete history.
  decide

/-- **The new version agrees.** Writing `g3` instead, every node holding the
    versions, in any order, has `g3` as its one head and serves it. -/
theorem new_version_agrees :
    (run (addExact threeDag) [.g1, .g2, .g3]).heads = [.g3] ∧
    (run (addExact threeDag) [.g3, .g1, .g2]).heads = [.g3] ∧
    served threeDag (run (addLit threeDag) [.g2, .g3, .g1]).heads = some (threeDag.head .g3) := by
  -- Computed on the concrete history.
  decide

end ViewGroupMergeNoReuse
