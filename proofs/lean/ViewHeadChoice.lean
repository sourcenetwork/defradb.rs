import ViewCid

/-!
# Which competing group head a node serves

The story. A view's input group is a little history of versions, and two
nodes can each write a new version on top of the same one. Until a merged
version arrives, a node that holds both heads must serve the view items of
exactly one of them. Every node must pick the same one, or their position
keys hold different items and their view-level trees never reach equal roots.

Who acts: any node holding a group's head set. What can happen: the heads
arrive in any order, and the node folds over them in whatever order its head
key lists them. What must never happen: two nodes, or one node twice, pick a
different head from the same set of heads.

The rule (#3647, "Merging and replication"): the head with the higher
priority (its height in the group's history) wins; at equal priority, the
head whose CID is greater wins, comparing the CIDs as binary bytes, bytewise
and unsigned, a shorter prefix first, as Rust compares byte slices. We prove:

* the rule is a strict total order on heads (`beats_irrefl`, `beats_trans`,
  `beats_total`, `beats_asymm`);
* the fold that picks a head returns a head of the set that beats every other
  one (`choose_mem`, `choose_wins`);
* so the pick depends only on which heads are in the set, never on the order
  they are listed or arrived in (`choose_same_members`);
* the string form of a CID (multibase `b` and base32) sorts differently from
  its binary bytes on some pair (`string_order_differs`), so comparing strings
  would break the rule's agreement with the parent order the blocks use.

The Rust this models: the head-choice step of serving the winner,
`crates/database/views/src/single/winner.rs` (`choose_head`, which
`serve_winner`'s callers use; `admit_versions` in
`crates/database/views/src/sync/admit.rs` picks with it whichever order
versions arrive in).
Existing code it follows: the LWW tie-break in
`crates/building-blocks/crdt/src/field/lww.rs` (`LwwField`), and the binary
CID order the head set operand keeps in
`crates/engine/storage/src/backends/regolith/merge/head_set.rs` (`fold`).
-/

namespace ViewHeadChoice

/-! ## Binary CID order -/

-- A CID's binary form is a list of bytes; each byte is a natural number.
abbrev Bytes := List Nat

/-- `bytesLt a b` says `a` sorts strictly before `b` as unsigned bytes: the
    first differing byte decides, and a proper prefix sorts first. -/
def bytesLt : Bytes → Bytes → Bool
  -- Two empty strings are equal, so neither is before the other.
  | [], [] => false
  -- The empty string is a proper prefix of any non-empty one, so it is first.
  | [], _ :: _ => true
  -- A non-empty string never sorts before the empty one.
  | _ :: _, [] => false
  -- Compare the first bytes; if they are equal, compare what follows.
  | a :: as, b :: bs => decide (a < b) || (decide (a = b) && bytesLt as bs)

/-- No byte string sorts before itself. -/
theorem bytesLt_irrefl : ∀ a : Bytes, bytesLt a a = false
  -- The empty string is not before itself.
  | [] => rfl
  -- The first bytes tie, so it comes down to the rest, which is not before itself.
  | x :: xs => by simp [bytesLt, bytesLt_irrefl xs]

/-- If `a` is before `b` and `b` before `c`, then `a` is before `c`. -/
theorem bytesLt_trans : ∀ a b c : Bytes,
    bytesLt a b = true → bytesLt b c = true → bytesLt a c = true
  -- `a` empty: it is before any non-empty `c`, and `c` cannot be empty after `b`.
  | [], b, [] => by intro _ h; cases b <;> simp [bytesLt] at h
  -- `a` empty, `c` non-empty: empty is first.
  | [], _, _ :: _ => by intro _ _; rfl
  -- `a` non-empty, `b` empty: `a` is never before the empty string.
  | _ :: _, [], _ => by intro h; simp [bytesLt] at h
  -- `b` non-empty, `c` empty: `b` is never before the empty string.
  | _ :: _, _ :: _, [] => by intro _ h; simp [bytesLt] at h
  -- All three non-empty: compare the first bytes, then the rest by induction.
  | x :: xs, y :: ys, z :: zs => by
    -- Unfold one step of each comparison into plain facts about the bytes.
    simp only [bytesLt, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq]
    -- Name the two hypotheses.
    intro h1 h2
    -- `x < y` or (`x = y` and the rest), and the same for `y` and `z`.
    rcases h1 with h1 | ⟨e1, r1⟩ <;> rcases h2 with h2 | ⟨e2, r2⟩
    -- `x < y < z`: the first bytes already decide.
    · exact Or.inl (by omega)
    -- `x < y = z`: still decided by the first bytes.
    · exact Or.inl (by omega)
    -- `x = y < z`: decided by the first bytes.
    · exact Or.inl (by omega)
    -- `x = y = z`: the first bytes tie and the rest is ordered by induction.
    · exact Or.inr ⟨by omega, bytesLt_trans xs ys zs r1 r2⟩

/-- Two different byte strings are always ordered one way or the other. -/
theorem bytesLt_total : ∀ a b : Bytes, a ≠ b → bytesLt a b = true ∨ bytesLt b a = true
  -- Two empty strings are not different.
  | [], [] => by intro h; exact absurd rfl h
  -- The empty string is before any non-empty one.
  | [], _ :: _ => by intro _; exact Or.inl rfl
  -- And any non-empty one is after the empty one.
  | _ :: _, [] => by intro _; exact Or.inr rfl
  -- Both non-empty: the first bytes differ, or the rest does.
  | x :: xs, y :: ys => by
    -- Name the fact that the strings differ.
    intro h
    -- Unfold one step of each comparison.
    simp only [bytesLt, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq]
    -- Either the first bytes are equal or one is smaller.
    by_cases e : x = y
    · -- Equal first bytes: the rests must differ, so induction orders them.
      have hr : xs ≠ ys := by
        -- If the rests were equal too, the strings would be equal.
        intro hr; exact h (by rw [e, hr])
      -- Order the rests and keep the tie on the first byte.
      rcases bytesLt_total xs ys hr with r | r
      · exact Or.inl (Or.inr ⟨e, r⟩)
      · exact Or.inr (Or.inr ⟨e.symm, r⟩)
    · -- Different first bytes: the smaller one decides.
      by_cases l : x < y
      · exact Or.inl (Or.inl l)
      · exact Or.inr (Or.inl (by omega))

/-- Being before is one-way: `a` before `b` means `b` is not before `a`. -/
theorem bytesLt_asymm (a b : Bytes) (h : bytesLt a b = true) : bytesLt b a = false := by
  -- If both held, `a` would be before itself, which it never is.
  cases h2 : bytesLt b a
  · rfl
  · have := bytesLt_trans a b a h h2
    rw [bytesLt_irrefl] at this
    exact absurd this (by decide)

/-! ## The head order -/

/-- A group head: its priority (height in the group's history) and its CID's
    binary bytes. Both are fixed in the head's header block. -/
structure Head where
  -- The head's height in the group's history.
  priority : Nat
  -- The head's CID, as binary bytes.
  cid : Bytes
  deriving DecidableEq

/-- `beats h k`: head `h` is preferred over head `k`. Higher priority wins;
    at equal priority the greater binary CID wins. -/
def beats (h k : Head) : Bool :=
  -- Higher priority wins outright.
  decide (k.priority < h.priority) ||
    -- At equal priority, the greater CID (in binary byte order) wins.
    (decide (h.priority = k.priority) && bytesLt k.cid h.cid)

/-- No head beats itself. -/
theorem beats_irrefl (h : Head) : beats h h = false := by
  -- Neither its priority nor its CID is greater than its own.
  simp [beats, bytesLt_irrefl]

/-- The order is transitive: if `a` beats `b` and `b` beats `c`, `a` beats `c`. -/
theorem beats_trans (a b c : Head) :
    beats a b = true → beats b c = true → beats a c = true := by
  -- Unfold the rule into facts about priorities and CIDs.
  simp only [beats, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq]
  -- Name the two hypotheses.
  intro h1 h2
  -- Each is "higher priority" or "equal priority and greater CID".
  rcases h1 with h1 | ⟨e1, r1⟩ <;> rcases h2 with h2 | ⟨e2, r2⟩
  -- Strictly rising priorities: `a`'s is the highest.
  · exact Or.inl (by omega)
  -- `a` higher than `b`, `b` equal to `c`: `a` is higher than `c`.
  · exact Or.inl (by omega)
  -- `a` equal to `b`, `b` higher than `c`: `a` is higher than `c`.
  · exact Or.inl (by omega)
  -- All equal: the CIDs decide, and CID order is transitive.
  · exact Or.inr ⟨by omega, bytesLt_trans c.cid b.cid a.cid r2 r1⟩

/-- Of two different heads, one always beats the other. -/
theorem beats_total (a b : Head) (h : a ≠ b) : beats a b = true ∨ beats b a = true := by
  -- Unfold the rule.
  simp only [beats, Bool.or_eq_true, Bool.and_eq_true, decide_eq_true_eq]
  -- Either the priorities are equal or one is higher.
  by_cases e : a.priority = b.priority
  · -- Equal priorities: the heads differ, so their CIDs must differ.
    have hc : a.cid ≠ b.cid := by
      -- Equal priority and equal CID would make them the same head.
      intro hc
      apply h
      cases a; cases b
      simp_all
    -- The CIDs are ordered one way or the other.
    rcases bytesLt_total a.cid b.cid hc with r | r
    · exact Or.inr (Or.inr ⟨e.symm, r⟩)
    · exact Or.inl (Or.inr ⟨e, r⟩)
  · -- Different priorities: the higher one wins.
    by_cases l : b.priority < a.priority
    · exact Or.inl (Or.inl l)
    · exact Or.inr (Or.inl (by omega))

/-- The order is one-way: if `a` beats `b`, `b` does not beat `a`. -/
theorem beats_asymm (a b : Head) (h : beats a b = true) : beats b a = false := by
  -- If both held, `a` would beat itself.
  cases h2 : beats b a
  · rfl
  · have := beats_trans a b a h h2
    rw [beats_irrefl] at this
    exact absurd this (by decide)

/-! ## Choosing from a head set -/

/-- `wins w h`: `w` is `h` itself or beats it, so `w` is at least as good. -/
def wins (w h : Head) : Prop := h = w ∨ beats w h = true

/-- Being at least as good chains along. -/
theorem wins_trans (a b c : Head) (h1 : wins a b) (h2 : wins b c) : wins a c := by
  -- Unfold both facts.
  unfold wins at *
  -- Either step may be "the same head" or "beats".
  rcases h1 with e1 | b1 <;> rcases h2 with e2 | b2
  -- Both are the same head: `c = b = a`.
  · exact Or.inl (e2.trans e1)
  -- `b = a` and `b` beats `c`: so `a` beats `c`.
  · exact Or.inr (e1 ▸ b2)
  -- `a` beats `b` and `c = b`: so `a` beats `c`.
  · exact Or.inr (e2 ▸ b1)
  -- `a` beats `b` beats `c`: transitivity.
  · exact Or.inr (beats_trans a b c b1 b2)

/-- Keep the better of the head chosen so far and the next one. -/
def better (acc next : Head) : Head :=
  -- Switch only when the next head beats the one held.
  if beats next acc = true then next else acc

/-- The kept head is at least as good as the one held before. -/
theorem better_wins_left (a b : Head) : wins (better a b) a := by
  -- Look at which head was kept.
  unfold better wins
  by_cases hb : beats b a = true
  · -- The next head beat the held one.
    rw [if_pos hb]
    exact Or.inr hb
  · -- The held head was kept: it is itself.
    rw [if_neg hb]
    exact Or.inl rfl

/-- The kept head is at least as good as the next one. -/
theorem better_wins_right (a b : Head) : wins (better a b) b := by
  -- Look at which head was kept.
  unfold better wins
  by_cases hn : beats b a = true
  · -- The next head was kept: it is itself.
    rw [if_pos hn]
    exact Or.inl rfl
  · -- The held head was kept; the heads are equal or the held one beats it.
    rw [if_neg hn]
    by_cases e : b = a
    · exact Or.inl e
    · rcases beats_total a b (fun h => e h.symm) with r | r
      · exact Or.inr r
      · exact absurd r hn

/-- The kept head is one of the two. -/
theorem better_cases (a b : Head) : better a b = a ∨ better a b = b := by
  -- Either branch returns one of its inputs.
  unfold better
  by_cases hb : beats b a = true
  · rw [if_pos hb]; exact Or.inr rfl
  · rw [if_neg hb]; exact Or.inl rfl

/-- Folding `better` over a list from a starting head gives a head that is the
    start or in the list, and at least as good as the start and every listed head. -/
theorem foldl_better : ∀ (t : List Head) (acc : Head),
    (t.foldl better acc = acc ∨ t.foldl better acc ∈ t) ∧
    wins (t.foldl better acc) acc ∧
    ∀ h ∈ t, wins (t.foldl better acc) h
  -- Nothing to fold: the result is the start itself.
  | [], acc => ⟨Or.inl rfl, Or.inl rfl, by intro h hh; cases hh⟩
  -- One more head `x`: fold from `better acc x`, and use induction.
  | x :: t, acc => by
    -- What induction says about the fold from the kept head.
    obtain ⟨hm, hw, hall⟩ := foldl_better t (better acc x)
    -- The fold over `x :: t` from `acc` is the fold over `t` from `better acc x`.
    simp only [List.foldl]
    refine ⟨?_, ?_, ?_⟩
    · -- Where the result comes from: the kept head (`acc` or `x`), or `t`.
      rcases hm with hm | hm
      · rcases better_cases acc x with c | c
        · exact Or.inl (hm.trans c)
        · exact Or.inr (by rw [hm, c]; simp)
      · exact Or.inr (List.mem_cons.mpr (Or.inr hm))
    · -- At least as good as the kept head, which is at least as good as `acc`.
      exact wins_trans _ _ _ hw (better_wins_left acc x)
    · -- Every head of `x :: t`: `x` through the kept head, the rest by induction.
      intro h hh
      rcases List.mem_cons.mp hh with e | e
      · rw [e]; exact wins_trans _ _ _ hw (better_wins_right acc x)
      · exact hall h e

/-- Choose the head to serve from a head set listed in any order. -/
def choose : List Head → Option Head
  -- No heads: nothing to serve.
  | [] => none
  -- Start from the first listed head and keep the better one each step.
  | h :: t => some (t.foldl better h)

/-- The chosen head is one of the heads. -/
theorem choose_mem (l : List Head) (w : Head) (h : choose l = some w) : w ∈ l := by
  -- An empty set chooses nothing.
  cases l with
  | nil => cases h
  | cons x t =>
    -- The choice is the fold; it is the first head or one of the rest.
    simp only [choose, Option.some.injEq] at h
    subst h
    rcases (foldl_better t x).1 with e | e
    · rw [e]; simp
    · exact List.mem_cons.mpr (Or.inr e)

/-- The chosen head beats every other head of the set. -/
theorem choose_wins (l : List Head) (w : Head) (h : choose l = some w) :
    ∀ k ∈ l, wins w k := by
  -- An empty set chooses nothing.
  cases l with
  | nil => cases h
  | cons x t =>
    -- The choice is the fold, at least as good as the first head and the rest.
    simp only [choose, Option.some.injEq] at h
    subst h
    intro k hk
    rcases List.mem_cons.mp hk with e | e
    · rw [e]; exact (foldl_better t x).2.1
    · exact (foldl_better t x).2.2 k e

/-- A set has at most one head that beats every other head in it. -/
theorem best_unique (l : List Head) (w v : Head) (hw : w ∈ l) (hv : v ∈ l)
    (bw : ∀ k ∈ l, wins w k) (bv : ∀ k ∈ l, wins v k) : w = v := by
  -- `w` is at least as good as `v`, and `v` at least as good as `w`.
  rcases bw v hv with e | b1
  · exact e.symm
  · rcases bv w hw with e | b2
    · exact e
    · -- Each beating the other contradicts the one-way order.
      rw [beats_asymm w v b1] at b2
      exact absurd b2 (by decide)

/-- **The pick depends only on the set.** Two listings of the same heads, in any
    order and with any repeats, choose the same head. So the order blocks
    arrived in, or the order a head key lists them in, never matters. -/
theorem choose_same_members (l₁ l₂ : List Head) (same : ∀ x, x ∈ l₁ ↔ x ∈ l₂) :
    choose l₁ = choose l₂ := by
  -- Split on whether the first listing is empty.
  cases l₁ with
  | nil =>
    -- Then the second has no members either, so both choose nothing.
    cases l₂ with
    | nil => rfl
    | cons y t => exact absurd ((same y).mpr (by simp)) (by simp)
  | cons x t =>
    -- The second listing holds `x`, so it is not empty either.
    cases l₂ with
    | nil => exact absurd ((same x).mp (by simp)) (by simp)
    | cons y s =>
      -- Name both choices.
      cases c1 : choose (x :: t) with
      | none => simp [choose] at c1
      | some w =>
        cases c2 : choose (y :: s) with
        | none => simp [choose] at c2
        | some v =>
          -- Each choice is a member of both listings and beats every member.
          have wm := choose_mem _ w c1
          have vm := choose_mem _ v c2
          have bw := choose_wins _ w c1
          have bv := choose_wins _ v c2
          -- So both are the one best head of the same set.
          rw [best_unique (x :: t) w v wm ((same v).mpr vm) bw
            (fun k hk => bv k ((same k).mp hk))]

/-! ## Why binary bytes and not the string form -/

/-- The 8 bits of a byte, most significant first. -/
def bits8 (b : Nat) : List Nat :=
  -- Each bit is the byte divided by its place value, modulo 2.
  [b / 128 % 2, b / 64 % 2, b / 32 % 2, b / 16 % 2, b / 8 % 2, b / 4 % 2, b / 2 % 2, b % 2]

/-- All the bits of a byte string, in order. -/
def toBits : Bytes → List Nat
  -- No bytes, no bits.
  | [] => []
  -- A byte's bits, then the rest.
  | b :: bs => bits8 b ++ toBits bs

/-- The value of five bits, most significant first. -/
def val5 (a b c d e : Nat) : Nat := 16 * a + 8 * b + 4 * c + 2 * d + e

/-- Cut the bits into 5-bit groups, padding the last one with zeros. -/
def groups5 : List Nat → List Nat
  -- Five bits make one group; continue with the rest.
  | a :: b :: c :: d :: e :: rest => val5 a b c d e :: groups5 rest
  -- No bits left: no more groups.
  | [] => []
  -- One to four bits left: one last group, padded with zeros.
  | [a] => [val5 a 0 0 0 0]
  | [a, b] => [val5 a b 0 0 0]
  | [a, b, c] => [val5 a b c 0 0]
  | [a, b, c, d] => [val5 a b c d 0]

/-- The lowercase base32 alphabet as ASCII codes: `a`..`z` for 0..25 (97..122),
    then `2`..`7` for 26..31 (50..55). -/
def alphabet (i : Nat) : Nat := if i < 26 then 97 + i else 24 + i

/-- A CID's string form: the multibase prefix `b` (98), then base32 without padding. -/
def base32 (bytes : Bytes) : Bytes := 98 :: (groups5 (toBits bytes)).map alphabet

/-- The alphabet is not in ASCII order: `z` (25) comes before `2` (26) in
    base32 but after it in ASCII. -/
theorem alphabet_not_monotone : alphabet 26 < alphabet 25 := by decide

/-- The binary bytes of a whole CIDv1 (version 1, dag-cbor `0x71`, sha2-256 `0x12`, length
    `0x20`) whose 32-byte digest starts `0x00, 0x00`, and is zeros after that. -/
def cidLow : Bytes := [1, 0x71, 0x12, 0x20, 0x00, 0x00] ++ List.replicate 30 0
-- The same, with a greater second digest byte, `0xD0`, whose first five bits are 26.
def cidHigh : Bytes := [1, 0x71, 0x12, 0x20, 0x00, 0xD0] ++ List.replicate 30 0

/-- Both are whole CIDs a view block could have, not cut-off ones: each is exactly the binary
    form of a valid CIDv1 with a 32-byte digest. -/
theorem cidLow_cidHigh_are_cids :
    cidLow = (ViewCid.CidBin.mk 1 0x71 0x12 (List.replicate 32 0)).bytes ∧
      cidHigh = (ViewCid.CidBin.mk 1 0x71 0x12 (0x00 :: 0xD0 :: List.replicate 30 0)).bytes := by
  -- Each of the four numbers is below 128, so it is one byte.
  constructor <;> simp [cidLow, cidHigh, ViewCid.CidBin.bytes, ViewCid.leb, List.replicate]

/-- **The two orders disagree.** In binary, `cidLow` is before `cidHigh`;
    in string form, `cidHigh` is before `cidLow`, because its 5-bit group 26
    prints as `2`, which ASCII puts before `a`. A node comparing strings would
    pick the other head from a node comparing bytes. -/
theorem string_order_differs :
    bytesLt cidLow cidHigh = true ∧ bytesLt (base32 cidHigh) (base32 cidLow) = true := by
  -- Both comparisons are computed on concrete bytes.
  decide

end ViewHeadChoice
