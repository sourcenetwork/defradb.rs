import ViewHeadChoice

/-!
# A group's head set across nodes: arrival order does not matter

The story. A view's input group has a history of versions, a little DAG: each
version lists the versions it follows as its parents, and its priority is its
height in that history. Versions reach a node in any order: its own writes,
pushes, pulls, and late pushes from a lagging peer. The node keeps the group's
current heads in its group head key, and serves the view items of one head,
chosen by stage 1's head-choice rule (`ViewHeadChoice`).

Who acts: one node, receiving versions of one group one at a time. What can
happen: the same versions arrive in any order, some of them twice, and a
version can arrive after a version that descends from it. What must never
happen: two nodes that received the same versions serve a different head, or
disagree on whether the group is split.

Two ways to update the head set are modelled:

* the design (#3647, "Equivalent group versions" and "Replication"): a version
  that is in some head's past, or is a head, changes nothing, and a new head
  removes every head in its past (`addExact`). The node decides "is in the
  past of" by walking back through headers. Before admitting a version it
  fetches the headers missing on that walk (headers only, down to the lower
  priority), so its ancestry test is exact on the headers it needs. That is a
  hypothesis here: the node's test is the history's own `le`
  (`run_with_exact`); with a test that misses a link, a stale head stays
  (`inexact_ancestry_stale`);
* the literal rule: a new version removes the parents it lists and becomes a
  head itself (`addLit`), kept to show what goes wrong without the walk.

We prove:

* the design keeps exactly the newest received versions (`run_exact_heads`),
  so the head set itself, and the split flag, depend only on which versions
  arrived (`exact_heads_order_free`, `exact_split_order_free`): heads form a
  join-semilattice of antichains;
* even the literal rule keeps every newest received version as a head and
  holds only received versions (`run_lit_sandwich`), so the served head is
  the best received version whatever the order (`served_is_best`,
  `served_order_free`), because a descendant always beats its ancestor on
  priority;
* with the literal rule the head set, and so the split flag, can depend on
  arrival order (`lit_order_matters`): a version arriving after its own child
  stays as a stale head. It never changes the served head, only the split
  count and the parents of the node's next write;
* a group whose heads are all equivalent (equal member root and view
  definition) is not split (`all_equiv_not_split`).

The Rust this models. Existing: the head set operand
`crates/engine/storage/src/backends/regolith/merge/head_set.rs` (`fold`).
Planned: admission of a received group version, the walk with its header
fetch, and the comparison with the group head key in `db::view::group::heads`
(planned `admit_group_version`), and the split flag of `h/vs/` in
`db::view::group::split` (planned `split_count`).
-/

namespace ViewGroupMerge

-- Some lemmas below do not compare versions; that is fine.
set_option linter.unusedSectionVars false

open ViewHeadChoice

/-! ## A group's version history -/

/-- The history of one group's versions, as fixed by their header blocks.
    Every field is a fact a header carries or follows from, never something a
    node decides; the proof fields say what the headers guarantee. -/
structure Dag (V : Type) where
  -- `le a b`: version `a` is `b` or in `b`'s past (an ancestor of `b`).
  le : V → V → Bool
  -- Every version is in its own "past or itself".
  le_refl : ∀ a, le a a = true
  -- The past of the past is the past.
  le_trans : ∀ a b c, le a b = true → le b c = true → le a c = true
  -- A version's priority: its height in the group's history.
  prio : V → Nat
  -- A strict ancestor is strictly lower: priority is one more than the highest parent.
  rises : ∀ a b, le a b = true → a ≠ b → prio a < prio b
  -- A version's CID as binary bytes.
  cid : V → Bytes
  -- Different versions have different CIDs.
  cid_inj : ∀ a b, cid a = cid b → a = b
  -- The parents a version's header lists.
  parents : V → List V
  -- Each listed parent is a strict ancestor.
  parent_below : ∀ v p, p ∈ parents v → le p v = true ∧ p ≠ v
  -- Its member tree root's CID, abstracted to a number.
  root : V → Nat
  -- Its view definition's CID, abstracted to a number.
  view : V → Nat

variable {V : Type} [DecidableEq V] (G : Dag V)

/-- The head-choice key of a version: its priority and its CID. -/
def Dag.head (v : V) : Head := ⟨G.prio v, G.cid v⟩

/-- Two versions with the same head-choice key are the same version. -/
theorem head_inj (a b : V) (h : G.head a = G.head b) : a = b := by
  -- Equal keys have equal CIDs, and CIDs name versions.
  apply G.cid_inj
  -- Read the CID out of both keys.
  have := congrArg Head.cid h
  exact this

/-- Being in each other's past makes two versions the same one. -/
theorem le_antisymm (a b : V) (h1 : G.le a b = true) (h2 : G.le b a = true) : a = b := by
  -- If they differed, each would be strictly lower than the other.
  by_cases e : a = b
  · exact e
  · have l1 := G.rises a b h1 e
    have l2 := G.rises b a h2 (fun h => e h.symm)
    omega

/-- A descendant always beats its strict ancestor in head choice: its
    priority is higher. -/
theorem desc_beats (a b : V) (h : G.le a b = true) (ne : a ≠ b) :
    beats (G.head b) (G.head a) = true := by
  -- The descendant's priority is strictly higher, which wins outright.
  simp [beats, Dag.head, G.rises a b h ne]

/-- A version is at least as good as each of its ancestors in head choice. -/
theorem desc_wins (a b : V) (h : G.le a b = true) : wins (G.head b) (G.head a) := by
  -- The same version, or a strict descendant that beats it.
  by_cases e : a = b
  · exact Or.inl (by rw [e])
  · exact Or.inr (desc_beats G a b h e)

/-! ## The newest received versions -/

/-- `IsMax R m`: `m` was received and nothing received descends from it. -/
def IsMax (R : List V) (m : V) : Prop := m ∈ R ∧ ∀ x ∈ R, G.le m x = true → x = m

/-- Keep the version of higher priority. -/
def higher (a b : V) : V := if G.prio a < G.prio b then b else a

/-- Folding `higher` gives the start or a listed version, of priority at least
    that of the start and of every listed version. -/
theorem foldl_higher : ∀ (l : List V) (acc : V),
    (l.foldl (higher G) acc = acc ∨ l.foldl (higher G) acc ∈ l) ∧
    G.prio acc ≤ G.prio (l.foldl (higher G) acc) ∧
    ∀ x ∈ l, G.prio x ≤ G.prio (l.foldl (higher G) acc)
  -- Nothing to fold: the start itself.
  | [], acc => ⟨Or.inl rfl, Nat.le_refl _, by intro x hx; cases hx⟩
  -- One more version: fold the rest from the higher of the two.
  | x :: t, acc => by
    -- What induction gives from the kept version.
    obtain ⟨hm, hp, hall⟩ := foldl_higher t (higher G acc x)
    -- Unfold one step of the fold.
    simp only [List.foldl]
    -- The kept version's priority is at least both of the two compared.
    have k1 : G.prio acc ≤ G.prio (higher G acc x) := by
      unfold higher; split <;> omega
    have k2 : G.prio x ≤ G.prio (higher G acc x) := by
      unfold higher; split <;> omega
    refine ⟨?_, by omega, ?_⟩
    · -- The result is `acc`, `x`, or one of the rest.
      rcases hm with hm | hm
      · -- The kept version is `x` or `acc`, depending on their priorities.
        by_cases lt : G.prio acc < G.prio x
        · have kx : higher G acc x = x := by simp [higher, lt]
          rw [kx] at hm ⊢
          exact Or.inr (by rw [hm]; simp)
        · have ka : higher G acc x = acc := by simp [higher, lt]
          rw [ka] at hm ⊢
          exact Or.inl hm
      · exact Or.inr (List.mem_cons.mpr (Or.inr hm))
    · -- `x` through the kept version; the rest by induction.
      intro y hy
      rcases List.mem_cons.mp hy with e | e
      · rw [e]; omega
      · exact hall y e

/-- Every received version has a newest received version at or above it. -/
theorem exists_max_above (R : List V) (k : V) (hk : k ∈ R) :
    ∃ m, IsMax G R m ∧ G.le k m = true := by
  -- Look at the received versions at or above `k`; `k` itself is one.
  have kin : k ∈ R.filter (fun x => G.le k x) := List.mem_filter.mpr ⟨hk, G.le_refl k⟩
  -- So that list is not empty.
  cases hF : R.filter (fun x => G.le k x) with
  | nil => rw [hF] at kin; cases kin
  | cons f fs =>
    -- Take the one of highest priority.
    obtain ⟨hm, _, hall⟩ := foldl_higher G fs f
    -- It is one of them: received, and at or above `k`.
    have mF : fs.foldl (higher G) f ∈ R.filter (fun x => G.le k x) := by
      rw [hF]
      rcases hm with e | e
      · rw [e]; simp
      · exact List.mem_cons.mpr (Or.inr e)
    obtain ⟨mR, km⟩ := List.mem_filter.mp mF
    refine ⟨_, ⟨mR, ?_⟩, km⟩
    -- Nothing received is strictly above it: that would be above `k` with higher priority.
    intro x xR mx
    have xF : x ∈ R.filter (fun x => G.le k x) :=
      List.mem_filter.mpr ⟨xR, G.le_trans _ _ _ km mx⟩
    rw [hF] at xF
    -- `x`'s priority is at most the maximum's.
    have px : G.prio x ≤ G.prio (fs.foldl (higher G) f) := by
      rcases List.mem_cons.mp xF with e | e
      · rw [e]; exact (foldl_higher G fs f).2.1
      · exact hall x e
    -- A strict descendant would be strictly higher.
    by_cases e : fs.foldl (higher G) f = x
    · exact e.symm
    · have := G.rises _ _ mx e
      omega

/-! ## The two head-set updates -/

/-- The literal rule: drop the parents the new version lists, then add it. -/
def addLit (v : V) (H : List V) : List V :=
  -- Keep each head the new version does not list as a parent, and add the new one.
  v :: H.filter (fun h => decide (h ∉ G.parents v))

/-- Admission with an ancestry test `anc`: a version in a head's past (or a
    head) changes nothing; otherwise it replaces every head in its own past. -/
