import ProllyTree

/-!
# The paged walk against a peer's tree

The story, in plain words. A node wants to know where its own prolly tree and a
peer's differ, without storing the peer's tree. `RemoteWalk` in
`crates/foundation/prolly/src/remote_walk.rs` keeps what is left of the peer's
tree as a queue, in key order: peer entries, peer subtrees the local tree holds
already, and peer subtrees still to read. It merges that queue with a cursor on
the local tree (`Local` in `remote_walk/local.rs`). A peer subtree to read is
replaced by its children once the peer sends it (`RemoteWalk::open_front`,
`RemoteWalk::open_arrived`, `RemoteWalk::children`). A peer
subtree the local tree holds is skipped unread: first every local entry below
its first key is reported as local only (the gap), then the cursor seeks past
its last key (`Local::seek_after`).

What must never happen: the walk reports something `diff()` would not, or misses
something it would. The gap is where it could: a skipped subtree's entries are
not the only local entries in its key range, because the local tree may hold
more entries before it than the peer does. The theorem below shows that every
run of the walk to its end reports `mergeDiff` of the two trees' entries, which
`ProllyTree.mergeDiff_spec` shows is exactly the keys whose values differ.
`sortedFlatten` shows the node checks of `remote_walk/check.rs` are what make a
peer level's entries sorted.

What this model trusts. A peer subtree is named by its hash; the peer gives its
children (`kids`) and its entries (`content`), and a well-formed store has a
subtree's entries be its children's in order (`hk`). Each subtree the walk marks
as held (`Local::first_key_of` found it reachable from the local root) is a
nonempty run of the local entries (`hheld`). Pages, the slice, the frontier cap
and a dropped call decide only when the walk stops and which nodes are in hand;
they do not change a step, so they are not modelled here. That protocol is
`proofs/tla/ProllyRemoteWalk.tla`. That the walk ends is not proved: each open
goes one level down a finite tree, and the Rust tests run it to the end. This
file proves the output of a completed run, not the paged Rust API's
termination.
-/

namespace ProllyRemoteWalk

open ProllyTree

-- What is left of the peer's tree, one piece at a time, as `Pending` in Rust.
inductive Pend where
  -- A peer entry (`Pending::Entry`).
  | entry (e : Entry)
  -- A peer subtree the local tree holds, by the local entries under it
  -- (`Pending::Held`).
  | held (s : List Entry)
  -- A peer subtree still to read, by its hash (`Pending::Read`).
  | read (h : Nat)

-- The peer entries a queue stands for, in key order.
def flat (content : Nat → List Entry) : List Pend → List Entry
  -- An empty queue stands for nothing.
  | [] => []
  -- An entry stands for itself.
  | .entry e :: q => e :: flat content q
  -- A held subtree stands for the local entries under it, which are the same.
  | .held s :: q => s ++ flat content q
  -- A subtree to read stands for the entries under it.
  | .read h :: q => content h ++ flat content q

-- The first key of a run of entries, which Rust reads as `first`.
def firstKey (s : List Entry) : Nat := (s.head?.map Prod.fst).getD 0

-- The last key of a run of entries, which Rust reads as `last`.
def lastKey (s : List Entry) : Nat := (s.getLast?.map Prod.fst).getD 0

