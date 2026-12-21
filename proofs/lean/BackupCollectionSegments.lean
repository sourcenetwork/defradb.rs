/-!
# BackupCollectionSegments: checkpoints and segments of a collection's history

The story, in plain words. A `@branchable` collection keeps its own history
as a DAG of collection blocks. Every block has a priority strictly higher than
the priorities of the blocks it names as heads. An export cannot hold that
whole history for a long-lived collection, so the first walk reads the history
from its highest-priority heads down to its oldest blocks and saves a
checkpoint every so often: the priority of the next block to read and the
frontier of blocks held at that moment. The write then rebuilds each segment
from its checkpoint, takes the segments from the oldest up, and writes each
segment oldest first.

Who acts: the first walk (`plan_collection`), which reads blocks highest
priority first and records checkpoints; the write (`write_collections` and
`segment`), which walks each checkpoint's frontier down to the next
checkpoint's top and emits the segments from the last checkpoint to the first.

What must never happen: a block of the collection's history is left out of
the backup; a block is written twice; a checkpoint's frontier fails to reach a
remaining block of its segment; a segment emits a block at or below its
floor; or a block is emitted before one of its heads.

What is promised:
- a head has a strictly lower key (priority, then block number) than the
  block naming it (`head_ltKey`), and the key is a strict total order
  (`ltKey_trans`, `ltKey_irrefl`, `ltKey_or`);
- one walk step — pop the largest-key held block and hold the heads it names —
  keeps every walk invariant (`step_inv`); a walk that stops with an empty
  frontier has popped every reachable block once, highest key first
  (`run_stop_exists`, `final_order`);
- a checkpoint taken from a walk whose popped blocks all sit above its top is
  good: its frontier reaches exactly the reachable blocks at or below the top
  (`checkpoint_good_of_walk`, `reachable_iff_checkpoint`);
- a segment walk from a good checkpoint's frontier, with the next checkpoint's
  top as its floor, stops (`seg_run_stop_exists`) and emits exactly the
  checkpoint's band — reachable blocks at or below its top and above the floor
  — oldest first, each once (`segment_emits_band`, `segment_walk_emits_band`);
- bands whose tops fall partition the reachable blocks: emitting the segments
  from the lowest band up, each oldest first, rises in the key order and holds
  every reachable block once (`Bands.cross`, `Bands.emit_asc`, `Bands.emit_exact`).

Assumed, not modelled: the node holds every block the walk reads (a missing
block refuses the export before planning), a block a peer sent with a head
whose priority is not below it takes the links-first walk instead, the
frontier is a set (a block reached twice is held once), and a block's heads
are distinct. Block numbers stand for CIDs and only break ties between blocks
of one priority; this proof does not depend on a particular tie order. Yields,
the output gate, signatures and the purged-history records are not part of
this data structure.

Rust anchors: `crates/database/db/src/backup/car_export/dag.rs`:
`Frontier::{hold, top, pop, expand}`, `segment_blocks`, `plan_collection`,
`segment`; `crates/database/db/src/backup/car_export/run.rs`:
`write_collections`. `Graph` is the collection history's blocks and their
heads; `ltKey` is the `(priority, CID)` key of `Frontier`; `State` is a
walk's frontier and popped blocks; `Step` is one `Frontier::pop` followed by
`Frontier::expand`; `Checkpoint` is `dag::Checkpoint`; `SegRun` is the loop of
`segment` down to a floor; `Bands` is the checkpoints and the segments the
write emits.
-/

namespace BackupCollectionSegments

/-! ## 1. The history graph and its key order -/

/-- The history of a `@branchable` collection: the heads each block names
and its priority. A head always has a strictly lower priority than the block
that names it. -/
structure Graph where
  heads : Nat → List Nat
  prio : Nat → Nat
  headsNodup : ∀ a, (heads a).Nodup
  lowers : ∀ {a c : Nat}, c ∈ heads a → prio c < prio a

/-- The frontier's key order: by priority, then by block number. Distinct
blocks never share a key. -/
def ltKey (g : Graph) (a b : Nat) : Prop :=
  g.prio a < g.prio b ∨ (g.prio a = g.prio b ∧ a < b)

theorem ltKey_prio_le (g : Graph) {a b : Nat} (h : ltKey g a b) :
    g.prio a ≤ g.prio b := by
  rcases h with hlt | ⟨heq, _⟩
  · exact Nat.le_of_lt hlt
  · exact Nat.le_of_eq heq

theorem prio_lt_ltKey (g : Graph) {a b : Nat} (h : g.prio a < g.prio b) :
    ltKey g a b := Or.inl h

theorem ltKey_trans (g : Graph) {a b c : Nat} (h1 : ltKey g a b)
    (h2 : ltKey g b c) : ltKey g a c := by
  rcases h1 with h1 | ⟨h1p, h1i⟩ <;> rcases h2 with h2 | ⟨h2p, h2i⟩
  · exact Or.inl (Nat.lt_trans h1 h2)
  · exact Or.inl (by omega)
  · exact Or.inl (by omega)
  · exact Or.inr ⟨by omega, Nat.lt_trans h1i h2i⟩

theorem ltKey_irrefl (g : Graph) (a : Nat) : ¬ ltKey g a a := by
  intro h
  rcases h with h | ⟨_, h⟩ <;> omega

theorem ltKey_asymm (g : Graph) {a b : Nat} (h : ltKey g a b) :
    ¬ ltKey g b a := by
  intro g_ba
  exact ltKey_irrefl g a (ltKey_trans g h g_ba)

theorem ltKey_or (g : Graph) {a b : Nat} (hab : a ≠ b) :
    ltKey g a b ∨ ltKey g b a := by
  rcases Nat.lt_trichotomy (g.prio a) (g.prio b) with h | h | h
  · exact Or.inl (Or.inl h)
  · rcases Nat.lt_trichotomy a b with g_ab | g_ab | g_ab
    · exact Or.inl (Or.inr ⟨h, g_ab⟩)
    · omega
    · exact Or.inr (Or.inr ⟨h.symm, g_ab⟩)
  · exact Or.inr (Or.inl h)

theorem head_ltKey (g : Graph) {a c : Nat} (h : c ∈ g.heads a) :
    ltKey g c a := prio_lt_ltKey g (g.lowers h)

theorem head_ne (g : Graph) {a h : Nat} (hh : h ∈ g.heads a) : h ≠ a := by
  intro heq
  subst heq
  exact Nat.lt_irrefl _ (g.lowers hh)

/-! ## 2. Reachability -/

/-- `b` is `a`, or lies below `a` through heads. A block reaches itself. -/
inductive Reach (g : Graph) : Nat → Nat → Prop
  | refl (a : Nat) : Reach g a a
  | step {a c b : Nat} (h : c ∈ g.heads a) (r : Reach g c b) : Reach g a b

/-- `b` is reachable from some block in `roots`. -/
def Reachable (g : Graph) (roots : List Nat) (b : Nat) : Prop :=
  ∃ r, r ∈ roots ∧ Reach g r b

theorem reach_trans (g : Graph) {a b c : Nat} (h1 : Reach g a b)
    (h2 : Reach g b c) : Reach g a c := by
  induction h1 generalizing c with
  | refl _ => exact h2
  | step h _ ih => exact Reach.step h (ih h2)

theorem reach_first_head (g : Graph) {a b : Nat} (r : Reach g a b)
    (hab : a ≠ b) : ∃ h, h ∈ g.heads a ∧ Reach g h b := by
  cases r with
  | refl _ => exact absurd rfl hab
  | step h hr => exact ⟨_, h, hr⟩

theorem reach_prio_le (g : Graph) {a b : Nat} (r : Reach g a b) :
    g.prio b ≤ g.prio a := by
  induction r with
  | refl _ => exact Nat.le_refl _
  | step h _ ih => exact Nat.le_trans ih (Nat.le_of_lt (g.lowers h))

theorem reach_prio_lt (g : Graph) {a b : Nat} (r : Reach g a b)
    (hab : a ≠ b) : g.prio b < g.prio a := by
  obtain ⟨h, hh, hr⟩ := reach_first_head g r hab
  exact Nat.lt_of_le_of_lt (reach_prio_le g hr) (g.lowers hh)

theorem reach_ltKey (g : Graph) {a b : Nat} (r : Reach g a b)
    (hab : a ≠ b) : ltKey g b a := prio_lt_ltKey g (reach_prio_lt g r hab)