def addWith (anc : V → V → Bool) (v : V) (H : List V) : List V :=
  -- Is the new version in some head's past (or a head itself)?
  if H.any (fun h => anc v h) then H
  -- If not, keep the heads not in its past, and add it.
  else v :: H.filter (fun h => !anc h v)

/-- The design: admission with the history's exact ancestry, which the node
    has once it fetched the headers missing on its walk. -/
def addExact (v : V) (H : List V) : List V := addWith G.le v H

/-- What a node holds for one group: the versions it received, and its heads. -/
structure State (V : Type) where
  -- Every version received, admitted, and kept.
  held : List V
  -- The group head key.
  heads : List V

/-- Receive one version. A held header is never new (the existence check), so
    a repeat changes nothing; a new one is held and updates the heads. -/
def receive (add : V → List V → List V) (s : State V) (v : V) : State V :=
  -- Already held: ignored.
  if v ∈ s.held then s
  -- New: held from now on, and the head set is updated.
  else ⟨v :: s.held, add v s.heads⟩

/-- Receive a list of versions, in order, starting with nothing. -/
def run (add : V → List V → List V) (arr : List V) : State V :=
  -- Fold `receive` over the arrivals.
  arr.foldl (receive add) ⟨[], []⟩

/-- After a run from a start, a version is held iff it was held at the start
    or arrived. -/