-- One step of `RemoteWalk::advance`: the local entries left, the queue, what
-- the step reports, and the local entries and queue after it.
inductive Step (kids : Nat → List Pend) :
    List Entry → List Pend → List Diff → List Entry → List Pend → Prop
  -- The queue is empty: the next local entry is local only.
  | localOnly (x : Entry) (ls : List Entry) :
      Step kids (x :: ls) [] [(x.1, some x.2, none)] ls []
  -- A local entry below the next peer entry is local only.
  | entryLess (x : Entry) (ls : List Entry) (r : Entry) (q : List Pend) (h : x.1 < r.1) :
      Step kids (x :: ls) (.entry r :: q) [(x.1, some x.2, none)] ls (.entry r :: q)
  -- A peer entry below the next local entry, or with no local entry left, is
  -- the peer's only.
  | entryGreater (ls : List Entry) (r : Entry) (q : List Pend)
      (h : ∀ x ∈ ls.head?, r.1 < x.1) :
      Step kids ls (.entry r :: q) [(r.1, none, some r.2)] ls q
  -- The same key on both sides: reported only when the values differ.
  | entryEqual (x : Entry) (ls : List Entry) (r : Entry) (q : List Pend) (h : x.1 = r.1) :
      Step kids (x :: ls) (.entry r :: q)
        (if x.2 = r.2 then [] else [(x.1, some x.2, some r.2)]) ls q
  -- The gap: a local entry below a held subtree's first key is local only.
  | gap (x : Entry) (ls : List Entry) (s : List Entry) (q : List Pend) (h : x.1 < firstKey s) :
      Step kids (x :: ls) (.held s :: q) [(x.1, some x.2, none)] ls (.held s :: q)
  -- The skip: once no local entry is below its first key, a held subtree is
  -- dropped unread and the cursor seeks past its last key. Rust seeks from the
  -- local root; `held_front` shows what is left then starts with the run, and
  -- everything consumed is below it, so that seek lands where this drop does.
  | skip (ls : List Entry) (s : List Entry) (q : List Pend)
      (h : ∀ x ∈ ls.head?, ¬ x.1 < firstKey s) :
      Step kids ls (.held s :: q) [] (ls.dropWhile (fun e => decide (e.1 ≤ lastKey s))) q
  -- A peer subtree that arrived is replaced by its children where it stands
  -- in the queue, at the front or behind other pieces (`open_arrived`).
  | open_ (ls : List Entry) (p : List Pend) (h : Nat) (q : List Pend) :
      Step kids ls (p ++ .read h :: q) [] ls (p ++ kids h ++ q)

-- Turning a queue: its first `n` pieces go to its back, in order
-- (`VecDeque::rotate_left`).
def turn (n : Nat) (q : List α) : List α := q.drop n ++ q.take n

-- Turning it back: its last `n` pieces return to its front
-- (`VecDeque::rotate_right`).
def turnBack (n : Nat) (q : List α) : List α := q.drop (q.length - n) ++ q.take (q.length - n)

/-- How `RemoteWalk::open_at` puts a subtree's children where it stood: it takes the subtree out,
turns the queue so that place is the front, puts the children there, and turns the queue back. That
leaves the children between the pieces before the place and those after it, which is the `open_`
step above. Each piece moves at most twice, however many children there are. -/
theorem turned_open (before children after : List α) :
    turnBack before.length (children ++ turn before.length (before ++ after)) =
      before ++ children ++ after := by
  -- Once turned, the queue is what was after the place, then what was before.
  have turned : turn before.length (before ++ after) = after ++ before := by
    simp [turn]
  -- With the children in front, turning back takes the last pieces, those before the place.
  have len : (children ++ (after ++ before)).length - before.length
      = (children ++ after).length := by
    simp only [List.length_append]; omega
  rw [turned, turnBack, len, ← List.append_assoc]
  -- The cut falls right between the two parts.
  rw [List.drop_left, List.take_left, List.append_assoc]

-- A run of the walk to `Progress::Done`, with everything it reported.
inductive Run (kids : Nat → List Pend) : List Entry → List Pend → List Diff → Prop
  -- Done: no local entry and nothing of the peer's left.
  | done : Run kids [] [] []
  -- A step, then the rest of the run.
  | step {ls q out ls' q' rest} :
      Step kids ls q out ls' q' → Run kids ls' q' rest → Run kids ls q (out ++ rest)

-- What holds at every step, for the local entries `L0` the walk started with:
-- the consumed local entries `C` are all below every peer entry left, the peer
-- entries left are sorted, and every held subtree left is a nonempty run of
-- `L0`.
def Inv (content : Nat → List Entry) (L0 ls : List Entry) (q : List Pend) : Prop :=
  -- The cursor has consumed a prefix of the local entries, all below the queue.
  (∃ C, L0 = C ++ ls ∧ ∀ x ∈ C, ∀ y ∈ flat content q, x.1 < y.1) ∧
  -- The peer entries left are in key order.
  Sorted (flat content q) ∧
  -- Every held subtree is a nonempty run of local entries.
  (∀ s, Pend.held s ∈ q → s ≠ [] ∧ s <:+: L0)

