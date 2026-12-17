import ViewGroupMerge

/-!
# The covered-head rule

The story. A node that writes one change at a time makes G1 → G2 → G3; one
that took both changes together makes G1 → G2′, with the same member root as
G3. A node that never saw G2′ writes G4 on G3 alone. Nodes holding G2′ then see
G4 and G2′ as competing heads, though G4 already includes everything G2′ does.
The covered-head rule (#3647, "Equivalent group versions") removes such a head:
a head whose member root and view definition equal those of a strict ancestor
of another head is covered and leaves the group head key. Its header is kept.

Who acts: a node holding a group's heads and the headers it walks back
through. What can happen: any set of heads, from any histories. What must
never happen: the rule removes every head, removes the head the node serves,
removes a head whose state no other head's history holds, or gives a different
answer when run again.

Design error found. As written, two heads can cover each other: node A went
X → Y, node B went X → Y → X. A's head (Y) equals B's middle version, an
ancestor of B's head; B's head (X) equals the shared first version, an ancestor
of A's head. Both are covered, so the head key is left empty
(`as_written_empties`, the RED case). The rule #3647 now states, modelled
here: head H is covered by head K only when

1. K beats H in stage 1's head choice (higher priority, or equal priority and
   greater CID), so mutual covering is impossible and the served head stays;