theorem foldl_held (add : V → List V → List V) : ∀ (arr : List V) (s : State V) (x : V),
    x ∈ (arr.foldl (receive add) s).held ↔ x ∈ s.held ∨ x ∈ arr
  -- No arrivals: only the start.
  | [], s, x => by simp
  -- One more arrival: it is held after its step, then induction.
  | v :: t, s, x => by
    simp only [List.foldl]
    rw [foldl_held add t]
    unfold receive
    by_cases hv : v ∈ s.held
    · -- A repeat: `v` was already held.
      rw [if_pos hv]
      constructor
      · rintro (h | h)
        · exact Or.inl h
        · exact Or.inr (List.mem_cons.mpr (Or.inr h))
      · rintro (h | h)
        · exact Or.inl h
        · rcases List.mem_cons.mp h with e | e
          · exact Or.inl (e ▸ hv)
          · exact Or.inr e
    · -- New: `v` joins the held versions.
      rw [if_neg hv]
      simp only [List.mem_cons]
      constructor
      · rintro ((h | h) | h)
        · exact Or.inr (Or.inl h)
        · exact Or.inl h
        · exact Or.inr (Or.inr h)
      · rintro (h | (h | h))
        · exact Or.inl (Or.inr h)
        · exact Or.inl (Or.inl h)
        · exact Or.inr h