-- In a sorted list, the first entry is below every later one.
theorem head_lt {x : Entry} {xs : List Entry} (h : Sorted (x :: xs)) : ∀ y ∈ xs, x.1 < y.1 :=
  -- `Pairwise` on a cons says exactly that, and that the rest is sorted.
  (List.pairwise_cons.1 h).1

-- A sorted list's two halves are sorted, and every entry of the first half is
-- below every entry of the second.
theorem sorted_append {xs ys : List Entry} (h : Sorted (xs ++ ys)) :
    Sorted xs ∧ Sorted ys ∧ ∀ x ∈ xs, ∀ y ∈ ys, x.1 < y.1 := by
  -- `Pairwise` on an append splits into those three facts.
  simpa [Sorted] using List.pairwise_append.1 h

-- A run of local entries that starts above everything consumed is a run of
-- what is left.
theorem infix_rest {C ls s : List Entry} (hs : s ≠ []) (hin : s <:+: C ++ ls)
    (hlt : ∀ x ∈ C, ∀ y ∈ s, x.1 < y.1) : s <:+: ls := by
  -- The run sits at some place `A ++ s ++ B` in the whole list.
  obtain ⟨A, B, hAB⟩ := hin
  -- Split the two ways of writing the whole list where they meet.
  rw [List.append_assoc] at hAB
  rcases List.append_eq_append_iff.1 hAB with ⟨a', hC, hrest⟩ | ⟨c', hA, hls⟩
  · -- The consumed part reaches past `A`, by `a'`.
    cases a' with
    | nil =>
      -- Nothing past `A`: what is left starts with the run.
      exact ⟨[], B, by simpa using hrest⟩
    | cons a a' =>
      -- Something past `A` was consumed: it is the run's first entry, which is
      -- above everything consumed, so above itself.
      cases s with
      | nil => exact absurd rfl hs
      | cons s0 s' =>
        simp only [List.cons_append, List.cons.injEq] at hrest
        have ha : a ∈ C := by rw [hC]; simp
        have := hlt a ha s0 (by simp)
        rw [hrest.1] at this
        exact absurd this (Nat.lt_irrefl _)
  · -- The consumed part ends inside `A`: the run is still ahead.
    exact ⟨c', B, by rw [hls, List.append_assoc]⟩

-- Every key of a sorted run is at most its last key.
theorem le_lastKey : ∀ (s : List Entry), Sorted s → ∀ x ∈ s, x.1 ≤ lastKey s
  -- An empty run has no key.
  | [], _, x, hx => by simp at hx
  -- A single entry is its own last.
  | [a], _, x, hx => by simp at hx; subst hx; simp [lastKey]
  -- A longer run: the first entry is below the second, which is at most the
  -- last; the rest by the same argument one entry shorter.
  | a :: b :: t, hs, x, hx => by
    have hrest : Sorted (b :: t) := (List.pairwise_cons.1 hs).2
    have hlast : lastKey (a :: b :: t) = lastKey (b :: t) := by
      simp [lastKey, List.getLast?_cons_cons]
    rw [hlast]
    rcases List.mem_cons.1 hx with rfl | hx
    · exact Nat.le_of_lt (Nat.lt_of_lt_of_le (head_lt hs b (by simp))
        (le_lastKey (b :: t) hrest b (by simp)))
    · exact le_lastKey (b :: t) hrest x hx

-- The last key of a nonempty run is the key of one of its entries.
theorem lastKey_mem (s : List Entry) (hs : s ≠ []) : ∃ y ∈ s, y.1 = lastKey s :=
  -- The last entry is in the run, and its key is the last key.
  ⟨s.getLast hs, List.getLast_mem hs, by simp [lastKey, List.getLast?_eq_getLast s hs]⟩

