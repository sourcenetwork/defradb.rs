import Std

/-!

# `PieceSplice`: splicing a new value keeps the cut of the whole

Who acts: the editor, who holds an old value already cut into pieces and makes a
new value `old[..at] ++ new ++ old[resume..]`; the cutter, which cuts a stream
into pieces by its content — each piece closes where the bytes around it say,
looking at the piece's own bytes and at most two bytes after it.

The story. A value is a stream of bytes cut into pieces: the first piece ends
where the cutting rule closes it, and the rest of the stream is cut the same
way (`cut`). The splice does not cut the whole new value again. It keeps the
old pieces that end at least two bytes before the change (`keep`), feeds the
bytes from there on through the cutter, and once the piece the cutter holds
starts where an old piece started and holds old bytes only, it keeps every old
piece from there on (`PieceSplice::rest`). What it returns must be exactly the
cut of the whole new value — the same list of pieces, byte for byte.

What must never happen:

* the spliced list is not the cut of the whole new value, so a peer holding the
  new bytes names different pieces than a node that cuts them from scratch;
* a byte is dropped or repeated: the kept pieces joined to the rest of the cut
  are not the new value's own bytes;
* a piece is kept whose closing byte lies inside the changed bytes, so the
  kept boundary is not the boundary the new bytes would give;
* a piece is kept that ends so close to the change that the rule looked past it
  into bytes the change removed (`neg_one_byte_is_too_few`).

Rust anchors: `crates/foundation/pieces/src/splice.rs` `PieceSplice::new`,
`PieceSplice::wants`, `PieceSplice::feed`, `PieceSplice::finish`,
`PieceSplice::rest`, and the lookback `LOOKAHEAD`; `scan` in
`crates/foundation/pieces/src/cutter/mod.rs`, which decides where the held
piece ends.

What this file states about that:

* `cut_joins` — the pieces of a cut joined in order are the stream itself.
* `a_piece_far_from_the_change_stays` — a piece whose closing is settled by its
  own bytes and the two after it closes at the same length in any stream that
  agrees with the first `n + 2` bytes.
* `kept_pieces_stay` — a kept piece ending at least two bytes before `at` is
  still a piece of `old[..at] ++ tail`, at the same length: the cut goes on
  after it as it did before.
* `cut_from_a_boundary` — the pieces after some prefix of a cut are the cut of
  the stream from that prefix's length on.
* `splice_is_the_cut` — the splice's answer — the kept pieces, then the pieces
  the cutter closed before it found its footing, then the old pieces from the
  boundary it found — is the cut of the whole new value.
* `neg_one_byte_is_too_few` — keeping a piece that ends one byte before `at`
  gives a different list than the cut of the whole for a rule that waits for
  two bytes after a piece, so the two-byte lookback is needed.