theorem reachable_trans (g : Graph) {roots : List Nat} {a b : Nat}
    (ha : Reachable g roots a) (rab : Reach g a b) : Reachable g roots b := by
  obtain ⟨r, hr, rra⟩ := ha
  exact ⟨r, hr, reach_trans g rra rab⟩

/-! ## 3. Descending lists and list helpers -/

/-- A list falls in the key order from left to right: an earlier block has a
later key than any block after it. -/
def Desc (g : Graph) (l : List Nat) : Prop :=
  ∀ (i j : Nat) (hi : i < l.length) (hj : j < l.length), i < j → ltKey g l[j] l[i]

theorem Desc.prio_le {g : Graph} {l : List Nat} (d : Desc g l)
    {i j : Nat} (hi : i < l.length) (hj : j < l.length) (hij : i < j) :
    g.prio l[j] ≤ g.prio l[i] :=
  ltKey_prio_le g (d i j hi hj hij)

theorem Desc.index_lt_of_prio_lt {g : Graph} {l : List Nat} (d : Desc g l)
    {i j : Nat} (hi : i < l.length) (hj : j < l.length)
    (hprio : g.prio l[j] < g.prio l[i]) : i < j := by
  rcases Nat.lt_trichotomy i j with hij | hij | hij
  · exact hij
  · subst hij
    omega
  · have hle := d.prio_le hj hi hij
    omega

theorem Desc.tail {g : Graph} {a : Nat} {l : List Nat} (d : Desc g (a :: l)) :
    Desc g l := by
  intro i j hi hj hij
  have h := d (i + 1) (j + 1) (by simp; omega) (by simp; omega) (by omega)
  simpa using h

theorem Desc.nodup {g : Graph} {l : List Nat} (d : Desc g l) : l.Nodup := by
  -- Two equal blocks at different positions would have one key earlier than
  -- the same key, impossible.
  unfold List.Nodup
  rw [List.pairwise_iff_getElem]
  intro i j hi hj hij heq
  have hk := d i j hi hj hij
  rw [heq] at hk
  exact ltKey_irrefl g l[j] hk

theorem Desc.append_single {g : Graph} {l : List Nat} {x : Nat}
    (d : Desc g l) (hx : ∀ y ∈ l, ltKey g x y) : Desc g (l ++ [x]) := by
  intro i j hi hj hij
  simp only [List.length_append, List.length_cons, List.length_nil] at hi hj
  by_cases hjl : j < l.length
  · have hil : i < l.length := by omega
    rw [List.getElem_append_left hil, List.getElem_append_left hjl]
    exact d i j hil hjl hij
  · have hjeq : j = l.length := by omega
    subst hjeq
    have hix : i < l.length := by omega
    rw [List.getElem_append_left hix, List.getElem_append_right (by omega)]
    simp only [List.length_append, Nat.sub_self, List.getElem_cons_zero]
    exact hx l[i] (List.getElem_mem hix)

theorem Desc.split_last {g : Graph} {a x : Nat} {l : List Nat}
    (d : Desc g (a :: l)) (hx : x ∈ l) : ltKey g x a := by
  obtain ⟨k, hk, rfl⟩ := List.mem_iff_getElem.mp hx
  have h := d 0 (k + 1) (by simp) (by simp; omega) (by omega)
  simpa using h

theorem Desc.asc_index {g : Graph} {l : List Nat} (d : Desc g l)
    {a b : Nat} (ha : a ∈ l) (hb : b ∈ l) (hkey : ltKey g b a) :
    -- in a descending list the earlier key sits at a later position
    ∃ (i j : Nat), i < j ∧ l[i]? = some a ∧ l[j]? = some b := by
  obtain ⟨i, hi, hia⟩ := List.mem_iff_getElem.mp ha
  obtain ⟨j, hj, hjb⟩ := List.mem_iff_getElem.mp hb
  have hkey' : ltKey g l[j] l[i] := by simpa [hjb, hia] using hkey
  have hij : i < j := by
    rcases Nat.lt_trichotomy i j with h | h | h
    · exact h
    · subst h
      exact absurd hkey' (ltKey_irrefl g l[i])
    · exfalso
      have h := d j i hj hi h
      exact ltKey_asymm g h hkey'
  refine ⟨i, j, hij, ?_, ?_⟩
  · rw [List.getElem?_eq_getElem hi, hia]
  · rw [List.getElem?_eq_getElem hj, hjb]

theorem nodup_erase (l : List Nat) (x : Nat) (h : l.Nodup) : (l.erase x).Nodup :=
  List.Nodup.erase x h

theorem nodup_filter (p : Nat → Bool) (l : List Nat) (h : l.Nodup) :
    (l.filter p).Nodup :=
  List.Sublist.nodup (List.filter_sublist l) h

theorem nodup_append {l₁ l₂ : List Nat} (h1 : l₁.Nodup) (h2 : l₂.Nodup)
    (hdisj : ∀ x, x ∈ l₁ → x ∉ l₂) : (l₁ ++ l₂).Nodup := by
  induction l₁ with
  | nil => exact h2
  | cons a as ih =>
    rw [List.nodup_cons] at h1
    have ha : a ∉ as ++ l₂ := by
      intro hmem
      rcases List.mem_append.mp hmem with hmem | hmem
      · exact h1.1 hmem
      · exact hdisj a (by simp) hmem
    refine List.nodup_cons.mpr ⟨ha, ?_⟩
    exact ih h1.2 (fun x hx => hdisj x (by simp [hx]))

theorem nodup_append_single {l : List Nat} {x : Nat} (h : l.Nodup)
    (hx : x ∉ l) : (l ++ [x]).Nodup := by
  refine nodup_append h (List.nodup_cons.mpr ⟨by simp, List.nodup_nil⟩) ?_
  intro y hy hyx
  rcases List.mem_singleton.mp hyx with rfl
  exact hx hy

theorem not_mem_erase_self_of_nodup {l : List Nat} {x : Nat} (h : l.Nodup) :
    x ∉ l.erase x := by
  induction l with
  | nil => simp
  | cons a as ih =>
    rw [List.nodup_cons] at h
    by_cases hax : a = x
    · subst hax
      rw [List.erase_cons_head]
      exact h.1
    · have hbeq : (a == x) = false := beq_false_of_ne hax
      rw [List.erase_cons_tail (by simp [hbeq])]
      simp only [List.mem_cons]
      intro hmem
      rcases hmem with rfl | hmem
      · exact hax rfl
      · exact ih h.2 hmem

theorem mem_erase_iff_of_nodup {l : List Nat} {x y : Nat} (hn : l.Nodup) :
    y ∈ l.erase x ↔ y ≠ x ∧ y ∈ l := by
  constructor
  · intro hy
    refine ⟨?_, ?_⟩
    · intro hyx
      subst hyx
      exact not_mem_erase_self_of_nodup hn hy
    · induction l with
      | nil => simp at hy
      | cons a as ih =>
        rw [List.nodup_cons] at hn
        by_cases h : a = x
        · subst h
          rw [List.erase_cons_head] at hy
          simp only [List.mem_cons]
          exact Or.inr hy
        · have hbeq : (a == x) = false := beq_false_of_ne h
          rw [List.erase_cons_tail (by simp [hbeq])] at hy
          simp only [List.mem_cons] at hy ⊢
          rcases hy with rfl | hy
          · exact Or.inl rfl
          · exact Or.inr (ih hn.2 hy)
  · intro ⟨hyx, hy⟩
    exact (List.mem_erase_of_ne hyx).mpr hy


/-! ## 4. The walk: pop the largest held block, hold its heads -/

/-- What a walk holds and what it has popped, in pop order (largest key
first). -/
structure State where
  /-- The frontier: blocks read and not yet popped, each once. -/
  frontier : List Nat
  /-- The blocks popped so far, largest key first. -/
  order : List Nat

/-- `x` is the largest-key block held in the frontier `f`: it is held, and
every other held block has an earlier key. -/
def IsMax (g : Graph) (f : List Nat) (x : Nat) : Prop :=
  x ∈ f ∧ ∀ y ∈ f, y ≠ x → ltKey g y x

/-- The heads pop `x` adds to the frontier: the heads of `x` not held
already. -/
def openHeads (g : Graph) (f : List Nat) (x : Nat) : List Nat :=
  (g.heads x).filter fun h => decide (h ∉ f)

/-- The frontier after popping `x` and holding the heads it names. -/
def stepFrontier (g : Graph) (f : List Nat) (x : Nat) : List Nat :=
  f.erase x ++ openHeads g f x