-- Dropping the entries at most a sorted run's last key, from the run followed
-- by entries above it, leaves exactly those entries: the seek past `last`.
theorem seek_past (s B : List Entry) (hs : s ≠ []) (h : Sorted (s ++ B)) :
    (s ++ B).dropWhile (fun e => decide (e.1 ≤ lastKey s)) = B := by
  -- The run is sorted, and everything after it is above its last key.
  obtain ⟨hss, _, hlt⟩ := sorted_append h
  obtain ⟨y, hy, hyk⟩ := lastKey_mem s hs
  have hle := le_lastKey s hss
  -- Every entry of the run is dropped.
  have hdrop : ∀ (t : List Entry), (∀ x ∈ t, x.1 ≤ lastKey s) →
      (t ++ B).dropWhile (fun e => decide (e.1 ≤ lastKey s)) =
        B.dropWhile (fun e => decide (e.1 ≤ lastKey s)) := by
    intro t ht
    induction t with
    | nil => rfl
    | cons a t ih =>
      simp only [List.cons_append, List.dropWhile_cons, decide_eq_true_eq]
      rw [if_pos (ht a (by simp))]
      exact ih (fun x hx => ht x (by simp [hx]))
  rw [hdrop s hle]
  -- The first entry after it is above its last key, so the drop stops there.
  cases B with
  | nil => rfl
  | cons b B =>
    have hb : lastKey s < b.1 := by rw [← hyk]; exact hlt y hy b (by simp)
    simp [List.dropWhile_cons, Nat.not_le.2 hb]

-- When no local entry is below a held run's first key, what is left of the
-- local entries starts with the run.
theorem held_front {L0 C ls s : List Entry} (hL : Sorted L0) (hC : L0 = C ++ ls)
    (hlt : ∀ x ∈ C, ∀ y ∈ s, x.1 < y.1) (hs : s ≠ []) (hin : s <:+: L0)
    (hge : ∀ x ∈ ls.head?, ¬ x.1 < firstKey s) : ∃ B, ls = s ++ B := by
  -- The run is ahead of the cursor: `ls = G ++ s ++ B`.
  obtain ⟨G, B, hG⟩ := infix_rest hs (hC ▸ hin) hlt
  -- What is left of the local entries is sorted.
  have hls : Sorted ls := (sorted_append (hC ▸ hL)).2.1
  cases G with
  | nil => exact ⟨B, by simpa using hG.symm⟩
  | cons g G =>
    -- An entry before the run would be below the run's first key.
    cases s with
    | nil => exact absurd rfl hs
    | cons s0 s' =>
      rw [← hG] at hls hge
      have := head_lt hls s0 (by simp)
      exact absurd this (by simpa [firstKey] using hge g (by simp))

-- A peer subtree's children hold its entries, and the held ones among them are
-- nonempty runs of local entries.
structure Store (content : Nat → List Entry) (kids : Nat → List Pend) (L0 : List Entry) : Prop where
  -- The children's entries are the subtree's, in order.
  hk : ∀ h, flat content (kids h) = content h
  -- `Local::first_key_of` marks a child held only if the local root reaches it.
  hheld : ∀ h s, Pend.held s ∈ kids h → s ≠ [] ∧ s <:+: L0

-- The flat entries of an append.
theorem flat_append (content : Nat → List Entry) (p q : List Pend) :
    flat content (p ++ q) = flat content p ++ flat content q := by
  -- One piece at a time.
  induction p with
  | nil => rfl
  | cons e p ih => cases e <;> simp [flat, ih, List.append_assoc]