2. H's member root and view definition equal those of a strict ancestor A of K;
3. every parent of H is A itself or an ancestor of A: H forked off K's own
   line, so A was computed from everything H started from. A parent equal to
   A counts (H may repeat A's members on A, as a merge written on A by a node
   missing A's history does), and that is why guard 1 is needed: such an H can
   tie K in priority and win on CID. A late drain is the same shape, though under
   the drain rule a drain whose members are in a head's history writes nothing.

Every head is tested against the head set as it stands, so the result does not
depend on the order heads are listed in.

We prove, for the guarded rule:

* it keeps the head the node serves, so it never changes what is served and
  never removes the last head (`guarded_keeps_winner`, `guarded_served_same`,
  `guarded_nonempty`);
* a head it removes is equivalent to a strict ancestor of a head that beats it,
  an ancestor above every parent of the removed head, and a head with no such
  match is never removed (`guarded_removed_reason`, `guarded_keeps_uncovered`);
* running it again removes nothing more (`guarded_idempotent`);
* the issue's own case is covered: G2′ beside G4 (`issue_example_covered`).
* a merge written on the matching version by a node missing its history is
  covered when the head beside it wins, and kept, with the head served, when it
  wins itself (`missing_merge_covered`, `missing_merge_winner_kept`), the case
  `ViewConvergence` `Red_CoverNoBeats` plants;
* a late drain, the same shape, likewise (`late_drain_covered`,
  `late_drain_winner_kept`).

The Rust this models. Planned: the covered-head check in
`db::view::group::heads` (planned `drop_covered_heads`), which walks back
through a head's history bounded by its height, and its caller at admission
(planned `admit_group_version`). Existing code it sits beside: the head set
operand `crates/engine/storage/src/backends/regolith/merge/head_set.rs`
(`fold`).
-/

namespace ViewCoveredHeads

open ViewHeadChoice ViewGroupMerge

-- Some lemmas below do not compare versions; that is fine.
set_option linter.unusedSectionVars false

variable {V : Type} [DecidableEq V] (G : Dag V)

/-- `matchBy R h k`: some held version `a` is a strict ancestor of head `k`
    with `h`'s member root and view definition. `R` is what the walk back can
    reach: the headers the node holds (exact, see `ViewGroupMerge`). -/
def matchBy (R : List V) (h k : V) : Bool :=
  -- Look for such an `a` among the held headers.
  R.any (fun a =>
    -- `a` is strictly in `k`'s past,
    G.le a k && a != k &&
    -- and has `h`'s member root and view definition.
    G.root a == G.root h && G.view a == G.view h)

/-- `forkedBelow R h k`: as `matchBy`, and also every parent of `h` is in the
    past of that `a`, so `h` forked off `k`'s line below `a`. -/
def forkedBelow (R : List V) (h k : V) : Bool :=
  -- Look for such an `a` among the held headers.
  R.any (fun a =>
    -- `a` is strictly in `k`'s past,
    G.le a k && a != k &&
    -- has `h`'s member root and view definition,
    G.root a == G.root h && G.view a == G.view h &&
    -- and is above every parent `h` lists.
    (G.parents h).all (fun p => G.le p a))

/-- The rule as written (RED): covered by any other head's matching ancestor. -/
def coveredAsWritten (R H : List V) (h : V) : Bool :=
  -- Some other head whose past holds `h`'s state.
  H.any (fun k => k != h && matchBy G R h k)

/-- The rule as decided: covered only by a head that beats it, through an
    ancestor above every parent of `h`. -/
def coveredGuarded (R H : List V) (h : V) : Bool :=
  -- Some head that beats `h`, with `h` forked off its line below a match.
  H.any (fun k => beats (G.head k) (G.head h) && forkedBelow G R h k)

/-- Remove from the heads every head the given test calls covered. All heads
    are tested against the same head set, so the result does not depend on the
    order they are listed in. -/
def dropCovered (cov : V → Bool) (H : List V) : List V :=
  -- Keep a head unless it is covered.
  H.filter (fun h => !cov h)

/-- A head that beats every head is never covered under the guard. -/
theorem winner_not_covered (R H : List V) (w : V)
    (best : ∀ k ∈ H, wins (G.head w) (G.head k)) : coveredGuarded G R H w = false := by
  -- Any head that beats `w` would contradict `w` beating it.
  cases e : coveredGuarded G R H w
  · rfl
  · simp only [coveredGuarded, List.any_eq_true, Bool.and_eq_true] at e
    obtain ⟨k, kH, kb, _⟩ := e
    rcases best k kH with eq | wb
    · rw [eq, beats_irrefl] at kb; cases kb
    · rw [beats_asymm _ _ wb] at kb; cases kb

/-- **The served head stays.** The head that beats every other head is kept. -/
theorem guarded_keeps_winner (R H : List V) (w : V) (wH : w ∈ H)
    (best : ∀ k ∈ H, wins (G.head w) (G.head k)) :
    w ∈ dropCovered (coveredGuarded G R H) H := by
  -- It is a head, and it is not covered.
  simp only [dropCovered, List.mem_filter, winner_not_covered G R H w best]
  exact ⟨wH, rfl⟩

/-- If a listed head beats every listed head, the choice is that head. -/
theorem choose_eq_of_best (l : List Head) (w : Head) (wl : w ∈ l)
    (best : ∀ k ∈ l, wins w k) : choose l = some w := by
  -- The list is not empty, so the choice is some best head, which is unique.
  cases c : choose l with
  | none =>
    cases l with
    | nil => cases wl
    | cons x t => simp [choose] at c
  | some v =>
    rw [best_unique l v w (choose_mem l v c) wl (choose_wins l v c) best]

/-- **Covering never changes what is served.** -/
theorem guarded_served_same (R H : List V) :
    served G (dropCovered (coveredGuarded G R H) H) = served G H := by
  -- With no heads, nothing is served either way.
  cases c : choose (H.map G.head) with
  | none =>
    -- The mapped head list is empty, so `H` is empty.
    have e : H = [] := by
      cases H with
      | nil => rfl
      | cons x t => simp [choose] at c
    subst e
    rfl
  | some x =>
    -- The served head is one of the heads, and beats every head.
    obtain ⟨w, wH, wx⟩ := List.mem_map.mp (choose_mem _ x c)
    have best : ∀ k ∈ H, wins (G.head w) (G.head k) := by
      intro k kH; rw [wx]; exact choose_wins _ x c _ (List.mem_map_of_mem _ kH)
    -- It is kept, so it is still the best of the kept heads.
    have kept := guarded_keeps_winner G R H w wH best
    unfold served
    rw [c, ← wx]
    apply choose_eq_of_best _ _ (List.mem_map_of_mem _ kept)
    intro k kk
    obtain ⟨y, yD, rfl⟩ := List.mem_map.mp kk
    exact best y (List.mem_filter.mp yD).1

/-- **The last head is never removed.** A non-empty head set stays non-empty. -/
theorem guarded_nonempty (R H : List V) (ne : H ≠ []) :
    dropCovered (coveredGuarded G R H) H ≠ [] := by
  -- The served head is some head of `H`, and it is kept.
  cases c : choose (H.map G.head) with
  | none =>
    cases H with
    | nil => exact absurd rfl ne
    | cons x t => simp [choose] at c
  | some x =>
    obtain ⟨w, wH, wx⟩ := List.mem_map.mp (choose_mem _ x c)
    have kept := guarded_keeps_winner G R H w wH (by
      intro k kH; rw [wx]; exact choose_wins _ x c _ (List.mem_map_of_mem _ kH))
    intro e; rw [e] at kept; cases kept

/-- **Why a head is removed.** A removed head is equivalent (same member root
    and view definition) to a held strict ancestor of a head that beats it. -/
theorem guarded_removed_reason (R H : List V) (h : V) (hH : h ∈ H)
    (gone : h ∉ dropCovered (coveredGuarded G R H) H) :
    ∃ k ∈ H, beats (G.head k) (G.head h) = true ∧
      ∃ a ∈ R, G.le a k = true ∧ a ≠ k ∧ Equiv G a h ∧
        ∀ p ∈ G.parents h, G.le p a = true := by
  -- Not kept means covered.
  have cov : coveredGuarded G R H h = true := by
    cases e : coveredGuarded G R H h
    · exact absurd (List.mem_filter.mpr ⟨hH, by simp [e]⟩) gone
    · rfl
  simp only [coveredGuarded, forkedBelow, List.any_eq_true, List.all_eq_true,
    Bool.and_eq_true, bne_iff_ne, ne_eq, beq_iff_eq] at cov
  obtain ⟨k, kH, kb, a, aR, ⟨⟨⟨⟨ak, an⟩, ar⟩, av⟩, ps⟩⟩ := cov
  exact ⟨k, kH, kb, a, aR, ak, an, ⟨ar, av⟩, ps⟩

/-- **A head whose state no beating head's past holds is never removed.** -/
theorem guarded_keeps_uncovered (R H : List V) (h : V) (hH : h ∈ H)
    (alone : ∀ k ∈ H, beats (G.head k) (G.head h) = true →
      ∀ a ∈ R, G.le a k = true → a ≠ k → (∀ p ∈ G.parents h, G.le p a = true) →
        ¬ Equiv G a h) :
    h ∈ dropCovered (coveredGuarded G R H) H := by
  -- If it were removed, the reason would contradict `alone`.
  by_cases kept : h ∈ dropCovered (coveredGuarded G R H) H
  · exact kept
  · obtain ⟨k, kH, kb, a, aR, ak, an, eq, ps⟩ := guarded_removed_reason G R H h hH kept
    exact absurd eq (alone k kH kb a aR ak an ps)

/-- Covering is monotone: a head covered against fewer heads is covered
    against more. -/
theorem guarded_mono (R H H' : List V) (sub : ∀ x ∈ H', x ∈ H) (h : V)
    (c : coveredGuarded G R H' h = true) : coveredGuarded G R H h = true := by
  -- The same covering head is in the bigger set.
  simp only [coveredGuarded, List.any_eq_true] at c ⊢
  obtain ⟨k, kH, kc⟩ := c
  exact ⟨k, sub k kH, kc⟩

/-- **Running the rule again removes nothing more.** -/
theorem guarded_idempotent (R H : List V) :
    dropCovered (coveredGuarded G R (dropCovered (coveredGuarded G R H) H))
      (dropCovered (coveredGuarded G R H) H) =
    dropCovered (coveredGuarded G R H) H := by
  -- Every kept head stays kept: it was not covered by the larger set, so not by the smaller.
  apply List.filter_eq_self.mpr
  intro h hk
  have nc : coveredGuarded G R H h = false := by
    have := (List.mem_filter.mp hk).2
    simpa using this
  cases e : coveredGuarded G R (dropCovered (coveredGuarded G R H) H) h
  · rfl
  · have := guarded_mono G R H _ (fun x hx => (List.mem_filter.mp hx).1) h e
    rw [nc] at this; cases this

/-! ## The rule as written can remove every head -/

/-- Four versions: the shared start, A's one change, and B's two changes. -/
inductive Four where
  -- The shared first version, state X.
  | g1
  -- Node A's change X → Y.
  | ga2
  -- Node B's change X → Y.
  | gb2
  -- Node B's change back Y → X.
  | gb3
  deriving DecidableEq

/-- `a` is a strict ancestor of `b` in the two branches. -/
def fourBelow : Four → Four → Bool
  -- The start is below every later version.
  | .g1, .ga2 => true
  | .g1, .gb2 => true
  | .g1, .gb3 => true
  -- B's first change is below its second.
  | .gb2, .gb3 => true
  -- Nothing else.
  | _, _ => false

/-- The history: `g1 → ga2` on A, `g1 → gb2 → gb3` on B. -/
def fourDag : Dag Four where
  -- Below or equal.
  le := fun a b => decide (a = b) || fourBelow a b
  le_refl := by intro a; cases a <;> decide
  le_trans := by intro a b c; cases a <;> cases b <;> cases c <;> decide
  -- Heights 1, 2, 2, 3.
  prio := fun a => match a with | .g1 => 1 | .ga2 => 2 | .gb2 => 2 | .gb3 => 3
  rises := by intro a b; cases a <;> cases b <;> decide
  -- Distinct one-byte CIDs.
  cid := fun a => match a with | .g1 => [1] | .ga2 => [2] | .gb2 => [3] | .gb3 => [4]
  cid_inj := by intro a b; cases a <;> cases b <;> simp
  -- Each version's listed parents.
  parents := fun a => match a with | .g1 => [] | .ga2 => [.g1] | .gb2 => [.g1] | .gb3 => [.gb2]
  parent_below := by intro v p; cases v <;> cases p <;> decide
  -- State X is root 1, state Y is root 2.
  root := fun a => match a with | .g1 => 1 | .ga2 => 2 | .gb2 => 2 | .gb3 => 1
  -- One view definition.
  view := fun _ => 0

/-- **Counterexample to the rule as written.** A's head (Y) matches B's middle
    version, and B's head (X) matches the shared start, which is below A's
    head: each covers the other, and no head is left. The guarded rule keeps
    B's head, the one head choice serves: A's head forked at `g1`, below B's
    matching `gb2`. -/
theorem as_written_empties :
    dropCovered (coveredAsWritten fourDag [.g1, .ga2, .gb2, .gb3] [.ga2, .gb3])
      [.ga2, .gb3] = [] ∧
    dropCovered (coveredGuarded fourDag [.g1, .ga2, .gb2, .gb3] [.ga2, .gb3])
      [.ga2, .gb3] = [.gb3] := by
  -- Computed on the concrete history.
  decide

/-! ## The issue's own case -/

/-- One node wrote G1 → G2 → G3 → G4; another wrote G2′ on G1, with G3's members. -/
inductive Five where
  | g1
  | g2
  | g3
  | g4
  | g2'
  deriving DecidableEq

/-- `a` is a strict ancestor of `b`. -/
def fiveBelow : Five → Five → Bool
  -- The start is below everything after it.
  | .g1, .g2 => true
  | .g1, .g3 => true
  | .g1, .g4 => true
  | .g1, .g2' => true
  -- The first node's chain.
  | .g2, .g3 => true
  | .g2, .g4 => true
  | .g3, .g4 => true
  -- Nothing else.
  | _, _ => false

/-- The two branches; `g2'` and `g3` share a member root. -/
def fiveDag : Dag Five where
  -- Below or equal.
  le := fun a b => decide (a = b) || fiveBelow a b
  le_refl := by intro a; cases a <;> decide
  le_trans := by intro a b c; cases a <;> cases b <;> cases c <;> decide
  -- Heights.
  prio := fun a => match a with | .g1 => 1 | .g2 => 2 | .g3 => 3 | .g4 => 4 | .g2' => 2
  rises := by intro a b; cases a <;> cases b <;> decide
  -- Distinct one-byte CIDs.
  cid := fun a => match a with | .g1 => [1] | .g2 => [2] | .g3 => [3] | .g4 => [4] | .g2' => [5]
  cid_inj := by intro a b; cases a <;> cases b <;> simp
  -- Each version's listed parents.
  parents := fun a => match a with
    | .g1 => [] | .g2 => [.g1] | .g3 => [.g2] | .g4 => [.g3] | .g2' => [.g1]
  parent_below := by intro v p; cases v <;> cases p <;> decide
  -- `g3` and `g2'` hold the same members (root 3); the rest differ.
  root := fun a => match a with | .g1 => 1 | .g2 => 2 | .g3 => 3 | .g4 => 4 | .g2' => 3
  -- One view definition.
  view := fun _ => 0

/-- **The issue's case is covered** (GREEN): with heads G4 and G2′, G2′ is
    removed, since G4 beats it, G3 matches it and G2′'s parent G1 is below G3. -/
theorem issue_example_covered :
    dropCovered (coveredGuarded fiveDag [.g1, .g2, .g3, .g4, .g2'] [.g4, .g2'])
      [.g4, .g2'] = [.g4] := by
  -- Computed on the concrete history.
  decide

/-! ## A head that follows the matching version itself

The boundary case: the covered head's parent is the matching version `a`
itself, not something below it. Nodes A and B sync their sources. A merges
both changes into `va` (root 6) and B writes `vb` from its own (root 4); A
then writes the merge `m` over both. B's drain, owed before `m` arrived,
writes its own members again on its last version: `f`, root 4, parent `vb`.
`vb` is in `m`'s past with `f`'s members, so `m` covers `f` whenever `m`
wins the head choice. `m` and `f` have the same height, so the CID decides:
the flag says whether `f`'s CID is the greater one. -/

/-- The six versions of the late-drain history. -/
inductive Late where
  -- The shared first version.
  | v0
  -- A's version from both changes.
  | va
  -- B's version from its own change.
  | vb
  -- A's merge over `va` and `vb`.
  | m
  -- B's late drain, its own members again on `vb`.
  | f
  deriving DecidableEq

/-- `a` is a strict ancestor of `b`. -/
def lateBelow : Late → Late → Bool
  -- The start is below everything after it.
  | .v0, .va => true
  | .v0, .vb => true
  | .v0, .m => true
  | .v0, .f => true
  -- Both first versions are below the merge.
  | .va, .m => true
  | .vb, .m => true
  -- B's version is below its late drain.
  | .vb, .f => true
  -- Nothing else.
  | _, _ => false

/-- The late-drain history; `fWins` gives `f` the greater CID. -/
def lateDag (fWins : Bool) : Dag Late where
  -- Below or equal.
  le := fun a b => decide (a = b) || lateBelow a b
  le_refl := by intro a; cases a <;> decide
  le_trans := by intro a b c; cases a <;> cases b <;> cases c <;> decide
  -- Heights 1, 2, 2, 3, 3: `m` and `f` tie.
  prio := fun a => match a with | .v0 => 1 | .va => 2 | .vb => 2 | .m => 3 | .f => 3
  rises := by intro a b; cases a <;> cases b <;> decide
  -- Distinct one-byte CIDs; `f`'s is 9 or 4, either side of `m`'s 5.
  cid := fun a => match a with
    | .v0 => [1] | .va => [2] | .vb => [3] | .m => [5] | .f => if fWins then [9] else [4]
  cid_inj := by intro a b; cases fWins <;> cases a <;> cases b <;> simp
  -- Each version's listed parents.
  parents := fun a => match a with
    | .v0 => [] | .va => [.v0] | .vb => [.v0] | .m => [.va, .vb] | .f => [.vb]
  parent_below := by intro v p; cases v <;> cases p <;> decide
  -- `va` and `m` hold both changes (root 6); `vb` and `f` hold B's alone (root 4).
  root := fun a => match a with | .v0 => 0 | .va => 6 | .vb => 4 | .m => 6 | .f => 4
  -- One view definition.
  view := fun _ => 0

/-- **The late drain is covered when the merge wins** (GREEN): `f`'s only
    parent is the matching version `vb` itself, which the rule accepts, so
    with heads `m` and `f` only `m` is left. -/
theorem late_drain_covered :
    dropCovered (coveredGuarded (lateDag false) [.v0, .va, .vb, .m, .f] [.m, .f])
      [.m, .f] = [.m] := by
  -- Computed on the concrete history.
  decide

/-- **The beats guard keeps it when it wins** (GREEN): with `f`'s CID the
    greater, `f` is the head served, and the guard keeps both heads rather
    than remove the served one. -/
theorem late_drain_winner_kept :
    dropCovered (coveredGuarded (lateDag true) [.v0, .va, .vb, .m, .f] [.m, .f])
      [.m, .f] = [.m, .f] := by
  -- Computed on the concrete history.
  decide

/-! ## A merge written by a node missing the history

The case the beats guard is for, as `ViewConvergence` `Red_CoverNoBeats` plants it.
Node B writes `w2` and then `w3` on the shared first version `g`. Node A holds only `g`
and never receives `w2`, so when `w3` arrives it cannot tell `w3` descends from `g` and
keeps both as heads; its drain writes the merge `m` over both, with `w3`'s members.
B meanwhile writes `w4` on `w3`. A node holding the whole history sees `w3` in `w4`'s
past with `m`'s members, and every parent of `m` at or below `w3`. `m` and `w4` have the
same height, so the CID decides: the flag says whether `m`'s CID is the greater one. -/

/-- The five versions of the missing-history case. -/
inductive Miss where
  -- The shared first version.
  | g
  -- B's version that A never receives.
  | w2
  -- B's next version, on `w2`.
  | w3
  -- A's merge over `g` and `w3`, with `w3`'s members.
  | m
  -- B's version after `w3`.
  | w4
  deriving DecidableEq

/-- `a` is a strict ancestor of `b`. -/
def missBelow : Miss → Miss → Bool
  -- The start is below everything after it.
  | .g, .w2 => true
  | .g, .w3 => true
  | .g, .m => true
  | .g, .w4 => true
  -- `w2` is below everything B and A wrote after it.
  | .w2, .w3 => true
  | .w2, .m => true
  | .w2, .w4 => true
  -- `w3` is below the merge and B's next version.
  | .w3, .m => true
  | .w3, .w4 => true
  -- Nothing else.
  | _, _ => false

/-- The missing-history case; `mWins` gives `m` the greater CID. -/
def missDag (mWins : Bool) : Dag Miss where
  -- Below or equal.
  le := fun a b => decide (a = b) || missBelow a b
  le_refl := by intro a; cases a <;> decide
  le_trans := by intro a b c; cases a <;> cases b <;> cases c <;> decide
  -- Heights 1, 2, 3, 4, 4: `m` and `w4` tie.
  prio := fun a => match a with | .g => 1 | .w2 => 2 | .w3 => 3 | .m => 4 | .w4 => 4
  rises := by intro a b; cases a <;> cases b <;> decide
  -- Distinct one-byte CIDs; `m`'s is 9 or 4, either side of `w4`'s 5.
  cid := fun a => match a with
    | .g => [1] | .w2 => [2] | .w3 => [3] | .w4 => [5] | .m => if mWins then [9] else [4]
  cid_inj := by intro a b; cases mWins <;> cases a <;> cases b <;> simp
  -- Each version's listed parents: the merge lists `w3` and `g`.
  parents := fun a => match a with
    | .g => [] | .w2 => [.g] | .w3 => [.w2] | .m => [.w3, .g] | .w4 => [.w3]
  parent_below := by intro v p; cases v <;> cases p <;> decide
  -- The merge has `w3`'s members; every other version its own.
  root := fun a => match a with | .g => 0 | .w2 => 2 | .w3 => 3 | .m => 3 | .w4 => 4
  -- One view definition.
  view := fun _ => 0

/-- **The merge is covered when B's version wins** (GREEN): `m`'s parents are `w3`, the
    matching version itself, and `g`, below it, so with heads `m` and `w4` only `w4` is
    left. -/
theorem missing_merge_covered :
    dropCovered (coveredGuarded (missDag false) [.g, .w2, .w3, .m, .w4] [.m, .w4])
      [.m, .w4] = [.w4] := by
  -- Computed on the concrete history.
  decide

/-- **The beats guard keeps it when it wins** (GREEN): with `m`'s CID the greater, `m` is
    the head served, and the guard keeps both heads rather than remove the served one,
    which the rule without the guard would do (`Red_CoverNoBeats`). -/
theorem missing_merge_winner_kept :
    dropCovered (coveredGuarded (missDag true) [.g, .w2, .w3, .m, .w4] [.m, .w4])
      [.m, .w4] = [.m, .w4] := by
  -- Computed on the concrete history.
  decide

end ViewCoveredHeads