/-- One step of the walk: pop `x`, the largest-key held block, and hold the
heads it names. -/
structure Step (g : Graph) (s s' : State) (x : Nat) : Prop where
  /-- The block popped is the largest key held. -/
  max : IsMax g s.frontier x
  /-- It joins the pop order as its last entry. -/
  order : s'.order = s.order ++ [x]
  /-- The frontier drops it and gains its open heads. -/
  frontier : s'.frontier = stepFrontier g s.frontier x

/-- A state is consistent with a walk from `roots`: held and popped blocks
are distinct reachable blocks, the frontier reaches every unpopped reachable
block, every popped block's heads are held or popped until the step holding
them, every held block is below every popped block, and the pop order falls
in key. -/
structure WalkInv (g : Graph) (roots : List Nat) (s : State) : Prop where
  /-- Held blocks are distinct. -/
  nodupF : s.frontier.Nodup
  /-- Popped blocks are distinct. -/
  nodupO : s.order.Nodup
  /-- No block is both held and popped. -/
  disjoint : ∀ x, x ∈ s.order → x ∉ s.frontier
  /-- Every held block is reachable. -/
  frontReach : ∀ x ∈ s.frontier, Reachable g roots x
  /-- Every popped block is reachable. -/
  orderReach : ∀ x ∈ s.order, Reachable g roots x
  /-- Every reachable block is popped or reached from a held block. -/
  covers : ∀ b, Reachable g roots b →
    b ∈ s.order ∨ ∃ f ∈ s.frontier, Reach g f b
  /-- Every popped block's heads are popped or held. -/
  poppedHeads : ∀ p ∈ s.order, ∀ h ∈ g.heads p,
    h ∈ s.order ∨ h ∈ s.frontier
  /-- Every held block is below every popped block in the key order. -/
  border : ∀ p ∈ s.order, ∀ f ∈ s.frontier, ltKey g f p
  /-- The pop order falls in key order. -/
  desc : Desc g s.order

theorem mem_openHeads (g : Graph) (f : List Nat) (x h : Nat) :
    h ∈ openHeads g f x ↔ h ∈ g.heads x ∧ h ∉ f := by
  unfold openHeads
  rw [List.mem_filter, decide_eq_true_eq]

theorem mem_stepFrontier {g : Graph} {f : List Nat} (hn : f.Nodup) {x z : Nat} :
    z ∈ stepFrontier g f x ↔
      (z ≠ x ∧ z ∈ f) ∨ (z ∈ g.heads x ∧ z ∉ f) := by
  unfold stepFrontier
  rw [List.mem_append, mem_erase_iff_of_nodup hn, mem_openHeads]

/-- A head of a held block is never already popped: it would sit above the
held block in the key order while every held block sits below every popped
one. -/
theorem head_not_order {g : Graph} {roots : List Nat} {s : State} {x h : Nat}
    (inv : WalkInv g roots s) (hx : x ∈ s.frontier) (hh : h ∈ g.heads x) :
    h ∉ s.order := by
  intro hord
  have hhead : ltKey g h x := head_ltKey g hh
  have hbelow : ltKey g x h := inv.border h hord x hx
  exact ltKey_asymm g hhead hbelow

/-- A block popped from the frontier is never in the open heads of its own
expansion: a block is never its own head. -/
theorem x_not_mem_openHeads (g : Graph) (f : List Nat) (x : Nat) :
    x ∉ openHeads g f x := by
  intro h
  exact head_ne g ((mem_openHeads g f x x).mp h).1 rfl

/-- The frontier after a step is duplicate-free. -/
theorem nodup_stepFrontier {g : Graph} {f : List Nat} {x : Nat}
    (hn : f.Nodup) : (stepFrontier g f x).Nodup := by
  unfold stepFrontier
  apply nodup_append
  · exact nodup_erase f x hn
  · exact nodup_filter (fun h => decide (h ∉ f)) (g.heads x) (g.headsNodup x)
  · intro h h1 h2
    have hmem : h ∈ f := by
      by_cases hx : h = x
      · subst hx
        exact absurd h1 (not_mem_erase_self_of_nodup hn)
      · exact ((mem_erase_iff_of_nodup hn).mp h1).2
    have hnot : h ∉ f := (mem_openHeads g f x h).mp h2 |>.2
    exact hnot hmem

/-- One step keeps every walk invariant. -/
theorem step_inv (g : Graph) {roots : List Nat} {s s' : State} {x : Nat}
    (inv : WalkInv g roots s) (hstep : Step g s s' x) :
    WalkInv g roots s' := by
  -- Unpack the step and the invariants of the old state.
  obtain ⟨hmax, horder, hfront⟩ := hstep
  obtain ⟨xmem, xmax⟩ := hmax
  have hx_not_order : x ∉ s.order := by
    intro hx
    exact inv.disjoint x hx xmem
  have horder_mem : ∀ y, y ∈ s'.order ↔ y ∈ s.order ∨ y = x := by
    intro y
    rw [horder, List.mem_append, List.mem_singleton]
  have hfront_mem : ∀ z, z ∈ s'.frontier ↔
      (z ≠ x ∧ z ∈ s.frontier) ∨ (z ∈ g.heads x ∧ z ∉ s.frontier) := by
    intro z
    rw [hfront]
    exact mem_stepFrontier inv.nodupF
  -- The frontier is duplicate-free.
  have hnF : s'.frontier.Nodup := by
    rw [hfront]
    exact nodup_stepFrontier inv.nodupF
  -- The pop order is duplicate-free.
  have hnO : s'.order.Nodup := by
    rw [horder]
    exact nodup_append_single inv.nodupO hx_not_order
  -- No block is both held and popped.
  have hdisj : ∀ y, y ∈ s'.order → y ∉ s'.frontier := by
    intro y hy hf
    have hy' := (horder_mem y).mp hy
    have hf' := (hfront_mem y).mp hf
    rcases hy' with hy0 | hyx
    · rcases hf' with ⟨_, hfy⟩ | ⟨hhy, _⟩
      · exact inv.disjoint y hy0 hfy
      · have hbelow : ltKey g x y := inv.border y hy0 x xmem
        exact ltKey_asymm g (head_ltKey g hhy) hbelow
    · have hyx' : y = x := hyx
      subst y
      rcases hf' with ⟨hne, _⟩ | ⟨hh, _⟩
      · exact hne rfl
      · exact head_ne g hh rfl
  -- Every held block is reachable.
  have hfrontReach : ∀ y ∈ s'.frontier, Reachable g roots y := by
    intro y hy
    rcases (hfront_mem y).mp hy with ⟨_, hfy⟩ | ⟨hhy, _⟩
    · exact inv.frontReach y hfy
    · exact reachable_trans g (inv.frontReach x xmem)
        (Reach.step hhy (Reach.refl y))
  -- Every popped block is reachable.
  have horderReach : ∀ y ∈ s'.order, Reachable g roots y := by
    intro y hy
    rcases (horder_mem y).mp hy with hy0 | hyx
    · exact inv.orderReach y hy0
    · have hyx' : y = x := hyx
      subst y
      exact inv.frontReach x xmem
  -- Every reachable block is popped or reached from the frontier.
  have hcovers : ∀ b, Reachable g roots b →
      b ∈ s'.order ∨ ∃ f ∈ s'.frontier, Reach g f b := by
    intro b hb
    rcases inv.covers b hb with hord | ⟨f0, hf0, hrf0⟩
    · exact Or.inl ((horder_mem b).mpr (Or.inl hord))
    · by_cases hfx : f0 = x
      · by_cases hbx : b = x
        · subst hbx
          exact Or.inl ((horder_mem b).mpr (Or.inr rfl))
        · rw [hfx] at hrf0
          obtain ⟨h, hh, hrh⟩ := reach_first_head g hrf0 (Ne.symm hbx)
          by_cases hhf : h ∈ s.frontier
          · exact Or.inr ⟨h, (hfront_mem h).mpr
              (Or.inl ⟨head_ne g hh, hhf⟩), hrh⟩
          · exact Or.inr ⟨h, (hfront_mem h).mpr (Or.inr ⟨hh, hhf⟩), hrh⟩
      · exact Or.inr ⟨f0, (hfront_mem f0).mpr (Or.inl ⟨hfx, hf0⟩), hrf0⟩
  -- Every popped block's heads are popped or held.
  have hpoppedHeads : ∀ p ∈ s'.order, ∀ h ∈ g.heads p,
      h ∈ s'.order ∨ h ∈ s'.frontier := by
    intro p hp h hh
    rcases (horder_mem p).mp hp with hp0 | hpx
    · rcases inv.poppedHeads p hp0 h hh with hord | hfr
      · exact Or.inl ((horder_mem h).mpr (Or.inl hord))
      · by_cases hhx : h = x
        · exact Or.inl ((horder_mem h).mpr (Or.inr hhx))
        · exact Or.inr ((hfront_mem h).mpr (Or.inl ⟨hhx, hfr⟩))
    · have hpx' : p = x := hpx
      subst p
      by_cases hhfront : h ∈ s.frontier
      · have hhx : h ≠ x := head_ne g hh
        exact Or.inr ((hfront_mem h).mpr (Or.inl ⟨hhx, hhfront⟩))
      · exact Or.inr ((hfront_mem h).mpr (Or.inr ⟨hh, hhfront⟩))
  -- Every held block is below every popped block.
  have hborder : ∀ p ∈ s'.order, ∀ f ∈ s'.frontier, ltKey g f p := by
    intro p hp f hf
    have hp' := (horder_mem p).mp hp
    have hf' := (hfront_mem f).mp hf
    rcases hp' with hp0 | hpx
    · rcases hf' with ⟨_, hff⟩ | ⟨hfh, _⟩
      · exact inv.border p hp0 f hff
      · have hx_border : ltKey g x p := inv.border p hp0 x xmem
        exact ltKey_trans g (head_ltKey g hfh) hx_border
    · have hpx' : p = x := hpx
      subst p
      rcases hf' with ⟨hfn, hff⟩ | ⟨hfh, _⟩
      · exact xmax f hff hfn
      · exact head_ltKey g hfh
  -- The pop order falls in key order.
  have hdesc : Desc g s'.order := by
    rw [horder]
    apply Desc.append_single inv.desc
    intro y hy
    exact inv.border y hy x xmem
  exact ⟨hnF, hnO, hdisj, hfrontReach, horderReach, hcovers, hpoppedHeads,
    hborder, hdesc⟩

/-! ## 5. The largest held block and runs above a floor -/

/-- Every nonempty list of blocks has a block of largest key. -/
theorem exists_max (g : Graph) : ∀ (f : List Nat), f ≠ [] →
    ∃ x, IsMax g f x := by
  intro f
  induction f with
  | nil => intro h; exact absurd rfl h
  | cons a as ih =>
    intro hne
    by_cases has : as = []
    · subst has
      exact ⟨a, by simp [IsMax]⟩
    · obtain ⟨y, hy⟩ := ih has
      by_cases hya : y = a
      · subst hya
        refine ⟨y, by simp [hy.1], ?_⟩
        intro z hz hzy
        rcases List.mem_cons.mp hz with rfl | hz
        · exact absurd rfl hzy
        · exact hy.2 z hz hzy
      · by_cases hka : ltKey g a y
        · refine ⟨y, by simp [hy.1], ?_⟩
          intro z hz hzy
          rcases List.mem_cons.mp hz with rfl | hz
          · exact hka
          · exact hy.2 z hz hzy
        · have hay : ltKey g y a := by
            rcases ltKey_or g hya with h | h
            · exact h
            · exact absurd h hka
          refine ⟨a, by simp, ?_⟩
          intro z hz hza
          rcases List.mem_cons.mp hz with rfl | hz
          · exact absurd rfl hza
          · by_cases hzy : z = y
            · subst hzy
              exact hay
            · exact ltKey_trans g (hy.2 z hz hzy) hay

/-- Every held block's priority is at most the largest held block's. -/
theorem max_prio_ge (g : Graph) {f : List Nat} {x z : Nat} (hmax : IsMax g f x)
    (hz : z ∈ f) : g.prio z ≤ g.prio x := by
  by_cases hzx : z = x
  · subst hzx
    exact Nat.le_refl _
  · exact ltKey_prio_le g (hmax.2 z hz hzx)

/-- A priority is above the segment's floor: with no floor every block is
above it, with a floor `f` the priority must be strictly greater. -/
def AboveFloor : Option Nat → Nat → Prop
  -- No floor: the last segment takes every block left.
  | none, _ => True
  -- A floor from the next checkpoint: strictly above it.
  | some f, p => f < p

/-- A run of one segment from a state: zero or more steps that each pop a
block above the floor. -/
inductive SegRun (g : Graph) (floor : Option Nat) : State → State → Prop
  /-- Nothing popped yet. -/
  | nil (s : State) : SegRun g floor s s
  /-- Pop a block above the floor, then keep going. -/
  | cons {s s' s'' : State} {x : Nat}
      (hstep : Step g s s' x) (hfloor : AboveFloor floor (g.prio x))
      (rest : SegRun g floor s' s'') : SegRun g floor s s''

/-- A segment run is consistent with the frontier it started from: held and
popped blocks are distinct blocks reachable from the start frontier, every
block above the floor reachable from it is popped or reached from the
held frontier, and the pop order falls in key order. -/
structure SegInv (g : Graph) (F : List Nat) (floor : Option Nat) (s : State) : Prop where
  /-- Held blocks are distinct. -/
  nodupF : s.frontier.Nodup
  /-- Popped blocks are distinct. -/
  nodupO : s.order.Nodup
  /-- No block is both held and popped. -/
  disjoint : ∀ x, x ∈ s.order → x ∉ s.frontier
  /-- Every held block is reachable from the start frontier. -/
  frontReach : ∀ x ∈ s.frontier, Reachable g F x
  /-- Every popped block is reachable from the start frontier. -/
  orderReach : ∀ x ∈ s.order, Reachable g F x
  /-- Every block above the floor reachable from the start frontier is popped
  or reached from the held frontier. -/
  covers : ∀ b, Reachable g F b → AboveFloor floor (g.prio b) →
    b ∈ s.order ∨ ∃ f ∈ s.frontier, Reach g f b
  /-- Every held block is below every popped block in the key order. -/
  border : ∀ p ∈ s.order, ∀ f ∈ s.frontier, ltKey g f p
  /-- The pop order falls in key order. -/
  desc : Desc g s.order
  /-- Every popped block is above the floor. -/
  above : ∀ p ∈ s.order, AboveFloor floor (g.prio p)

/-- The initial state of a segment: the checkpoint's frontier, nothing
popped. -/
def startState (F : List Nat) : State := { frontier := F, order := [] }

/-- A head of a held block is not popped: it sits above the held block while
every held block sits below every popped one. -/
theorem head_not_order_seg {g : Graph} {F : List Nat} {floor : Option Nat}
    {s : State} {x h : Nat} (inv : SegInv g F floor s) (hx : x ∈ s.frontier)
    (hh : h ∈ g.heads x) : h ∉ s.order := by
  intro hord
  exact ltKey_asymm g (head_ltKey g hh) (inv.border h hord x hx)

/-- A step above the floor keeps every segment invariant. -/
theorem seg_step_inv (g : Graph) {F : List Nat} {floor : Option Nat}
    {s s' : State} {x : Nat} (inv : SegInv g F floor s)
    (hstep : Step g s s' x) (hfloor : AboveFloor floor (g.prio x)) :
    SegInv g F floor s' := by
  obtain ⟨hmax, horder, hfront⟩ := hstep
  obtain ⟨xmem, xmax⟩ := hmax
  have hx_not_order : x ∉ s.order := fun hx => inv.disjoint x hx xmem
  have horder_mem : ∀ y, y ∈ s'.order ↔ y ∈ s.order ∨ y = x := by
    intro y
    rw [horder, List.mem_append, List.mem_singleton]
  have hfront_mem : ∀ z, z ∈ s'.frontier ↔
      (z ≠ x ∧ z ∈ s.frontier) ∨ (z ∈ g.heads x ∧ z ∉ s.frontier) := by
    intro z
    rw [hfront]
    exact mem_stepFrontier inv.nodupF
  have hnF : s'.frontier.Nodup := by
    rw [hfront]; exact nodup_stepFrontier inv.nodupF
  have hnO : s'.order.Nodup := by
    rw [horder]; exact nodup_append_single inv.nodupO hx_not_order
  have hdisj : ∀ y, y ∈ s'.order → y ∉ s'.frontier := by
    intro y hy hf
    rcases (horder_mem y).mp hy with hy0 | hyx
    · rcases (hfront_mem y).mp hf with ⟨_, hfy⟩ | ⟨hhy, _⟩
      · exact inv.disjoint y hy0 hfy
      · exact ltKey_asymm g (head_ltKey g hhy) (inv.border y hy0 x xmem)
    · subst y
      rcases (hfront_mem x).mp hf with ⟨hne, _⟩ | ⟨hh, _⟩
      · exact hne rfl
      · exact head_ne g hh rfl
  have hfrontReach : ∀ y ∈ s'.frontier, Reachable g F y := by
    intro y hy
    rcases (hfront_mem y).mp hy with ⟨_, hfy⟩ | ⟨hhy, _⟩
    · exact inv.frontReach y hfy
    · exact reachable_trans g (inv.frontReach x xmem) (Reach.step hhy (Reach.refl y))
  have horderReach : ∀ y ∈ s'.order, Reachable g F y := by
    intro y hy
    rcases (horder_mem y).mp hy with hy0 | hyx
    · exact inv.orderReach y hy0
    · subst y; exact inv.frontReach x xmem
  have hcovers : ∀ b, Reachable g F b → AboveFloor floor (g.prio b) →
      b ∈ s'.order ∨ ∃ f ∈ s'.frontier, Reach g f b := by
    intro b hb habove
    rcases inv.covers b hb habove with hord | ⟨f0, hf0, hrf0⟩
    · exact Or.inl ((horder_mem b).mpr (Or.inl hord))
    · by_cases hfx : f0 = x
      · by_cases hbx : b = x
        · subst hbx
          exact Or.inl ((horder_mem b).mpr (Or.inr rfl))
        · rw [hfx] at hrf0
          obtain ⟨h, hh, hrh⟩ := reach_first_head g hrf0 (Ne.symm hbx)
          by_cases hhf : h ∈ s.frontier
          · exact Or.inr ⟨h, (hfront_mem h).mpr (Or.inl ⟨head_ne g hh, hhf⟩), hrh⟩
          · exact Or.inr ⟨h, (hfront_mem h).mpr (Or.inr ⟨hh, hhf⟩), hrh⟩
      · exact Or.inr ⟨f0, (hfront_mem f0).mpr (Or.inl ⟨hfx, hf0⟩), hrf0⟩
  have hborder : ∀ p ∈ s'.order, ∀ f ∈ s'.frontier, ltKey g f p := by
    intro p hp f hf
    rcases (horder_mem p).mp hp with hp0 | hpx
    · rcases (hfront_mem f).mp hf with ⟨_, hff⟩ | ⟨hfh, _⟩
      · exact inv.border p hp0 f hff
      · exact ltKey_trans g (head_ltKey g hfh) (inv.border p hp0 x xmem)
    · subst p
      rcases (hfront_mem f).mp hf with ⟨hfn, hff⟩ | ⟨hfh, _⟩
      · exact xmax f hff hfn
      · exact head_ltKey g hfh
  have hdesc : Desc g s'.order := by
    rw [horder]
    apply Desc.append_single inv.desc
    intro y hy
    exact inv.border y hy x xmem
  have habove : ∀ p ∈ s'.order, AboveFloor floor (g.prio p) := by
    intro p hp
    rcases (horder_mem p).mp hp with hp0 | hpx
    · exact inv.above p hp0
    · subst p
      exact hfloor
  exact ⟨hnF, hnO, hdisj, hfrontReach, horderReach, hcovers, hborder, hdesc, habove⟩

/-! ## 6. Length bounds on duplicate-free lists -/

/-- A duplicate-free list whose blocks are all in another duplicate-free list
is no longer than it. -/
theorem length_le_of_nodup_subset : ∀ (all l : List Nat), all.Nodup → l.Nodup →
    (∀ x ∈ l, x ∈ all) → l.length ≤ all.length := by
  -- Induct on the larger list: its head is either in `l` (remove it there)
  -- or not (then `l` sits in the tail).
  intro all
  induction all with
  | nil =>
    intro l _ hl hsub
    have hl0 : l = [] := by
      rw [List.eq_nil_iff_forall_not_mem]
      intro x hx
      have := hsub x hx
      simp at this
    subst hl0
    simp
  | cons a as ih =>
    intro l hnod hl hsub
    rw [List.nodup_cons] at hnod
    by_cases ha : a ∈ l
    · have hlen : (l.erase a).length = l.length - 1 :=
        List.length_erase_of_mem ha
      have hsub' : ∀ x ∈ l.erase a, x ∈ as := by
        intro x hx
        have hxa := (mem_erase_iff_of_nodup hl).mp hx
        have hmem := hsub x hxa.2
        rcases List.mem_cons.mp hmem with rfl | hmem
        · exact absurd rfl hxa.1
        · exact hmem
      have hnod' : (l.erase a).Nodup := nodup_erase l a hl
      have hle := ih (l.erase a) hnod.2 hnod' hsub'
      simp only [List.length_cons]
      omega
    · have hsub' : ∀ x ∈ l, x ∈ as := by
        intro x hx
        have hmem := hsub x hx
        rcases List.mem_cons.mp hmem with rfl | hmem
        · exact absurd hx ha
        · exact hmem
      have hle := ih l hnod.2 hl hsub'
      simp only [List.length_cons]
      omega

/-- A duplicate-free list of blocks all in another duplicate-free list, with
one block of the larger missing, is strictly shorter. -/
theorem length_lt_of_nodup_subset_missing {all l : List Nat} {x : Nat}
    (hnod : all.Nodup) (hl : l.Nodup) (hsub : ∀ y ∈ l, y ∈ all)
    (hx : x ∈ all) (hxnot : x ∉ l) : l.length < all.length := by
  -- Remove x from the larger list: l still fits in what is left.
  have hsub' : ∀ y ∈ l, y ∈ all.erase x := by
    intro y hy
    have hyx : y ≠ x := by
      intro hyx
      subst hyx
      exact hxnot hy
    exact (mem_erase_iff_of_nodup hnod).mpr ⟨hyx, hsub y hy⟩
  have hle := length_le_of_nodup_subset (all.erase x) l
    (nodup_erase all x hnod) hl hsub'
  have hlen : (all.erase x).length = all.length - 1 :=
    List.length_erase_of_mem hx
  have hpos : 0 < all.length := List.length_pos_iff_exists_mem.mpr ⟨x, hx⟩
  omega

/-! ## 7. A segment run always stops -/

/-- When a block is held above the floor the frontier has a largest-key block,
and it is above the floor too. -/
theorem frontier_max_above (g : Graph) {s : State} {floor : Option Nat}
    (hsome : ∃ x ∈ s.frontier, AboveFloor floor (g.prio x)) :
    ∃ x, IsMax g s.frontier x ∧ AboveFloor floor (g.prio x) := by
  obtain ⟨z, hz, hzabove⟩ := hsome
  have hne : s.frontier ≠ [] := by
    intro hempty
    rw [hempty] at hz
    simp at hz
  obtain ⟨x, hxmax⟩ := exists_max g s.frontier hne
  refine ⟨x, hxmax, ?_⟩
  cases floor with
  | none => trivial
  | some f =>
    -- z is above the floor and x is at least as high as z.
    change f < g.prio z at hzabove
    have hle := max_prio_ge g hxmax hz
    exact Nat.lt_of_lt_of_le hzabove hle

/-- A segment run from a consistent state can always be carried to a state
holding no block above the floor, using one fuel step per reachable block. -/
theorem seg_run_stop_exists (g : Graph) {F : List Nat} {floor : Option Nat}
    {all : List Nat} (hallNod : all.Nodup)
    (hall : ∀ b, Reachable g F b → b ∈ all) :
    ∀ (fuel : Nat) (s : State), SegInv g F floor s →
      (∀ p ∈ s.order, p ∈ all) →
      all.length - s.order.length ≤ fuel →
      ∃ s', SegRun g floor s s' ∧
        (¬ ∃ x ∈ s'.frontier, AboveFloor floor (g.prio x)) ∧
        SegInv g F floor s' ∧
        (∀ p ∈ s'.order, p ∈ all) ∧
        (∀ p ∈ s'.order, floor.isNone ∨ True) := by
  -- Induct on the fuel left; a step adds one fresh popped block in `all`.
  intro fuel
  induction fuel with
  | zero =>
    intro s inv hsub hfuel
    have hle := length_le_of_nodup_subset all s.order hallNod inv.nodupO hsub
    have hfull : all.length = s.order.length := by omega
    -- No room left: every reachable block above the floor is popped, since a
    -- held one would be reachable (in all) and not popped.
    have hstop : ¬ ∃ x ∈ s.frontier, AboveFloor floor (g.prio x) := by
      intro hsome
      obtain ⟨x, hxmem, hxabove⟩ := hsome
      have hxall : x ∈ all := hall x (inv.frontReach x hxmem)
      have hxnot : x ∉ s.order := fun hxord => inv.disjoint x hxord hxmem
      have hlt := length_lt_of_nodup_subset_missing hallNod inv.nodupO hsub hxall hxnot
      omega
    exact ⟨s, SegRun.nil s, hstop, inv, hsub, fun _ _ => Or.inr trivial⟩
  | succ n ih =>
    intro s inv hsub hfuel
    by_cases hsome : ∃ x ∈ s.frontier, AboveFloor floor (g.prio x)
    · obtain ⟨x, hxmax, hxabove⟩ := frontier_max_above g hsome
      -- Pop x: the frontier loses it, its heads join, a new state results.
      let s' : State := {
        frontier := stepFrontier g s.frontier x
        order := s.order ++ [x]
      }
      have hstep : Step g s s' x := ⟨hxmax, rfl, rfl⟩
      have inv' : SegInv g F floor s' := seg_step_inv g inv hstep hxabove
      have hsub' : ∀ p ∈ s'.order, p ∈ all := by
        intro p hp
        have hp' : p ∈ s.order ∨ p = x := by
          change p ∈ s.order ++ [x] at hp
          simpa [List.mem_append, List.mem_singleton] using hp
        rcases hp' with h | rfl
        · exact hsub p h
        · exact hall p (inv.frontReach p hxmax.1)
      have hlen_order : s.order.length < all.length :=
        length_lt_of_nodup_subset_missing hallNod inv.nodupO hsub
          (hall x (inv.frontReach x hxmax.1))
          (fun hx => inv.disjoint x hx hxmax.1)
      have hfuel' : all.length - s'.order.length ≤ n := by
        change all.length - (s.order ++ [x]).length ≤ n
        rw [List.length_append]
        simp only [List.length_cons, List.length_nil]
        omega
      obtain ⟨s'', hrun, hstop, inv'', hsub'', hnone⟩ :=
        ih s' inv' hsub' hfuel'
      exact ⟨s'', SegRun.cons hstep hxabove hrun, hstop, inv'', hsub'', hnone⟩
    · exact ⟨s, SegRun.nil s, hsome, inv, hsub, fun _ _ => Or.inr trivial⟩

/-! ## 8. What a stopped segment holds -/

/-- If the frontier holds no block above the floor, a reachable block above
the floor is either popped or reached from the frontier; a block reached from
a frontier block of priority at most the floor must itself be at most the
floor. -/
theorem stopped_covers_above (g : Graph) {F : List Nat} {floor : Option Nat}
    {s : State} (inv : SegInv g F floor s)
    (hstop : ¬ ∃ x ∈ s.frontier, AboveFloor floor (g.prio x))
    {b : Nat} (hb : Reachable g F b) (habove : AboveFloor floor (g.prio b)) :
    b ∈ s.order := by
  -- Coverage puts it in the order or under a held block; a held block is
  -- not above the floor, and any reach below one is even lower.
  rcases inv.covers b hb habove with hord | ⟨f, hf, hrf⟩
  · exact hord
  · exfalso
    cases floor with
    | none =>
      -- No floor: every priority is above the floor, so a held block would
      -- itself be above it, contradicting the stop.
      exact hstop ⟨f, hf, trivial⟩
    | some fl =>
      change fl < g.prio b at habove
      have hfnot : ¬ fl < g.prio f := fun h => hstop ⟨f, hf, h⟩
      have hle : g.prio f ≤ fl := Nat.le_of_not_lt hfnot
      by_cases hfb : f = b
      · subst hfb
        omega
      · have hlt := reach_prio_lt g hrf hfb
        omega

/-- A list rises in the key order from left to right: an earlier block has
an earlier key than any block after it. -/
def Asc (g : Graph) (l : List Nat) : Prop :=
  ∀ (i j : Nat) (hi : i < l.length) (hj : j < l.length), i < j → ltKey g l[i] l[j]

/-- A stopped segment's popped order reverses to an ascending list holding
exactly the reachable blocks above the floor. -/
theorem segment_emits_band (g : Graph) {F : List Nat} {floor : Option Nat}
    {s : State} (inv : SegInv g F floor s)
    (hstop : ¬ ∃ x ∈ s.frontier, AboveFloor floor (g.prio x)) :
    Asc g s.order.reverse ∧
    (∀ b, b ∈ s.order.reverse ↔ Reachable g F b ∧ AboveFloor floor (g.prio b)) := by
  refine ⟨?_, ?_⟩
  · -- Reversing a descending list makes it ascending.
    intro i j hi hj hij
    have hlen : s.order.reverse.length = s.order.length := List.length_reverse _
    have hrev_i := List.getElem_reverse (l := s.order) hi
    have hrev_j := List.getElem_reverse (l := s.order) hj
    rw [hrev_i, hrev_j]
    have hlt : s.order.length - 1 - j < s.order.length - 1 - i := by
      rw [hlen] at hi hj; omega
    have hd := inv.desc (s.order.length - 1 - j) (s.order.length - 1 - i)
      (by rw [hlen] at hj; omega) (by rw [hlen] at hi; omega) hlt
    exact hd
  · intro b
    constructor
    · intro hb
      rw [List.mem_reverse] at hb
      exact ⟨inv.orderReach b hb, inv.above b hb⟩
    · intro ⟨hreach, habove⟩
      rw [List.mem_reverse]
      exact stopped_covers_above g inv hstop hreach habove
/-! ## 9. A whole walk stops with every reachable block popped -/

/-- Repeated walk steps. -/
inductive Run (g : Graph) : State → State → Prop
  /-- No step. -/
  | nil (s : State) : Run g s s
  /-- A step, then more steps. -/
  | step {s s' s'' : State} {x : Nat} (hstep : Step g s s' x)
      (rest : Run g s' s'') : Run g s s''

/-- A whole walk from a consistent state reaches a state with an empty
frontier, using one step per reachable block not yet popped. -/
theorem run_stop_exists (g : Graph) {roots all : List Nat} (hallNod : all.Nodup)
    (hall : ∀ b, Reachable g roots b → b ∈ all) :
    ∀ (fuel : Nat) (s : State), WalkInv g roots s →
      (∀ p ∈ s.order, p ∈ all) →
      all.length - s.order.length ≤ fuel →
      ∃ s', Run g s s' ∧ s'.frontier = [] ∧ WalkInv g roots s' := by
  intro fuel
  induction fuel with
  | zero =>
    intro s inv hsub hfuel
    have hle := length_le_of_nodup_subset all s.order hallNod inv.nodupO hsub
    have hfull : s.frontier = [] := by
      rw [List.eq_nil_iff_forall_not_mem]
      intro x hx
      have hxall := hall x (inv.frontReach x hx)
      have hlt := length_lt_of_nodup_subset_missing hallNod inv.nodupO hsub
        hxall (fun hxo => inv.disjoint x hxo hx)
      omega
    exact ⟨s, Run.nil s, hfull, inv⟩
  | succ n ih =>
    intro s inv hsub hfuel
    by_cases hsome : s.frontier = []
    · exact ⟨s, Run.nil s, hsome, inv⟩
    · obtain ⟨x, hxmax⟩ := exists_max g s.frontier hsome
      let s' : State := {
        frontier := stepFrontier g s.frontier x
        order := s.order ++ [x]
      }
      have hstep : Step g s s' x := ⟨hxmax, rfl, rfl⟩
      have inv' : WalkInv g roots s' := step_inv g inv hstep
      have hsub' : ∀ p ∈ s'.order, p ∈ all := by
        intro p hp
        have hp' : p ∈ s.order ∨ p = x := by
          change p ∈ s.order ++ [x] at hp
          simpa [List.mem_append, List.mem_singleton] using hp
        rcases hp' with h | rfl
        · exact hsub p h
        · exact hall p (inv.frontReach p hxmax.1)
      have hlt := length_lt_of_nodup_subset_missing hallNod inv.nodupO hsub
        (hall x (inv.frontReach x hxmax.1))
        (fun hx => inv.disjoint x hx hxmax.1)
      have hfuel' : all.length - s'.order.length ≤ n := by
        change all.length - (s.order ++ [x]).length ≤ n
        rw [List.length_append]
        simp only [List.length_cons, List.length_nil]
        omega
      obtain ⟨s'', hrun, hempty, inv''⟩ := ih s' inv' hsub' hfuel'
      exact ⟨s'', Run.step hstep hrun, hempty, inv''⟩

/-- A walk whose frontier is empty has popped every reachable block exactly
once, in descending key order. -/
theorem final_order (g : Graph) {roots : List Nat} {s : State}
    (inv : WalkInv g roots s) (hempty : s.frontier = []) :
    Desc g s.order ∧ (∀ b, b ∈ s.order ↔ Reachable g roots b) := by
  refine ⟨inv.desc, ?_⟩
  intro b
  constructor
  · exact inv.orderReach b
  · intro hb
    rcases inv.covers b hb with hord | ⟨f, hf, _⟩
    · exact hord
    · rw [hempty] at hf
      simp at hf
/-! ## 10. Checkpoints, bands and the order the segments are written in -/

/-- A checkpoint of a history: the highest priority its frontier holds and
that frontier. -/
structure Checkpoint where
  /-- The highest priority the frontier held when saved. -/
  top : Nat
  /-- The blocks held when the checkpoint was saved. -/
  frontier : List Nat

/-- A priority is the top of a frontier: some held block has it and no held
block has a higher one. -/
def ATop (g : Graph) (f : List Nat) (t : Nat) : Prop :=
  (∃ x ∈ f, g.prio x = t) ∧ ∀ x ∈ f, g.prio x ≤ t

/-- A checkpoint is good for the roots: every held block is reachable from
the roots and at or below the top, and every reachable block at or below
the top is reached from the saved frontier. -/
structure GoodCheckpoint (g : Graph) (roots : List Nat) (c : Checkpoint) : Prop where
  /-- Every held block is reachable from the roots. -/
  reach : ∀ x ∈ c.frontier, Reachable g roots x
  /-- Every held block is at or below the top. -/
  below : ∀ x ∈ c.frontier, g.prio x ≤ c.top
  /-- Every reachable block at or below the top is reached from the frontier. -/
  covers : ∀ b, Reachable g roots b → g.prio b ≤ c.top →
    ∃ f ∈ c.frontier, Reach g f b

/-- A checkpoint taken from a walk state whose popped blocks all sit strictly
above `t` is good, provided `t` is the top priority of the held frontier. -/
theorem checkpoint_good_of_walk (g : Graph) {roots : List Nat} {s : State}
    {t : Nat} (inv : WalkInv g roots s) (atTop : ATop g s.frontier t)
    (pops : ∀ p ∈ s.order, t < g.prio p) :
    GoodCheckpoint g roots ⟨t, s.frontier⟩ := by
  refine ⟨inv.frontReach, atTop.2, ?_⟩
  -- A reachable block at or below `t` is not popped (popped blocks sit above
  -- `t`), so coverage puts it under a held block.
  intro b hb hprio
  change g.prio b ≤ t at hprio
  rcases inv.covers b hb with hord | hreach
  · have := pops b hord
    omega
  · exact hreach

/-- From a good checkpoint, a block is reachable from its frontier exactly
when it is reachable from the roots and sits at or below the checkpoint's
top. -/
theorem reachable_iff_checkpoint {g : Graph} {roots : List Nat}
    {c : Checkpoint} (good : GoodCheckpoint g roots c) {b : Nat} :
    Reachable g c.frontier b ↔ Reachable g roots b ∧ g.prio b ≤ c.top := by
  constructor
  · intro h
    obtain ⟨f, hf, hfb⟩ := h
    refine ⟨reachable_trans g (good.reach f hf) hfb, ?_⟩
    exact Nat.le_trans (reach_prio_le g hfb) (good.below f hf)
  · intro ⟨hb, hprio⟩
    exact good.covers b hb hprio

/-- The segment walk from a checkpoint's frontier, with the next checkpoint's
top as its floor (`none` for the last checkpoint), stops with the band the
checkpoint emits: the blocks reachable from the roots, above the floor and
at or below the checkpoint's top, oldest first, each once. -/
theorem segment_walk_emits_band (g : Graph) {all F : List Nat}
    {floor : Option Nat} {top : Nat} (Fnod : F.Nodup)
    (hallNod : all.Nodup)
    (hallF : ∀ b, Reachable g F b → b ∈ all)
    (haboveF : ∀ b, Reachable g F b → g.prio b ≤ top)
    (fuel : Nat) (hfuel : all.length ≤ fuel) :
    ∃ seg : List Nat,
      Asc g seg ∧ seg.Nodup ∧
      (∀ b, b ∈ seg ↔ Reachable g F b ∧ g.prio b ≤ top ∧
        AboveFloor floor (g.prio b)) := by
  -- The walk starts holding the checkpoint's frontier and nothing popped.
  let s0 : State := { frontier := F, order := [] }
  have inv0 : SegInv g F floor s0 := by
    refine ⟨Fnod, List.nodup_nil, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    · intro x hx hf
      simp [s0] at hx
    · intro x hx
      exact ⟨x, hx, Reach.refl x⟩
    · intro x hx
      simp [s0] at hx
    · intro b hb habove
      obtain ⟨f, hf, hfb⟩ := hb
      exact Or.inr ⟨f, by simpa [s0] using hf, hfb⟩
    · intro p hp
      simp [s0] at hp
    · intro i j hi
      simp [s0] at hi
    · intro p hp
      simp [s0] at hp
  obtain ⟨s, hrun, hstop, inv, _, _⟩ :=
    seg_run_stop_exists (floor := floor) g hallNod hallF fuel s0 inv0
      (fun p hp => by simp [s0] at hp) hfuel
  obtain ⟨hasc, hmem⟩ := segment_emits_band g inv hstop
  refine ⟨s.order.reverse, hasc, ?_, ?_⟩
  · exact (List.reverse_perm s.order).nodup_iff.mpr inv.nodupO
  · intro b
    rw [hmem b]
    exact ⟨fun ⟨hreach, habove⟩ => ⟨hreach, haboveF b hreach, habove⟩,
      fun ⟨hreach, _, habove⟩ => ⟨hreach, habove⟩⟩
/-! ## 11. The segments the write emits cover the history once, oldest first -/

/-- An ascending list is duplicate-free. -/
theorem Asc.nodup {g : Graph} {l : List Nat} (a : Asc g l) : l.Nodup := by
  unfold List.Nodup
  rw [List.pairwise_iff_getElem]
  intro i j hi hj hij heq
  have hk := a i j hi hj hij
  rw [heq] at hk
  exact ltKey_irrefl g l[j] hk

/-- Appending a list whose blocks all sit above the first list's keeps the
ascending order. -/
theorem Asc.append {g : Graph} : ∀ {l₁ l₂ : List Nat},
    Asc g l₁ → Asc g l₂ → (∀ x ∈ l₁, ∀ y ∈ l₂, ltKey g x y) →
      Asc g (l₁ ++ l₂) := by
  intro l₁ l₂ a1 a2 cross i j hi hj hij
  simp only [List.length_append] at hi hj
  by_cases hjl : j < l₁.length
  · have hil : i < l₁.length := by omega
    rw [List.getElem_append_left hil, List.getElem_append_left hjl]
    exact a1 i j hil hjl hij
  · by_cases hil : i < l₁.length
    · rw [List.getElem_append_left hil, List.getElem_append_right (by omega)]
      have hj' : j - l₁.length < l₂.length := by omega
      exact cross l₁[i] (List.getElem_mem hil) l₂[j - l₁.length]
        (List.getElem_mem hj')
    · rw [List.getElem_append_right (by omega), List.getElem_append_right (by omega)]
      have hi' : i - l₁.length < l₂.length := by omega
      have hj' : j - l₁.length < l₂.length := by omega
      exact a2 (i - l₁.length) (j - l₁.length) hi' hj' (by omega)

/-- The write's order: the segments from the lowest band (last in the first
walk's list) up, each segment already oldest first. -/
def emit (segs : List (List Nat)) : List Nat :=
  segs.reverse.flatten

/-- A block is in the emitted order iff it lies in some segment. -/
theorem mem_emit_iff {segs : List (List Nat)} {b : Nat} :
    b ∈ emit segs ↔ ∃ i, ∃ (hi : i < segs.length), b ∈ segs[i] := by
  unfold emit
  rw [List.mem_flatten]
  constructor
  · intro h
    obtain ⟨l, hl, hbl⟩ := h
    have hl' : l ∈ segs := List.mem_reverse.mp hl
    obtain ⟨i, hi, rfl⟩ := List.mem_iff_getElem.mp hl'
    exact ⟨i, hi, hbl⟩
  · intro h
    obtain ⟨i, hi, hbl⟩ := h
    have hmem : segs[i] ∈ segs.reverse := by
      rw [List.mem_reverse]
      exact List.getElem_mem hi
    exact ⟨segs[i], hmem, hbl⟩

/-- Emitting segments from the lowest band up, each oldest first, rises in
the key order when an earlier segment's blocks sit strictly above every
later segment's. -/
theorem bands_emit_asc {g : Graph} {segs : List (List Nat)}
    (hasc : ∀ i, ∀ (hi : i < segs.length), Asc g (segs[i]'hi))
    (hcross : ∀ i j, ∀ (hi : i < segs.length), ∀ (hj : j < segs.length),
      i < j → ∀ x y, x ∈ segs[i]'hi → y ∈ segs[j]'hj →
        g.prio y < g.prio x) :
    Asc g (emit segs) := by
  induction segs with
  | nil =>
    intro i j hi hj hij
    unfold emit at hi
    simp at hi
  | cons seg rest ih =>
    have hrestAsc : ∀ i, ∀ (hi : i < rest.length), Asc g (rest[i]'hi) := by
      intro i hi
      have h := hasc (i + 1) (by simp; omega)
      simpa using h
    have hrestCross : ∀ i j, ∀ (hi : i < rest.length), ∀ (hj : j < rest.length),
        i < j → ∀ x y, x ∈ rest[i]'hi → y ∈ rest[j]'hj →
          g.prio y < g.prio x := by
      intro i j hi hj hij x y hx hy
      have h := hcross (i + 1) (j + 1) (by simp; omega) (by simp; omega)
        (by omega) x y (by simpa using hx) (by simpa using hy)
      exact h
    have hRestAsc := ih hrestAsc hrestCross
    have hSegAsc : Asc g seg := hasc 0 (by simp)
    have hCrossEmit : ∀ x ∈ emit rest, ∀ y ∈ seg, ltKey g x y := by
      intro x hx y hy
      rw [mem_emit_iff] at hx
      obtain ⟨i, hi, hxi⟩ := hx
      have hprio : g.prio x < g.prio y := by
        have h := hcross 0 (i + 1) (by simp) (by simp; omega) (by omega)
          y x (by simpa using hy) (by simpa using hxi)
        exact h
      exact prio_lt_ltKey g hprio
    have hEmit : emit (seg :: rest) = emit rest ++ seg := by
      unfold emit
      rw [List.reverse_cons, List.flatten_append, List.flatten]
      simp
    rw [hEmit]
    exact Asc.append hRestAsc hSegAsc hCrossEmit

/-- A planned history in bands, highest band first: each band is a top
priority and its segment; segments hold the reachable blocks at or below
their top and strictly above every later top; tops fall; each segment rises
in key order. -/
structure Bands (g : Graph) (roots : List Nat) where
  /-- The top priority of each band, highest first. -/
  tops : List Nat
  /-- Each band's blocks, oldest first. -/
  segs : List (List Nat)
  /-- The two lists align. -/
  sameLen : tops.length = segs.length
  /-- Every segment rises in key order. -/
  segAsc : ∀ i, ∀ (hi : i < segs.length), Asc g (segs[i]'hi)
  /-- Segment `i` holds exactly the reachable blocks at or below its top and
  above every later top. -/
  segBand : ∀ i, ∀ (hi : i < segs.length),
      ∀ (hitop : i < tops.length),
      ∀ b, b ∈ segs[i]'hi ↔
        Reachable g roots b ∧ g.prio b ≤ tops[i]'hitop ∧
          ∀ j, ∀ (hj : j < tops.length), i < j → tops[j]'hj < g.prio b
  /-- Later tops fall strictly below earlier ones. -/
  topsFall : ∀ i j, ∀ (hi : i < tops.length), ∀ (hj : j < tops.length),
    i < j → tops[j]'hj < tops[i]'hi

/-- In a banded plan, a later segment's block sits strictly below an earlier
segment's block in priority. -/
theorem Bands.cross {g : Graph} {roots : List Nat} (p : Bands g roots)
    {i j : Nat} (hi : i < p.segs.length) (hj : j < p.segs.length) (hij : i < j)
    {x y : Nat} (hx : x ∈ p.segs[i]'hi) (hy : y ∈ p.segs[j]'hj) :
    g.prio y < g.prio x := by
  have hitop : i < p.tops.length := by rw [p.sameLen]; exact hi
  have hjtop : j < p.tops.length := by rw [p.sameLen]; exact hj
  have hxi := (p.segBand i hi hitop x).mp hx
  have hyj := (p.segBand j hj hjtop y).mp hy
  have htx : g.prio x ≤ p.tops[i]'hitop := hxi.2.1
  have hgt : p.tops[j]'hjtop < g.prio x := hxi.2.2 j hjtop hij
  have hyt : g.prio y ≤ p.tops[j]'hjtop := hyj.2.1
  omega

/-- Emitting a banded plan's segments from the lowest up, each oldest first,
rises in the key order and holds no block twice. -/
theorem Bands.emit_asc {g : Graph} {roots : List Nat} (p : Bands g roots) :
    Asc g (emit p.segs) ∧ (emit p.segs).Nodup := by
  have hcross : ∀ i j, ∀ (hi : i < p.segs.length), ∀ (hj : j < p.segs.length),
      i < j → ∀ x y, x ∈ p.segs[i]'hi → y ∈ p.segs[j]'hj →
        g.prio y < g.prio x := by
    intro i j hi hj hij x y hx hy
    exact p.cross hi hj hij hx hy
  have hasc := bands_emit_asc p.segAsc hcross
  exact ⟨hasc, hasc.nodup⟩

/-- Every block the write emits from a banded plan is reachable from the
roots, and every reachable block is emitted. -/
theorem Bands.emit_exact {g : Graph} {roots : List Nat} (p : Bands g roots)
    (covered : ∀ b, Reachable g roots b →
      ∃ i, ∃ (hi : i < p.segs.length), b ∈ p.segs[i]'hi) :
    ∀ b, b ∈ emit p.segs ↔ Reachable g roots b := by
  intro b
  rw [mem_emit_iff]
  constructor
  · rintro ⟨i, hi, hbi⟩
    have hitop : i < p.tops.length := by rw [p.sameLen]; exact hi
    exact ((p.segBand i hi hitop b).mp hbi).1
  · exact covered b


/-- A checkpoint of the first walk, walked down to its floor, emits its band:
the blocks reachable from the roots, at or below the checkpoint's top and
above the floor, oldest first, each once. -/
theorem segment_of_checkpoint (g : Graph) {roots all F : List Nat}
    {floor : Option Nat} {top : Nat}
    (Fnod : F.Nodup) (hallNod : all.Nodup)
    (good : GoodCheckpoint g roots ⟨top, F⟩)
    (hall : ∀ b, Reachable g roots b → b ∈ all)
    (fuel : Nat) (hfuel : all.length ≤ fuel) :
    ∃ seg : List Nat,
      Asc g seg ∧ seg.Nodup ∧
      (∀ b, b ∈ seg ↔ Reachable g roots b ∧ g.prio b ≤ top ∧
        AboveFloor floor (g.prio b)) := by
  -- Every block reachable from the checkpoint's frontier sits at or below
  -- its top, and is a block the roots reach.
  have hallF : ∀ b, Reachable g F b → b ∈ all := by
    intro b hb
    exact hall b ((reachable_iff_checkpoint good).mp hb).1
  have haboveF : ∀ b, Reachable g F b → g.prio b ≤ top := by
    intro b hb
    exact ((reachable_iff_checkpoint good).mp hb).2
  obtain ⟨seg, hasc, hnod, hmem⟩ :=
    segment_walk_emits_band g Fnod hallNod hallF haboveF fuel hfuel
  refine ⟨seg, hasc, hnod, ?_⟩
  intro b
  rw [hmem b]
  constructor
  · rintro ⟨hreachF, hle, habove⟩
    exact ⟨((reachable_iff_checkpoint good).mp hreachF).1, hle, habove⟩
  · rintro ⟨hreach, hle, habove⟩
    exact ⟨(reachable_iff_checkpoint good).mpr ⟨hreach, hle⟩, hle, habove⟩

end BackupCollectionSegments