/-- One step keeps the promise: what it reports, then the reference report of
what is left, is the reference report of what was there before; and the
invariant still holds. -/
theorem step_keeps {content kids L0} (st : Store content kids L0) (hL : Sorted L0)
    {ls q out ls' q'} (hi : Inv content L0 ls q) (hs : Step kids ls q out ls' q') :
    out ++ mergeDiff ls' (flat content q') = mergeDiff ls (flat content q) ∧
      Inv content L0 ls' q' := by
  obtain ⟨⟨C, hC, hCq⟩, hq, hheld⟩ := hi
  cases hs with
  | localOnly x ls =>
    -- Nothing of the peer's is left: the reference reports `x` as local only.
    refine ⟨by simp [flat, mergeDiff], ⟨C ++ [x], by simp [hC], by simp [flat]⟩, hq, hheld⟩
  | entryLess x ls r q h =>
    -- `x` is below the next peer entry: the reference reports it local only.
    refine ⟨by simp [flat, mergeDiff, h], ⟨C ++ [x], by simp [hC], ?_⟩, hq, hheld⟩
    intro y hy z hz
    rcases List.mem_append.1 hy with hy | hy
    · exact hCq y hy z hz
    · simp at hy; subst hy
      simp only [flat, List.mem_cons] at hz
      rcases hz with rfl | hz
      · exact h
      · exact Nat.lt_trans h (head_lt hq z hz)
  | entryGreater ls r q h =>
    -- `r` is below the next local entry, or there is none: the reference
    -- reports it as the peer's only.
    refine ⟨?_, ⟨C, hC, fun x hx y hy => hCq x hx y (by simp [flat, hy])⟩,
      (List.pairwise_cons.1 hq).2, fun s hs => hheld s (by simp [hs])⟩
    cases ls with
    | nil => simp [flat, mergeDiff]
    | cons x ls =>
      have hrx : r.1 < x.1 := h x (by simp)
      simp [flat, mergeDiff, hrx, Nat.not_lt.2 (Nat.le_of_lt hrx)]
  | entryEqual x ls r q h =>
    -- The same key: the reference reports it when the values differ.
    refine ⟨?_, ⟨C ++ [x], by simp [hC], ?_⟩, (List.pairwise_cons.1 hq).2,
      fun s hs => hheld s (by simp [hs])⟩
    · simp only [flat]
      rw [mergeDiff]
      simp [h]
    · intro y hy z hz
      rcases List.mem_append.1 hy with hy | hy
      · exact hCq y hy z (by simp [flat, hz])
      · simp at hy; subst hy
        rw [h]; exact head_lt hq z hz
  | gap x ls s q h =>
    -- The gap: `x` is below the held run's first entry, so the reference
    -- reports it local only.
    obtain ⟨hne, _⟩ := hheld s (by simp)
    cases s with
    | nil => exact absurd rfl hne
    | cons s0 s' =>
      have h0 : x.1 < s0.1 := by simpa [firstKey] using h
      refine ⟨by simp [flat, mergeDiff, h0], ⟨C ++ [x], by simp [hC], ?_⟩, hq, hheld⟩
      intro y hy z hz
      rcases List.mem_append.1 hy with hy | hy
      · exact hCq y hy z hz
      · simp at hy; subst hy
        simp only [flat, List.cons_append, List.mem_cons] at hz
        rcases hz with rfl | hz
        · exact h0
        · exact Nat.lt_trans h0 (head_lt (by simpa [flat] using hq) z hz)
  | skip ls s p h =>
    -- The skip: what is left of the local entries starts with the run, whose
    -- entries the peer has too, so neither side reports them.
    obtain ⟨hne, hin⟩ := hheld s (by simp)
    have hlt : ∀ x ∈ C, ∀ y ∈ s, x.1 < y.1 :=
      fun x hx y hy => hCq x hx y (by simp [flat, hy])
    obtain ⟨B, rfl⟩ := held_front hL hC hlt hne hin h
    have hsB : Sorted (s ++ B) := (sorted_append (hC ▸ hL)).2.1
    rw [seek_past s B hne hsB]
    have hq' := hq
    simp only [flat] at hq'
    refine ⟨by simp [flat, mergeDiff_append_same], ⟨C ++ s, by simp [hC], ?_⟩,
      (sorted_append hq').2.1, fun t ht => hheld t (by simp [ht])⟩
    intro x hx y hy
    rcases List.mem_append.1 hx with hx | hx
    · exact hCq x hx y (by simp [flat, hy])
    · exact (sorted_append hq').2.2 x hx y hy
  | open_ ls p h q =>
    -- Opening a subtree leaves the peer entries it stands for alone.
    have hflat : flat content (p ++ kids h ++ q) = flat content (p ++ .read h :: q) := by
      rw [List.append_assoc, flat_append, flat_append, flat_append, st.hk]; rfl
    refine ⟨by rw [List.nil_append, hflat], ⟨C, hC, by rw [hflat]; exact hCq⟩, by rw [hflat]; exact hq, ?_⟩
    intro s hs
    rcases List.mem_append.1 hs with hs | hs
    · rcases List.mem_append.1 hs with hs | hs
      · exact hheld s (by simp [hs])
      · exact st.hheld h s hs
    · exact hheld s (by simp [hs])

/-- Every run of the walk to its end reports the reference report of the local
entries and the peer entries it started with. -/
theorem run_eq {content kids L0} (st : Store content kids L0) (hL : Sorted L0) :
    ∀ {ls q out}, Inv content L0 ls q → Run kids ls q out →
      out = mergeDiff ls (flat content q) := by
  -- One step at a time, keeping the promise of `step_keeps`.
  intro ls q out hi hr
  induction hr with
  | done => simp [flat, mergeDiff]
  | step hs _ ih =>
    obtain ⟨heq, hi'⟩ := step_keeps st hL hi hs
    rw [ih hi', heq]

/-- The walk from its start (`RemoteWalk::new`): the local tree's entries and
the peer's root to read. Whenever it ends, it reports exactly what `diff()`
reports for the two trees, which `mergeDiff_spec` shows is the keys whose
values differ. -/
theorem walk_eq_diff {content kids L0} (st : Store content kids L0) (hL : Sorted L0)
    (root : Nat) (hR : Sorted (content root)) (out : List Diff)
    (hr : Run kids L0 [.read root] out) : out = mergeDiff L0 (content root) := by
  -- At the start nothing is consumed and nothing is held.
  have hi : Inv content L0 L0 [.read root] :=
    ⟨⟨[], by simp, by simp⟩, by simpa [flat] using hR, by simp⟩
  simpa [flat] using run_eq st hL hi hr

-- A peer level, as the node checks see it: each child's entries are sorted,
-- above the previous child's last key (`Fault::BelowLower`), and end at the
-- key its parent holds for it (`Fault::LastKey`).
def Checked : Nat → List (List Entry) → Prop
  -- No child left: nothing to check.
  | _, [] => True
  -- A child: sorted, nonempty, every key above `lower`, and the rest checked
  -- above this child's last key.
  | lower, c :: cs => Sorted c ∧ c ≠ [] ∧ (∀ x ∈ c, lower < x.1) ∧ Checked (lastKey c) cs

/-- The checks are enough: the entries of a checked level, child after child,
are sorted, and all above the level's lower bound. -/
theorem sortedFlatten : ∀ (lower : Nat) (cs : List (List Entry)), Checked lower cs →
    Sorted cs.flatten ∧ ∀ x ∈ cs.flatten, lower < x.1
  -- An empty level holds nothing.
  | _, [], _ => by simp [Sorted]
  -- A child, then the rest: the child is sorted, the rest is above its last
  -- key, so above each of its entries.
  | lower, c :: cs, ⟨hc, hne, hlow, hrest⟩ => by
    obtain ⟨hs, habove⟩ := sortedFlatten (lastKey c) cs hrest
    refine ⟨?_, ?_⟩
    · simp only [List.flatten_cons, Sorted]
      refine List.pairwise_append.2 ⟨hc, hs, ?_⟩
      intro x hx y hy
      exact Nat.lt_of_le_of_lt (le_lastKey c hc x hx) (habove y hy)
    · intro x hx
      simp only [List.flatten_cons, List.mem_append] at hx
      rcases hx with hx | hx
      · exact hlow x hx
      · obtain ⟨y, hy, hyk⟩ := lastKey_mem c hne
        exact Nat.lt_trans (hlow y hy) (hyk ▸ habove x hx)

end ProllyRemoteWalk