Correspondence note. `Rule` is the cutting rule: any function `close` with the
two properties `inside` (a piece holds at least one byte and no more than the
stream holds) and `near` (whether a piece closes at `n` is seen from the
stream's first `n + 2` bytes). The crate's FastCDC `scan` reads the pair of
bytes at the hash position, so its decision needs the byte after the piece and
a second byte to be there; `PieceSplice::new` keeps the old pieces up to the
piece holding `at - LOOKAHEAD`, `LOOKAHEAD = 2`. `cut` models the cut of the
whole stream by content (`PieceCutter::cut`), not the streaming cutter's
buffering: pushing the stream in slices (`PieceCutter::push`), the piece
maximum, and the gear hash are not modeled — only which boundary the content
rule picks. `old`, `new`, `tail` and `keep` are plain lists of bytes and pieces.

-/

namespace PieceSplice

/-- A byte of a value. -/
abbrev Byte := BitVec 8

/-- The cutting rule: how long the first piece of a stream is, or none when the
    stream ends before a piece closes. -/
structure Rule where
  close : List Byte → Option Nat
  /-- a piece holds at least one byte and only bytes of the stream -/
  inside : ∀ s n, close s = some n → 0 < n ∧ n ≤ s.length
  /-- whether a piece closes at `n` is seen from its bytes and two more -/
  near : ∀ s t n, close s = some n → t.take (n + 2) = s.take (n + 2) → close t = some n

set_option linter.unusedVariables false in
/-- Cut a stream into pieces: the first piece, then the cut of the rest. -/
def cut (R : Rule) (s : List Byte) : List (List Byte) :=
  if _ : s = [] then [] else
    match hc : R.close s with
    | none => [s]
    | some n => s.take n :: cut R (s.drop n)
termination_by s.length
decreasing_by
  have hin := R.inside s n hc
  simp [List.length_drop]
  omega

/-! ## 1. The cut, unfolded at its three cases -/

/-- The cut of the empty stream is no piece. -/
theorem cut_nil (R : Rule) : cut R [] = [] := by
  rw [cut.eq_1]
  simp

/-- A stream that ends before a piece closes is one piece: itself. -/
theorem cut_none (R : Rule) (s : List Byte) (h : s ≠ [])
    (hc : R.close s = none) : cut R s = [s] := by
  rw [cut.eq_1]
  simp only [h, ↓reduceDIte]
  split
  · rfl
  · rename_i n hn
    rw [hc] at hn
    simp at hn

/-- A stream whose first piece closes at `n` is that piece, then the cut of
    the bytes after it. -/
theorem cut_some (R : Rule) (s : List Byte) (h : s ≠ [])
    (n : Nat) (hc : R.close s = some n) :
    cut R s = s.take n :: cut R (s.drop n) := by
  rw [cut.eq_1]
  simp only [h, ↓reduceDIte]
  split
  · rename_i hn
    rw [hc] at hn
    simp at hn
  · rename_i m hm
    rw [hc] at hm
    injection hm with hm
    subst hm
    rfl

/-- A cut with a first piece is either one piece (the stream ends before a
    piece closes) or the first piece and the cut of the rest, closed at the
    first piece's length. -/
theorem cut_cons (R : Rule) (s : List Byte) (p : List Byte)
    (more : List (List Byte)) (h : cut R s = p :: more) :
    (R.close s = none ∧ p = s ∧ more = []) ∨
      ∃ n, R.close s = some n ∧ p = s.take n ∧ more = cut R (s.drop n) := by
  by_cases hs : s = []
  · subst hs
    rw [cut_nil] at h
    simp at h
  · rw [cut.eq_1] at h
    simp only [hs, ↓reduceDIte] at h
    split at h
    · rename_i hn
      injection h with hp hm
      exact Or.inl ⟨hn, hp.symm, hm.symm⟩
    · rename_i n hn
      injection h with hp hm
      exact Or.inr ⟨n, hn, hp.symm, hm.symm⟩

/-- A piece that closes at `n` is `n` bytes long, since the rule never closes
    past the stream's end. -/
theorem take_length_of_close (R : Rule) (s : List Byte) (n : Nat)
    (hc : R.close s = some n) : (s.take n).length = n := by
  have hin := R.inside s n hc
  rw [List.length_take]
  omega

/-- The pieces after the first of a cut are the cut of the stream from that
    first piece's length on, so the first piece is the stream's own prefix. -/
theorem cut_tail (R : Rule) (s : List Byte) (p : List Byte)
    (more : List (List Byte)) (h : cut R s = p :: more) :
    s.take p.length = p ∧ more = cut R (s.drop p.length) := by
  rcases cut_cons R s p more h with ⟨hnone, hp, hmore⟩ | ⟨n, hc, hp, hmore⟩
  · refine ⟨?_, ?_⟩
    · rw [hp, List.take_length]
    · rw [hmore, ← hp, List.drop_length]
      exact (cut_nil R).symm
  · rw [hp, hmore, take_length_of_close R s n hc]
    exact ⟨rfl, rfl⟩

/-! ## 2. The pieces joined are the stream -/

/-- The pieces of a cut, joined in order, are the stream itself: no byte is
    dropped and none appears twice. -/
theorem cut_joins (R : Rule) (s : List Byte) : (cut R s).flatten = s := by
  induction s using cut.induct R with
  | case1 => simp [cut_nil]
  | case2 x hx hc => simp [cut_none R x hx hc]
  | case3 x hx n hc ih =>
      rw [cut_some R x hx n hc, List.flatten_cons, ih, List.take_append_drop]

/-! ## 3. A piece settled by its bytes and the two after it stays -/

/-- A piece's own bytes and the two after it are not empty: a closed piece
    starts with at least one byte. -/
theorem take_ne_nil (R : Rule) (s : List Byte) {n : Nat}
    (hc : R.close s = some n) : s.take (n + 2) ≠ [] := by
  intro h
  have hlen : (s.take (n + 2)).length = 0 := by simp [h]
  rw [List.length_take] at hlen
  have hin := R.inside s n hc
  omega

/-- A piece whose closing is settled by its own bytes and the two after it
    closes at the same length in any stream that agrees with the first `n + 2`
    bytes, so the cut of that stream starts with the same piece. -/
theorem a_piece_far_from_the_change_stays (R : Rule) (s t : List Byte) (n : Nat)
    (hc : R.close s = some n) (ht : t.take (n + 2) = s.take (n + 2)) :
    cut R t = s.take n :: cut R (t.drop n) := by
  have hn : t ≠ [] := by
    intro h
    rw [h] at ht
    exact take_ne_nil R s hc ht.symm
  have hclose : R.close t = some n := R.near s t n hc ht
  rw [cut_some R t hn n hclose]
  have htake : t.take n = s.take n := by
    have := congrArg (List.take n) ht
    rw [List.take_take, List.take_take] at this
    have h1 : min n (n + 2) = n := by omega
    rw [h1] at this
    exact this
  rw [htake]

/-- Taking `k` bytes of a stream and appending anything keeps the same first
    `k` bytes, as long as the stream holds `k`. -/
theorem take_append_tail_eq (s tail : List Byte) (k : Nat)
    (hk : k ≤ s.length) :
    (s.take k ++ tail).take k = s.take k := by
  rw [List.take_append_of_le_length]
  · rw [List.take_take]
    have : min k k = k := by omega
    rw [this]
  · rw [List.length_take]
    omega

/-! ## 4. Kept pieces stay where they were -/

/-- A piece ending at least two bytes before `pos` is still a piece of
    `s.take pos ++ tail` at the same length, so the cut of the new stream goes
    on from it exactly as the old cut did. -/
theorem kept_pieces_stay (R : Rule) (keep : List (List Byte)) :
    ∀ (rest : List (List Byte)) (s : List Byte) (pos : Nat),
      keep ++ rest = cut R s →
      keep.flatten.length + 2 ≤ pos →
      pos ≤ s.length →
      ∀ tail, cut R (s.take pos ++ tail) =
        keep ++ cut R ((s.take pos ++ tail).drop keep.flatten.length) := by
  induction keep with
  | nil =>
      intro rest s pos _ _ _ tail
      simp
  | cons p ps ih =>
      intro rest s pos hkeep hfar hpos tail
      rw [List.cons_append] at hkeep
      have hp : cut R s = p :: (ps ++ rest) := hkeep.symm
      have htail := cut_tail R s p (ps ++ rest) hp
      have hlen : (p :: ps).flatten.length = p.length + ps.flatten.length := by
        rw [List.flatten_cons, List.length_append]
      have hclose : R.close s = some p.length := by
        rcases cut_cons R s p (ps ++ rest) hp with ⟨hnone, hps, _⟩ | ⟨n, hc, hpt, _⟩
        · exfalso
          have hge : s.length ≤ (s :: ps).flatten.length := by
            rw [List.flatten_cons, List.length_append]
            omega
          rw [hps] at hfar
          omega
        · rw [hpt, take_length_of_close R s n hc]
          exact hc
      have hnear : (s.take pos ++ tail).take (p.length + 2)
          = s.take (p.length + 2) := by
        have h1 : p.length + 2 ≤ pos := by omega
        have h2 : p.length + 2 ≤ s.length := by omega
        rw [List.take_append_of_le_length]
        · rw [List.take_take]
          have h3 : min (p.length + 2) pos = p.length + 2 := by omega
          rw [h3]
        · rw [List.length_take]
          omega
      rw [a_piece_far_from_the_change_stays R s (s.take pos ++ tail) p.length hclose hnear]
      rw [htail.1]
      have hdrop : (s.take pos ++ tail).drop p.length
          = (s.drop p.length).take (pos - p.length) ++ tail := by
        rw [List.drop_append_of_le_length]
        · rw [List.drop_take]
        · rw [List.length_take]
          omega
      rw [hdrop]
      have hfar' : ps.flatten.length + 2 ≤ pos - p.length := by omega
      have hpos' : pos - p.length ≤ (s.drop p.length).length := by
        rw [List.length_drop]
        omega
      rw [ih rest (s.drop p.length) (pos - p.length) htail.2 hfar' hpos' tail]
      have hcompose :
          ((s.drop p.length).take (pos - p.length) ++ tail).drop ps.flatten.length
          = (s.take pos ++ tail).drop (p :: ps).flatten.length := by
        rw [← hdrop, List.drop_drop, ← hlen]
      rw [hcompose, List.cons_append]

/-! ## 5. Cutting from a boundary of the old cut -/

/-- The pieces after a prefix of a cut are the cut of the stream from the
    prefix's length on: a kept prefix need not be cut again. -/
theorem cut_from_a_boundary (R : Rule) (keep rest : List (List Byte))
    (s : List Byte) (h : keep ++ rest = cut R s) :
    rest = cut R (s.drop keep.flatten.length) := by
  induction keep generalizing s with
  | nil =>
      rw [List.nil_append] at h
      rw [List.flatten_nil, List.length_nil, List.drop_zero]
      exact h
  | cons p ps ih =>
      rw [List.cons_append] at h
      have hp : cut R s = p :: (ps ++ rest) := h.symm
      have htail := cut_tail R s p (ps ++ rest) hp
      have ih' := ih (s.drop p.length) htail.2
      rw [ih']
      have hlen : (p :: ps).flatten.length = p.length + ps.flatten.length := by
        rw [List.flatten_cons, List.length_append]
      rw [hlen, List.drop_drop]

/-! ## 6. The spliced list is the cut of the whole new value -/

/-- The splice's answer is the cut of the whole new value: the pieces kept from
    the old cut, then the pieces the cutter closed while the bytes still came
    from the change, then the old pieces from the first boundary the new bytes
    no longer reach (`front` of the old cut, whose bytes end at `p`). An edit in
    the value's first bytes keeps no piece in front, which `hfar` allows. -/
theorem splice_is_the_cut (R : Rule) (old new : List Byte) (pos resume p : Nat)
    (keep mid later front stay rest : List (List Byte)) (v : List Byte)
    (hv : v = old.take pos ++ new ++ old.drop resume)
    (hkeep : keep ++ rest = cut R old)
    (hfar : keep = [] ∨ keep.flatten.length + 2 ≤ pos)
    (hpos : pos ≤ old.length)
    (hmid : mid ++ later = cut R (v.drop keep.flatten.length))
    (hbytes : (v.drop keep.flatten.length).drop mid.flatten.length = old.drop p)
    (hfront : front ++ stay = cut R old)
    (hp : front.flatten.length = p) :
    cut R v = keep ++ mid ++ stay := by
  have hv' : v = old.take pos ++ (new ++ old.drop resume) := by
    rw [hv, List.append_assoc]
  have h1 : cut R v = keep ++ cut R (v.drop keep.flatten.length) := by
    rcases hfar with hnone | hfar
    · -- Nothing is kept, so everything is cut again.
      rw [hnone]
      simp
    · have h := kept_pieces_stay R keep rest old pos hkeep hfar hpos
        (new ++ old.drop resume)
      rw [← hv'] at h
      exact h
  have h3 := cut_from_a_boundary R mid later (v.drop keep.flatten.length) hmid
  have h4 : cut R (old.drop p) = stay := by
    have hd := cut_from_a_boundary R front stay old hfront
    rw [hp] at hd
    exact hd.symm
  rw [h1, hmid.symm, h3, hbytes, h4, List.append_assoc]

/-! ## 7. One byte of lookback is too few -/

/-- A small cutting rule that waits for two bytes after a piece: a piece closes at
    one byte once the stream holds three. -/
def waitsClose : List Byte → Option Nat
  | _ :: _ :: _ :: _ => some 1
  | _ => none

/-- That rule holds the two properties of a cutting rule. -/
def waits : Rule where
  close := waitsClose
  inside := by
    intro s n h
    match s with
    | [] | [_] | [_, _] => simp [waitsClose] at h
    | _ :: _ :: _ :: _ =>
        simp only [waitsClose, Option.some.injEq] at h
        subst h
        simp
  near := by
    intro s t n hc ht
    match s with
    | [] | [_] | [_, _] => simp [waitsClose] at hc
    | _ :: _ :: _ :: _ =>
        simp only [waitsClose, Option.some.injEq] at hc
        subst hc
        match t with
        | [] | [_] | [_, _] => simp at ht
        | _ :: _ :: _ :: _ => rfl

/-- Cutting the value `[1, 1, 1]` short to two bytes: its first piece ends one byte
    before the new end. Keeping it gives two pieces, and the cut of the whole gives
    one, because the byte the rule waits for is gone. One byte is too few. -/
theorem neg_one_byte_is_too_few :
    cut waits [1, 1, 1] = [[1], [1, 1]] ∧
      [[1]] ++ cut waits (([1, 1, 1] : List Byte).take 2 |>.drop 1)
        ≠ cut waits (([1, 1, 1] : List Byte).take 2) := by
  have one : cut waits [1] = [[1]] := cut_none waits [1] (by decide) rfl
  have two : cut waits [1, 1] = [[1, 1]] := cut_none waits [1, 1] (by decide) rfl
  have three : cut waits [1, 1, 1] = [[1], [1, 1]] := by
    rw [cut_some waits [1, 1, 1] (by decide) 1 rfl]
    show [1] :: cut waits [1, 1] = _
    rw [two]
  refine ⟨three, ?_⟩
  show [[1]] ++ cut waits [1] ≠ cut waits [1, 1]
  rw [one, two]
  decide

end PieceSplice