/-- After a run, a version is held iff it arrived. -/
theorem run_held (add : V → List V → List V) (arr : List V) (x : V) :
    x ∈ (run add arr).held ↔ x ∈ arr := by
  -- The start holds nothing.
  unfold run
  rw [foldl_held]
  simp

/-! ## The literal rule keeps the newest versions -/

/-- `Sandwich R H`: every newest received version is a head, and every head
    was received. Stale heads in between are allowed. -/
def Sandwich (R H : List V) : Prop :=
  (∀ m, IsMax G R m → m ∈ H) ∧ ∀ h ∈ H, h ∈ R

/-- One literal step keeps the sandwich. -/
theorem lit_step (s : State V) (v : V) (inv : Sandwich G s.held s.heads) :
    Sandwich G (receive (addLit G) s v).held (receive (addLit G) s v).heads := by
  -- Name the two halves of the invariant.
  obtain ⟨maxIn, sub⟩ := inv
  unfold receive
  by_cases hv : v ∈ s.held
  · -- A repeat changes nothing.
    rw [if_pos hv]
    exact ⟨maxIn, sub⟩
  · rw [if_neg hv]
    refine ⟨?_, ?_⟩
    · -- A newest version after the step is the new one, or was newest before
      -- and is not one of its parents.
      intro m ⟨mR, mtop⟩
      simp only [addLit, List.mem_cons, List.mem_filter]
      by_cases e : m = v
      · exact Or.inl e
      · right
        rcases List.mem_cons.mp mR with e2 | mR
        · exact absurd e2 e
        refine ⟨maxIn m ⟨mR, fun x xR hx => mtop x (List.mem_cons.mpr (Or.inr xR)) hx⟩, ?_⟩
        -- A listed parent is in `v`'s past, and `v` was received after it.
        simp only [decide_eq_true_eq]
        intro mp
        have := mtop v (List.mem_cons.mpr (Or.inl rfl)) (G.parent_below v m mp).1
        exact e this.symm
    · -- Every head is the new version or an old head, which was received.
      intro h hh
      simp only [addLit, List.mem_cons, List.mem_filter] at hh
      rcases hh with e | ⟨hH, _⟩
      · exact List.mem_cons.mpr (Or.inl e)
      · exact List.mem_cons.mpr (Or.inr (sub h hH))

/-- The literal rule keeps the sandwich from any start that has it. -/
theorem foldl_lit_sandwich : ∀ (arr : List V) (s : State V),
    Sandwich G s.held s.heads →
    Sandwich G (arr.foldl (receive (addLit G)) s).held (arr.foldl (receive (addLit G)) s).heads
  -- No arrivals: the start.
  | [], _, h => h
  -- One step, then induction.
  | v :: t, s, h => foldl_lit_sandwich t _ (lit_step G s v h)

/-- **Literal rule:** whatever the arrival order, every newest received version
    is a head and every head was received. -/
theorem run_lit_sandwich (arr : List V) :
    Sandwich G (run (addLit G) arr).held (run (addLit G) arr).heads := by
  -- The empty start has the sandwich: nothing is received.
  apply foldl_lit_sandwich
  refine ⟨fun m hm => ?_, fun h hh => ?_⟩
  · exact absurd hm.1 (by simp)
  · exact absurd hh (by simp)

/-! ## The served head is the best received version -/

/-- The head a node serves: stage 1's choice over its heads. -/
def served (H : List V) : Option Head := choose (H.map G.head)

/-- **Served head.** With the sandwich, the served head is a received version
    that is at least as good as every received version. -/
theorem served_is_best (R H : List V) (inv : Sandwich G R H) (ne : R ≠ []) :
    ∃ w ∈ R, served G H = some (G.head w) ∧ ∀ k ∈ R, wins (G.head w) (G.head k) := by
  -- Some version was received, so some newest one is a head.
  obtain ⟨k0, k0R⟩ : ∃ k, k ∈ R := by
    cases R with
    | nil => exact absurd rfl ne
    | cons x t => exact ⟨x, by simp⟩
  obtain ⟨m0, hm0, _⟩ := exists_max_above G R k0 k0R
  have m0H := inv.1 m0 hm0
  -- So the mapped head list is not empty, and the choice is some head.
  cases hc : choose (H.map G.head) with
  | none =>
    cases hH : H.map G.head with
    | nil =>
      have : G.head m0 ∈ H.map G.head := List.mem_map_of_mem _ m0H
      rw [hH] at this; cases this
    | cons y t => rw [hH] at hc; simp [choose] at hc
  | some x =>
    -- The choice is the key of one of the heads.
    have xm := choose_mem _ x hc
    obtain ⟨w, wH, wx⟩ := List.mem_map.mp xm
    refine ⟨w, inv.2 w wH, by rw [served, hc, wx], ?_⟩
    -- Each received version is below a newest one, a head the choice beats.
    intro k kR
    obtain ⟨m, hm, km⟩ := exists_max_above G R k kR
    have mH := inv.1 m hm
    have wm : wins x (G.head m) := choose_wins _ x hc _ (List.mem_map_of_mem _ mH)
    exact wx ▸ wins_trans _ _ _ wm (desc_wins G k m km)

/-- **Arrival order does not change the served head.** Two head sets that each
    sandwich the same received versions serve the same head. -/
theorem served_order_free (R₁ H₁ R₂ H₂ : List V)
    (i₁ : Sandwich G R₁ H₁) (i₂ : Sandwich G R₂ H₂) (same : ∀ x, x ∈ R₁ ↔ x ∈ R₂) :
    served G H₁ = served G H₂ := by
  -- Nothing received: neither node has a head.
  cases R₁ with
  | nil =>
    have e₁ : H₁ = [] := by
      cases H₁ with
      | nil => rfl
      | cons h t => exact absurd (i₁.2 h (by simp)) (by simp)
    have e₂ : H₂ = [] := by
      cases H₂ with
      | nil => rfl
      | cons h t => exact absurd ((same h).mpr (i₂.2 h (by simp))) (by simp)
    rw [e₁, e₂]
  | cons r t =>
    -- Both choose a best received version; the best one is unique.
    have ne₂ : R₂ ≠ [] := by
      intro e; have := (same r).mp (by simp); rw [e] at this; cases this
    obtain ⟨w₁, w₁R, s₁, b₁⟩ := served_is_best G _ H₁ i₁ (by simp)
    obtain ⟨w₂, w₂R, s₂, b₂⟩ := served_is_best G R₂ H₂ i₂ ne₂
    rw [s₁, s₂]
    -- Both keys are in the received keys and beat every received key.
    have u := best_unique ((r :: t).map G.head) (G.head w₁) (G.head w₂)
      (List.mem_map_of_mem _ w₁R) (List.mem_map_of_mem _ ((same w₂).mpr w₂R))
      (by intro k hk; obtain ⟨y, yR, rfl⟩ := List.mem_map.mp hk; exact b₁ y yR)
      (by intro k hk; obtain ⟨y, yR, rfl⟩ := List.mem_map.mp hk; exact b₂ y ((same y).mp yR))
    rw [u]

/-- The literal rule serves the same head for any two orders of the same arrivals. -/
theorem lit_served_order_free (a₁ a₂ : List V) (same : ∀ x, x ∈ a₁ ↔ x ∈ a₂) :
    served G (run (addLit G) a₁).heads = served G (run (addLit G) a₂).heads :=
  -- Both runs sandwich their held versions, which are the same.
  served_order_free G _ _ _ _ (run_lit_sandwich G a₁) (run_lit_sandwich G a₂)
    (fun x => by rw [run_held, run_held]; exact same x)

/-! ## The exact rule keeps exactly the newest versions -/

/-- `Exact R H`: the heads are exactly the newest received versions. -/
def Exact (R H : List V) : Prop := ∀ x, x ∈ H ↔ IsMax G R x

/-- One exact step keeps the heads exactly the newest versions. -/
theorem exact_step (s : State V) (v : V) (inv : Exact G s.held s.heads) :
    Exact G (receive (addExact G) s v).held (receive (addExact G) s v).heads := by
  unfold receive
  by_cases hv : v ∈ s.held
  · -- A repeat changes nothing.
    rw [if_pos hv]; exact inv
  · rw [if_neg hv]
    -- Being newest among the held versions plus `v`, spelled out.
    intro x
    unfold addExact addWith
    by_cases ha : s.heads.any (fun h => G.le v h) = true
    · -- `v` is in some head's past: the heads stay.
      rw [if_pos ha]
      obtain ⟨h, hH, vh⟩ := List.any_eq_true.mp ha
      have hmax := (inv h).mp hH
      constructor
      · -- A head stays newest: `v` is not above it unless it is `v`, which is not held.
        intro xH
        obtain ⟨xR, xtop⟩ := (inv x).mp xH
        refine ⟨List.mem_cons.mpr (Or.inr xR), fun y yR xy => ?_⟩
        rcases List.mem_cons.mp yR with e | yR
        · -- `x ≤ v ≤ h`, and `h` is newest, so `x = h`, then `v = x`.
          subst e
          have xh := G.le_trans _ _ _ xy vh
          have hx : h = x := xtop h hmax.1 xh
          subst hx
          exact le_antisymm G _ _ vh xy
        · exact xtop y yR xy
      · -- A newest version is not `v` (it is below `h`, which was held), so it was a head.
        intro ⟨xR, xtop⟩
        rcases List.mem_cons.mp xR with e | xR
        · subst e
          have := xtop h (List.mem_cons.mpr (Or.inr hmax.1)) vh
          subst this
          exact absurd hmax.1 hv
        · exact (inv x).mpr ⟨xR, fun y yR xy => xtop y (List.mem_cons.mpr (Or.inr yR)) xy⟩
    · -- `v` is in no head's past: it becomes a head and replaces those below it.
      rw [if_neg ha]
      have noh : ∀ h ∈ s.heads, G.le v h = false := by
        intro h hH
        cases e : G.le v h
        · rfl
        · exact absurd (List.any_eq_true.mpr ⟨h, hH, e⟩) ha
      simp only [List.mem_cons, List.mem_filter, Bool.not_eq_true']
      constructor
      · rintro (e | ⟨xH, xv⟩)
        · -- `v` is newest: anything held above it is below a head above `v`.
          subst e
          refine ⟨List.mem_cons.mpr (Or.inl rfl), fun y yR xy => ?_⟩
          rcases List.mem_cons.mp yR with e | yR
          · exact e
          · obtain ⟨m, hm, ym⟩ := exists_max_above G s.held y yR
            have := noh m ((inv m).mpr hm)
            rw [G.le_trans _ _ _ xy ym] at this
            cases this
        · -- An old head not below `v` stays newest.
          obtain ⟨xR, xtop⟩ := (inv x).mp xH
          refine ⟨List.mem_cons.mpr (Or.inr xR), fun y yR xy => ?_⟩
          rcases List.mem_cons.mp yR with e | yR
          · subst e; rw [xy] at xv; cases xv
          · exact xtop y yR xy
      · intro ⟨xR, xtop⟩
        rcases List.mem_cons.mp xR with e | xR
        · exact Or.inl e
        · right
          refine ⟨(inv x).mpr ⟨xR, fun y yR xy => xtop y (List.mem_cons.mpr (Or.inr yR)) xy⟩, ?_⟩
          -- If `x` were below `v`, it would be `v`, which was not held.
          cases e : G.le x v
          · rfl
          · have := xtop v (List.mem_cons.mpr (Or.inl rfl)) e
            subst this
            exact absurd xR hv

/-- The exact rule keeps exactness from any start that has it. -/
theorem foldl_exact : ∀ (arr : List V) (s : State V),
    Exact G s.held s.heads →
    Exact G (arr.foldl (receive (addExact G)) s).held (arr.foldl (receive (addExact G)) s).heads
  -- No arrivals: the start.
  | [], _, h => h
  -- One step, then induction.
  | v :: t, s, h => foldl_exact t _ (exact_step G s v h)

/-- **Exact rule:** after any arrivals, the heads are exactly the newest
    received versions. -/
theorem run_exact_heads (arr : List V) :
    Exact G (run (addExact G) arr).held (run (addExact G) arr).heads := by
  -- The empty start: no heads, nothing newest.
  apply foldl_exact
  intro x
  constructor
  · intro h; cases h
  · intro h; cases h.1

/-- Being newest depends only on which versions were received. -/
theorem isMax_same (R₁ R₂ : List V) (same : ∀ x, x ∈ R₁ ↔ x ∈ R₂) (m : V) :
    IsMax G R₁ m ↔ IsMax G R₂ m := by
  -- Rewrite each membership with the other.
  unfold IsMax
  constructor
  · intro ⟨h1, h2⟩; exact ⟨(same m).mp h1, fun x hx => h2 x ((same x).mpr hx)⟩
  · intro ⟨h1, h2⟩; exact ⟨(same m).mpr h1, fun x hx => h2 x ((same x).mp hx)⟩

/-- **The exact head set depends only on what arrived**, never on the order:
    two orders of the same arrivals give the same heads. -/
theorem exact_heads_order_free (a₁ a₂ : List V) (same : ∀ x, x ∈ a₁ ↔ x ∈ a₂) (x : V) :
    x ∈ (run (addExact G) a₁).heads ↔ x ∈ (run (addExact G) a₂).heads := by
  -- Both are the newest of the same received versions.
  rw [run_exact_heads G a₁ x, run_exact_heads G a₂ x]
  exact isMax_same G _ _ (fun y => by rw [run_held, run_held]; exact same y) x

/-- The exact rule's heads also sandwich, so it serves the best version too. -/
theorem exact_sandwich (R H : List V) (h : Exact G R H) : Sandwich G R H :=
  -- Newest versions are heads, and heads are newest, hence received.
  ⟨fun m hm => (h m).mpr hm, fun x hx => ((h x).mp hx).1⟩

/-! ## Split and equivalent heads -/

/-- Two heads are equivalent: equal member tree roots and view definitions. -/
def Equiv (a b : V) : Prop := G.root a = G.root b ∧ G.view a = G.view b

/-- A group is split when some two of its heads differ in member root. -/
def isSplit (H : List V) : Bool := H.any (fun a => H.any (fun b => G.root a != G.root b))

/-- The split flag depends only on which heads are in the set. -/
theorem isSplit_same (H₁ H₂ : List V) (same : ∀ x, x ∈ H₁ ↔ x ∈ H₂) :
    isSplit G H₁ = isSplit G H₂ := by
  -- Compare the two flags as booleans through "there are two heads that differ".
  have key : ∀ H : List V, isSplit G H = true ↔ ∃ a ∈ H, ∃ b ∈ H, G.root a ≠ G.root b := by
    intro H; simp [isSplit, List.any_eq_true]
  cases h₁ : isSplit G H₁ <;> cases h₂ : isSplit G H₂ <;> try rfl
  · obtain ⟨a, aH, b, bH, ne⟩ := (key H₂).mp h₂
    have := (key H₁).mpr ⟨a, (same a).mpr aH, b, (same b).mpr bH, ne⟩
    rw [h₁] at this; cases this
  · obtain ⟨a, aH, b, bH, ne⟩ := (key H₁).mp h₁
    have := (key H₂).mpr ⟨a, (same a).mp aH, b, (same b).mp bH, ne⟩
    rw [h₂] at this; cases this

/-- **Split is order-free under the exact rule.** Two orders of the same
    arrivals agree on whether the group is split. -/
theorem exact_split_order_free (a₁ a₂ : List V) (same : ∀ x, x ∈ a₁ ↔ x ∈ a₂) :
    isSplit G (run (addExact G) a₁).heads = isSplit G (run (addExact G) a₂).heads :=
  -- The head sets have the same members.
  isSplit_same G _ _ (exact_heads_order_free G a₁ a₂ same)

/-- **Equivalent heads are not a split.** A group whose heads are pairwise
    equivalent is not split. -/
theorem all_equiv_not_split (H : List V) (h : ∀ a ∈ H, ∀ b ∈ H, Equiv G a b) :
    isSplit G H = false := by
  -- No two heads differ in root, so no pair makes the flag true.
  cases e : isSplit G H
  · rfl
  · simp only [isSplit, List.any_eq_true, bne_iff_ne, ne_eq] at e
    obtain ⟨a, aH, b, bH, ne⟩ := e
    exact absurd (h a aH b bH).1 ne

/-- **The hypothesis, stated.** A node whose ancestry test agrees with the
    history on every pair (it fetched the headers its walk was missing) runs
    exactly the design. -/
theorem run_with_exact (anc : V → V → Bool) (exact : ∀ a b, anc a b = G.le a b)
    (arr : List V) : run (addWith anc) arr = run (addExact G) arr := by
  -- The two tests are the same function.
  have e : anc = G.le := funext fun a => funext fun b => exact a b
  subst e
  rfl

/-! ## The literal rule's head set can depend on arrival order -/

/-- Two versions of one group: `g1`, then `g2` written on it. -/
inductive Two where
  | g1
  | g2
  deriving DecidableEq

/-- The history `g1 → g2`, with different member roots. -/
def twoDag : Dag Two where
  -- `g1` is in `g2`'s past; each is in its own.
  le := fun a b => match a, b with
    | .g1, _ => true
    | .g2, .g2 => true
    | .g2, .g1 => false
  le_refl := by intro a; cases a <;> rfl
  le_trans := by intro a b c; cases a <;> cases b <;> cases c <;> decide
  -- Heights 1 and 2.
  prio := fun a => match a with | .g1 => 1 | .g2 => 2
  rises := by intro a b; cases a <;> cases b <;> decide
  -- Distinct one-byte CIDs.
  cid := fun a => match a with | .g1 => [1] | .g2 => [2]
  cid_inj := by intro a b; cases a <;> cases b <;> simp
  -- `g2` lists `g1` as its parent.
  parents := fun a => match a with | .g1 => [] | .g2 => [.g1]
  parent_below := by intro v p; cases v <;> cases p <;> simp
  -- Member roots 1 and 2: the group's inputs changed.
  root := fun a => match a with | .g1 => 1 | .g2 => 2
  -- One view definition.
  view := fun _ => 0

/-- **Counterexample to the literal rule as a set.** In order, `g2` replaces
    `g1`: one head, not split. If `g1` arrives late (a lagging peer's push),
    it stays a head beside its own child: two heads, counted as a split. The
    exact rule, and the served head, agree in both orders. -/
theorem lit_order_matters :
    (run (addLit twoDag) [.g1, .g2]).heads = [.g2] ∧
    (run (addLit twoDag) [.g2, .g1]).heads = [.g1, .g2] ∧
    isSplit twoDag (run (addLit twoDag) [.g1, .g2]).heads = false ∧
    isSplit twoDag (run (addLit twoDag) [.g2, .g1]).heads = true ∧
    (run (addExact twoDag) [.g2, .g1]).heads = [.g2] := by
  -- Every part is computed on the concrete history.
  decide

/-- **Counterexample to inexact ancestry.** A node whose walk cannot see that
    `g1` is below `g2` (a missing header it did not fetch) keeps the late `g1`
    as a second head, and counts a split. -/
theorem inexact_ancestry_stale :
    (run (addWith (fun a b => decide (a = b))) [Two.g2, .g1]).heads = [.g1, .g2] ∧
    isSplit twoDag (run (addWith (fun a b => decide (a = b))) [Two.g2, .g1]).heads = true := by
  -- Computed on the concrete history.
  decide

end ViewGroupMerge
