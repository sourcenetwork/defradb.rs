import PieceList

/-!

# `PieceRange`: what a value's range read fetches and returns

Who acts: the reader, which holds a value's piece list and asks for a range of its
bytes by an offset and a length; the piece store, which hands back each piece's
bytes from the slice the reader asks for or refuses a piece it does not hold.

The story. A value is the bytes of its pieces, joined in the order its list names
them. A range read is handed an offset and a length, asks the list which pieces
cover those bytes (`Offsets::range`), and walks them in order: it takes the bytes
under the range from the first piece and the last, all of the pieces between, and
nothing from a piece outside the range. What it hands back joins to the value's
bytes over exactly that range.

What must never happen:

* a byte the range asks for is dropped, or handed over twice, so the reader's
  answer is not the value's own bytes over the range;
* a byte outside the range is handed over, so the reader holds bytes it did not
  ask for;
* a piece is read out of list order, so the answer joins the slices backwards;
* a piece whose stored length disagrees with its list entry is answered with the
  shorter bytes as if they were the range, so a read stops early on a false end;
* a piece the range covers is missing and the walk skips past it or ends as if
  the range were complete.

Rust anchors: `crates/engine/storage/src/stores/piece_range.rs`
`ValueRange::chunks`, `ValueRange::size`, `ValueRange::read`, `RangeChunks::next`;
`crates/engine/storage/src/stores/piece_store.rs` `PieceStore::read_range`,
`spanned`; `crates/engine/storage/src/stores/piece_reader.rs` `ValueReader::read`,
`ValueReader::seek`; `crates/foundation/pieces/src/offset.rs` `Offsets::range`,
`Offsets::locate`; `crates/foundation/pieces/src/list.rs` `PieceList::range`,
`PieceList::total_len`, `Region`.

What this file states about that walk:

* `region_lens` — the region this model names over a layout of piece lengths is the
  region the crate names over the same list, so the two arithmetics are one.
* `range_end_is_absolute` — the region's first piece starts its kept bytes at the
  offset, and its last piece stops where the range stops.
* `read_pieces_exact` — the pieces a region reads are exactly the pieces it covers,
  each once, and `read_pieces_ordered` reads them in list order: a range inside one
  piece reads that piece and no other.
* `walk_is_slice` and `stitched_is_taken` — the bytes the walk collects are the
  value's bytes over the range asked for: every byte the range keeps, none it does
  not, in list order, so no piece is repeated and no byte skipped. `stitched` is
  defined by folding over exactly the indices `readPieces` names, and
  `walk_indices_range` shows that fold is the walk over the pieces from the
  region's first piece on, so the theorems speak of the indices the reader visits.

Correspondence note. A piece's bytes are a `List Nat`, one number per byte, and the
model never looks at a byte's value, so every lemma here holds for bytes of any
type. `lens ps` is `PieceList.lens` of the entries naming `ps`'s pieces
(`lens_entries`), so the region lemmas ask the list's own locating theorems
(`locateFrom_absolute`, `region_decompose`, `region_inside`) rather than restating
them. A short piece — stored bytes fewer than its list entry's length — is refused
by `RangeChunks::next` (`RangeError::ShortPiece`), which is why the walk may take
each piece's entry length as the bytes it holds; a missing piece ends the
iteration, so no piece is skipped.

No concurrency is modelled here: the walk is one thread folding over the pieces
under the range, and `PieceStore`'s own model carries the store's retries and
concurrency. This file answers the arithmetic of the fold — which pieces, which
bytes of each, and in what order. It does not model memory: `walk` builds the
whole answer at once, and the crate test checks the reader holds one piece at a
time. -/

namespace PieceRange

open PieceList

/-! ## 1. A value as its pieces' bytes -/

/-- The lengths of a value's pieces, in list order: the layout the region walks. -/
def lens (ps : List (List Nat)) : List Nat := ps.map List.length

/-- The value's bytes: its pieces joined in list order. -/
def whole (ps : List (List Nat)) : List Nat := ps.flatten

/-- How many bytes the pieces hold together: the value's length. -/
def totalBytes (ps : List (List Nat)) : Nat := (lens ps).sum

/-- The bytes before piece `i`: what the pieces before it hold. -/
def pre (ls : List Nat) (i : Nat) : Nat := (ls.take i).sum

/-- Where a range stops: its own end, or the value's end when it runs past it. -/
def stop (ls : List Nat) (o n : Nat) : Nat := ls.sum.min (o + n)

/-- The value's length is what its pieces hold. -/
theorem total_eq_length (ps : List (List Nat)) : totalBytes ps = (whole ps).length := by
  -- Unfold both sides: the length of the pieces laid end to end, and the sum of
  -- the lengths of each piece.
  unfold totalBytes whole lens
  -- The length of a flattened list is the sum of its pieces' lengths.
  rw [List.length_flatten]

/-- Lengths add across joined lists. -/
theorem sum_append : ∀ (a b : List Nat), (a ++ b).sum = a.sum + b.sum := by
  -- Prove it for every first list `a`, with `b` arbitrary.
  intro a
  -- Induction on `a`: one case for the empty list, one for a head plus tail.
  induction a with
  | nil =>
    -- Empty: both sides are `b`'s own sum.
    intro b; simp
  | cons x xs ih =>
    -- Head `x` plus tail `xs`: the sum starts with `x` on both sides, and `ih`
    -- joins the rest; addition associates.
    intro b; simp [ih, Nat.add_assoc]

/-- The pieces before a piece of a value add its length to those before it. -/
theorem pre_lens_cons (b : List Nat) (rest : List (List Nat)) (k : Nat) :
    pre (lens (b :: rest)) (k + 1) = b.length + pre (lens rest) k := by
  -- Unfold the two definitions being compared.
  unfold pre lens
  -- `b`'s length is the head of the layout, the first `k + 1` lengths are `b`'s
  -- length together with the first `k` of the rest, and the sum splits there.
  rw [List.map_cons, List.take_succ_cons, List.sum_cons]

/-- The lengths of the pieces after the first `f` are the layout dropped by `f`. -/
theorem lens_drop (ps : List (List Nat)) (f : Nat) :
    lens (ps.drop f) = (lens ps).drop f := by
  -- Mapping a length over each piece commutes with dropping the first `f`.
  simp [lens, List.map_drop]

/-- A piece's start in the value is what the pieces before it hold, so the bytes
    before `l` are those before `f` plus the slice between them. -/
theorem sum_take_drop (ls : List Nat) {f l : Nat} (hf : f ≤ l) :
    pre ls f + ((ls.drop f).take (l - f)).sum = pre ls l := by
  -- The run between `f` and `l`, followed by everything after `l`, is everything
  -- after `f`.
  have hsplit : (ls.drop f).take (l - f) ++ (ls.drop f).drop (l - f) = ls.drop f :=
    List.take_append_drop _ _
  -- Dropping `l` is the same as dropping `f` and then `l - f`.
  have hdd : (ls.drop f).drop (l - f) = ls.drop l := by
    -- Two drops add up: drop `f` then `l - f` is drop `f + (l - f)`.
    rw [List.drop_drop]
    -- The two counts agree because `f ≤ l`, so `f + (l - f)` is `l`.
    congr 1
    -- That is the arithmetic `f + (l - f) = l`.
    omega
  -- So the bytes after `f` split into the run `f..l` and the bytes after `l`.
  have h1 : ((ls.drop f).take (l - f)).sum + ((ls.drop f).drop (l - f)).sum =
      (ls.drop f).sum := by
    -- A sum over two halves is the two sums added (`sum_append`).
    rw [← sum_append, hsplit]
  -- The bytes before `f` plus the bytes after `f` are the whole value's bytes.
  have h2 : (ls.take f).sum + (ls.drop f).sum = ls.sum := by
    -- Likewise, the bytes before `f` plus those after it are the whole sum.
    rw [← sum_append, List.take_append_drop]
  -- The same split at `l`: before `l` plus after `l` is the whole value.
  have h3 : (ls.take l).sum + (ls.drop l).sum = ls.sum := by
    -- And the same split at `l`.
    rw [← sum_append, List.take_append_drop]
  -- Replace the drop of `l - f` in `h1` by the plain drop of `l`; the rest is
  -- arithmetic on the three sums.
  rw [hdd] at h1
  -- Read `pre` as the sum of the lengths taken from the front.
  unfold pre
  -- Then it is arithmetic on the three sums.
  omega

/-- The pieces before a later piece hold at least what the pieces before an earlier
    one hold. -/
theorem pre_mono (ls : List Nat) {f l : Nat} (h : f ≤ l) : pre ls f ≤ pre ls l := by
  -- The gap between the two starts is the `sum_take_drop` run, which is a sum of
  -- pieces, so it adds nothing negative.
  have := sum_take_drop ls h
  -- A sum of piece lengths is never negative, so the later start is at least
  -- the earlier one.
  omega

/-- The bytes of the pieces from `f` up to `l` are the run between those two ends:
    a region's middle is one slice, with nothing counted twice. -/
theorem pre_drop (ls : List Nat) {f l : Nat} (h : f ≤ l) :
    pre (ls.drop f) (l - f) = pre ls l - pre ls f := by
  -- The `sum_take_drop` identity, read as the definition of the run's length.
  have hsum := sum_take_drop ls h
  -- Unfold `pre` on both sides so the identity matches, then solve by arithmetic.
  -- Read `pre` as the sum of the lengths taken from the front, on both sides.
  unfold pre
  -- The same unfolding on the identity just taken.
  unfold pre at hsum
  -- Then it is arithmetic.
  omega

/-- Taking the length or everything there is is the same slice. -/
theorem take_min_length {α : Type} (l : List α) (n : Nat) :
    l.take (n.min l.length) = l.take n := by
  -- Case on whether the list is long enough for all `n` bytes asked for.
  by_cases h : n ≤ l.length
  -- Enough bytes: the minimum is `n` itself.
  · simp only [Nat.min_def, if_pos h]
  -- Fewer bytes than asked: both sides take the whole list.
  · have hle : l.length ≤ n := by omega
    -- Both sides then take the whole list: the minimum is the length, and the
    -- `n` taken is more than the list holds.
    simp only [Nat.min_def, if_neg h, List.take_of_length_le hle, List.take_length]

/-- Dropping whole pieces off the front of a value drops the bytes they hold: where
    a piece starts in the value is what the pieces before it hold. -/
theorem whole_drop_prefix : ∀ (ps : List (List Nat)) (k : Nat),
    (whole ps).drop (pre (lens ps) k) = whole (ps.drop k) := by
  -- Prove it for every list of pieces `ps`.
  intro ps
  -- Induction on the pieces: empty, or a first piece `b` and the rest.
  induction ps with
  | nil =>
    -- No pieces: nothing to drop from an empty value either way.
    intro k; simp [whole, lens, pre]
  | cons b rest ih =>
    -- Name the count of pieces to drop.
    intro k
    -- Split on `k`: none, or one more than `k'`.
    cases k with
    | zero =>
      -- Nothing dropped: the value is unchanged.
      simp [whole, pre]
    | succ k' =>
      -- One piece's bytes are dropped, then the same question for `rest`.
      rw [pre_lens_cons, List.drop_succ_cons]
      -- Write the value as this piece's bytes followed by the rest's bytes.
      show List.drop (b.length + pre (lens rest) k') (b ++ whole rest) =
        whole (List.drop k' rest)
      -- A drop past `b`'s length drops all of `b` and `pre ... k'` bytes of the
      -- rest, which is the induction hypothesis.
      rw [List.drop_append]
      -- What is left of the rest after that drop is exactly the claim for `rest`.
      exact ih k'

/-! ## 2. The region a range names -/

/-- The piece holding byte `o` of a layout, and where inside it the byte is. -/
def locate (ls : List Nat) (o : Nat) : Option (Nat × Nat) := PieceList.locateFrom o 0 ls

/-- How a range `o..o+n` sits over a layout: which pieces it covers and which bytes
    of the first and the last it keeps. This is the crate's `Offsets::range` read
    on a plain list of piece lengths. An empty range (`n = 0`) or one starting at
    or past the value's end (`ls.sum ≤ o`) names no region at all. Otherwise it
    finds the piece holding byte `o` (`locate ls o`, the first piece) and the
    piece holding the range's last byte, `min ls.sum (o + n) - 1` — a range that
    runs past the end stops at the value's end. The region is `from` that first
    piece to that last piece, skipping `p.2` bytes into the first and keeping
    `q.2 + 1` bytes into the last (so a one-piece range keeps `skip..keep`). -/
def region (ls : List Nat) (o n : Nat) : Option PieceList.Region :=
  if n = 0 then none
  else if ls.sum ≤ o then none
  else
    match locate ls o with
    | none => none
    | some p =>
      match locate ls ((ls.sum).min (o + n) - 1) with
      | none => none
      | some q => some ⟨p.1, q.1, p.2, q.2 + 1⟩

/-- The region this model names over a list's layout is the region the crate names
    over the same list: the model's region and `Offsets::range` are one arithmetic. -/
theorem region_lens (es : List Entry) (o n : Nat) :
    region (PieceList.lens es) o n = PieceList.region es o n := by
  -- No steps to take: both sides are the same expression unfolded, so `rfl`
  -- settles it.
  rfl

/-! ## 3. The ends of a region -/

/-- The entries naming a value's pieces, so this file can ask the list which pieces a
    range covers. Their hashes are empty: the questions here are about lengths. -/
def entries (ps : List (List Nat)) : List Entry := ps.map fun b => ⟨[], b.length⟩

/-- The entries carry the pieces' lengths, which is all the list's arithmetic reads. -/
theorem lens_entries (ps : List (List Nat)) : PieceList.lens (entries ps) = lens ps := by
  -- Unfold the three maps: both sides are the same list of piece lengths.
  simp [entries, PieceList.lens, lens]

/-- The list's region over a value's entries is this file's region over its pieces. -/
theorem region_entries (ps : List (List Nat)) (o n : Nat) :
    region (lens ps) o n = PieceList.region (entries ps) o n := by
  -- The entries carry the pieces' lengths (`lens_entries`), so rewrite the
  -- layout as the list's own lengths.
  rw [← lens_entries ps]
  -- Then the two regions are the same expression (`region_lens`).
  exact region_lens (entries ps) o n

/-- A region's ends are where the range asked for is: the first piece's kept bytes
    start at the offset, and the last piece's stop where the range stops. -/
theorem range_end_is_absolute (ps : List (List Nat)) (o n : Nat) (r : Region)
    (h : region (lens ps) o n = some r) :
    pre (lens ps) r.first + r.skip = o ∧
      pre (lens ps) r.last + r.keep = stop (lens ps) o n := by
  -- Read the same region off the list's own entries: the two arithmetics agree.
  have hr : PieceList.region (entries ps) o n = some r := by
    -- Rewrite this file's region as the list's own region...
    rw [← region_entries ps]
    -- ...which `h` names as `r`.
    exact h
  -- The list builds its region from the two pieces holding the range's first and
  -- last bytes: name those lookups `p` and `q`, and write `r` as the region they
  -- build (`p.1..q.1`, skip `p.2`, keep `q.2 + 1`).
  obtain ⟨p, q, hp, hq, rfl⟩ := region_decompose (entries ps) o n r hr
  -- A region exists only for a range that is non-empty and starts inside the
  -- value: `o < total` and `n ≠ 0`.
  have hsome := (region_some_iff (entries ps) o n).mp ⟨_, hr⟩
  -- The entries hold the value's whole length, the sum of its piece lengths.
  have htotal : PieceList.total (entries ps) = (lens ps).sum := by
    -- The total is the sum of the entries' lengths, which are the pieces' own.
    simp [PieceList.total, lens_entries]
  -- The range's last byte (`min total (o + n) - 1`) is a real byte of the value:
  -- it is below the total.
  have hstop : (PieceList.total (entries ps)).min (o + n) - 1 <
      PieceList.total (entries ps) :=
    Nat.lt_of_le_of_lt (Nat.sub_le_sub_right (region_stop_le (entries ps) o n) 1)
      (Nat.sub_one_lt (by omega))
  -- Where the first found piece starts: the bytes before it plus its inside
  -- offset are the range's start `o`.
  have h1 := locateFrom_absolute (PieceList.lens (entries ps)) o 0 p.1 p.2 (by omega) hp
  -- Where the last found piece's byte sits: the bytes before it plus its inside
  -- offset are the range's last byte.
  have h2 := locateFrom_absolute (PieceList.lens (entries ps))
    ((PieceList.total (entries ps)).min (o + n) - 1) 0 q.1 q.2 (by omega) hq
  -- Read both lengths and the total in terms of the pieces' own layout.
  rw [lens_entries] at h1 h2
  -- Read the total the same way, so both mentions of it become the layout's sum.
  rw [htotal] at h2
  -- The range starts inside the value, so `o` is below its length.
  have ho : o < (lens ps).sum := by
    -- Take the total bound the list gives, in the pieces' own terms.
    have := hsome.2
    rwa [htotal] at this
  -- The two ends, one at a time.
  refine ⟨?_, ?_⟩
  -- First end: the first piece's kept bytes start at the offset `o` itself.
  · show (List.take p.1 (lens ps)).sum + p.2 = o
    -- That is exactly what `h1` says, read on the pieces' lengths.
    omega
  -- Second end: the keep ends at `q.2 + 1` (the byte after the last kept one),
  -- which is where the range stops. The stop is at least 1, so the `- 1` in `h2`
  -- adds back.
  · show (List.take q.1 (lens ps)).sum + (q.2 + 1) = (lens ps).sum.min (o + n)
    -- The stop is at least 1: the range is non-empty and inside the value.
    have hmin1 : 1 ≤ (lens ps).sum.min (o + n) := Nat.le_min.mpr ⟨by omega, by omega⟩
    -- With both ends in hand, the arithmetic is immediate.
    omega

/-! ## 4. The bytes the walk returns -/

/-- One step of the range reader (`RangeChunks::next`): `walk qs k skip keep`
    walks `k` pieces of `qs`, starting `skip` bytes into the first and stopping
    after the `keep`-th byte of the last, with every piece between kept whole. A
    list of no pieces gives no bytes. With one piece left to walk (`k ≤ 1`), it
    keeps that piece's bytes from `skip` up to `keep`; with more than one, it
    takes the first piece from `skip` to its end and continues on the rest from
    byte 0, keeping `keep` of whichever piece ends up last. -/
def walk (qs : List (List Nat)) (k skip keep : Nat) : List Nat :=
  match qs with
  | [] => []
  | b :: rest =>
    if k ≤ 1 then
      (b.drop skip).take (keep - skip)
    else
      b.drop skip ++ walk rest (k - 1) 0 keep

/-- The pieces a region reads, in the order the reader visits them: its first piece
    through its last, one step at a time (`List.range' first count 1`). This is
    the index the reader's counter runs over in `RangeChunks::next`. -/
def readPieces (r : Region) : List Nat :=
  List.range' r.first (r.last + 1 - r.first) 1

/-- The range reader's walk driven by the list of piece indices it visits
    (`readPieces r`): for each index `i` it reads the `i`-th piece of `ps`
    (`ps.getD i []`, the store's piece lookup), skipping `skip` bytes of the
    first and keeping through byte `keep` of the last. A list of no indices gives
    no bytes; one index keeps its piece from `skip` to `keep`; more take that
    piece from `skip` to its end and continue on the rest from byte 0. -/
def walkIndices (ps : List (List Nat)) (idx : List Nat) (skip keep : Nat) : List Nat :=
  match idx with
  | [] => []
  | [i] => ((ps.getD i []).drop skip).take (keep - skip)
  | i :: rest => (ps.getD i []).drop skip ++ walkIndices ps rest 0 keep

/-- The whole answer of a range read, joined; the reader hands it over piece by
    piece, which this list does not show. It folds over exactly the indices
    `readPieces r` names. -/
def stitched (ps : List (List Nat)) (r : Region) : List Nat :=
  walkIndices ps (readPieces r) r.skip r.keep

/-- The pieces a region covers are read in list order, each once: a piece before the
    region's first, after its last, or between two reads is never read. -/
theorem read_pieces_exact (r : Region) (h : r.first ≤ r.last) :
    (readPieces r).Nodup ∧
      (∀ i, i ∈ readPieces r ↔ r.first ≤ i ∧ i ≤ r.last) ∧
      (readPieces r).length = r.last + 1 - r.first := by
  -- No index repeats: a run of consecutive numbers holds no repeats.
  have hnd : (readPieces r).Nodup := List.nodup_range' r.first _ _ (by decide)
  -- An index is in the list exactly when it lies between the region's ends.
  have hmem : ∀ i, i ∈ readPieces r ↔ r.first ≤ i ∧ i ≤ r.last := by
    -- Name the index being asked about.
    intro i
    -- Unfold the run and use the membership rule for `List.range'`.
    rw [readPieces, List.mem_range']
    -- An index of the run is `r.first + k` with `k` below the count, so lies
    -- between the ends; and one between the ends is `r.first + (i - r.first)`.
    constructor
    -- Forward: the index is `r.first + k` with `k` below the count.
    · rintro ⟨k, hk, rfl⟩
      -- `r.first + k` with `k` below the count is between the ends.
      omega
    -- Backward: an index between the ends is `r.first + (i - r.first)`.
    · rintro ⟨h1, h2⟩
      -- Offer the offset `i - r.first`, which is below the count.
      refine ⟨i - r.first, by omega, ?_⟩
      -- The offset `i - r.first` is below the count, and ...
      simp
      -- ... `r.first + (i - r.first)` is `i`.
      omega
  -- Join the three claims: no repeats, the membership rule, and the count.
  exact ⟨hnd, hmem, List.length_range' r.first 1 _⟩

/-- A walk from `start` steps up one piece at a time. -/
theorem range'_pairwise_lt : ∀ (k start : Nat),
    (List.range' start k 1).Pairwise (· < ·) := by
  -- Prove it for every count `k`, from any start.
  intro k
  -- Induction on the count.
  induction k with
  | zero =>
    -- An empty run has nothing to order.
    intro start; simp
  | succ k' ih =>
    -- Name the start.
    intro start
    -- The run begins with `start`, followed by the run from `start + 1`.
    rw [List.range'_succ]
    -- So it is ordered if `start` is below every later index (`ih` orders the tail).
    refine List.pairwise_cons.mpr ⟨?_, ih (start + 1)⟩
    -- Every element of the tail is `start + 1 + j`, greater than `start`.
    intro a ha
    -- Name the offset `j` such an element has in the tail.
    rw [List.mem_range'] at ha
    -- Name the offset `j` the element has.
    obtain ⟨j, _, rfl⟩ := ha
    -- `start < start + 1 + j`, whatever `j` is.
    omega

/-- The walk's pieces are read in list order. -/
theorem read_pieces_ordered (r : Region) : (readPieces r).Pairwise (· < ·) :=
  -- `readPieces r` is a run of consecutive numbers, so each is below the next.
  range'_pairwise_lt _ _

/-- An indexed walk of a lone index keeps that index's piece from `skip` to
    `keep`: the singleton branch of `walkIndices`. -/
theorem walkIndices_single (ps : List (List Nat)) (i skip keep : Nat) :
    walkIndices ps [i] skip keep = ((ps.getD i []).drop skip).take (keep - skip) := by
  -- Nothing to prove: this is the singleton branch of `walkIndices` itself.
  rfl

/-- With two or more indices, the indexed walk takes the first piece from `skip`
    to its end and continues on the rest from byte 0: the recursive branch of
    `walkIndices`. -/
theorem walkIndices_cons_cons (ps : List (List Nat)) (i j : Nat) (rest : List Nat)
    (skip keep : Nat) :
    walkIndices ps (i :: j :: rest) skip keep =
      (ps.getD i []).drop skip ++ walkIndices ps (j :: rest) 0 keep := by
  -- Nothing to prove: this is the multi-index branch of `walkIndices` itself.
  rfl

/-- An indexed walk over indices that all name empty pieces returns no bytes:
    no piece is there, so there is nothing to keep. -/
theorem walkIndices_empty : ∀ (ps : List (List Nat)) (idx : List Nat) (skip keep : Nat),
    (∀ i ∈ idx, ps.getD i [] = []) →
      walkIndices ps idx skip keep = [] := by
  -- Prove it for every list of indices.
  intro ps idx
  -- Induction on the shape of the index list: none, one, more.
  induction idx with
  | nil =>
    -- No index: no bytes, so both sides are the empty list.
    intro skip keep _
    rfl
  | cons i rest ih =>
    -- Name the skips and keeps of this walk, and the promise every index names
    -- no piece.
    intro skip keep h
    -- The first index names an empty piece.
    have hi : ps.getD i [] = [] := h i (List.mem_cons_self ..)
    -- Split on whether it is the only index.
    cases rest with
    | nil =>
      -- A lone index: its empty piece keeps nothing.
      rw [walkIndices_single, hi]
      -- An empty piece keeps no bytes.
      simp
    | cons j more =>
      -- More indices: unfold the walk one index, so the empty first piece drops
      -- out on its own.
      rw [walkIndices_cons_cons]
      -- The first piece is empty, and the rest name empty pieces too, so the
      -- induction hypothesis empties the tail.
      rw [hi, ih 0 keep (by intro x hx; exact h x (List.mem_cons_of_mem _ hx))]
      -- Nothing plus nothing is nothing.
      simp

/-- The indexed walk over the indices `readPieces r` reads the same bytes as the
    walk over the pieces from the region's first piece on: the indices the reader
    visits and the pieces of the list are one walk. -/
theorem walk_indices_range : ∀ (ps : List (List Nat)) (k start skip keep : Nat),
    1 ≤ k →
      walkIndices ps (List.range' start k 1) skip keep = walk (ps.drop start) k skip keep := by
  -- Prove it for every list of pieces `ps` and every count `k`.
  intro ps k
  -- Induction on the count of pieces walked.
  induction k with
  | zero =>
    -- No pieces walked at all: the promise `1 ≤ 0` is impossible.
    intro start skip keep h
    -- `1 ≤ 0` is false, so the claim holds vacuously.
    omega
  | succ k' ih =>
    -- Name the start, skip and keep of the walk; `1 ≤ k' + 1` always holds.
    intro start skip keep _
    -- The run of `k' + 1` indices begins with the index `start`.
    rw [List.range'_succ]
    -- Split the pieces from `start` into their head and tail.
    cases hd : ps.drop start with
    | nil =>
      -- No piece at `start` or after, so every index names an empty piece and
      -- the indexed walk gives no bytes.
      have hget : ∀ i, start ≤ i → ps.getD i [] = [] := by
        -- Name the index; it is past the end of the list.
        intro i hi
        -- No piece is left after `start`, so `ps` ends at `start` or before it.
        have hlen := List.drop_eq_nil_iff.mp hd
        -- Hence looking up `i` finds no piece at all...
        have hnone : ps[i]? = none := List.getElem?_eq_none (by omega)
        -- ...and a missing piece reads as an empty one, `[]`.
        rw [List.getD_eq_getElem?_getD, hnone]
        rfl
      -- Every index of the run is at least `start`.
      have hwalk : walkIndices ps (start :: List.range' (start + 1) k' 1) skip keep = [] := by
        -- `walkIndices_empty` asks that every index of the list name no piece.
        apply walkIndices_empty
        -- Name an index of the run and split on which part it came from.
        intro i hi
        -- An index of `start :: rest` is `start` or an index of the rest.
        rw [List.mem_cons] at hi
        -- Split on those two cases.
        rcases hi with rfl | hi
        -- The first index is `start` itself, which has no piece.
        · exact hget _ (Nat.le_refl _)
        · -- A later index is in the run from `start + 1`.
          rw [List.mem_range'] at hi
          -- Name the offset `j` and read the index as `start + 1 + j`...
          obtain ⟨j, _, rfl⟩ := hi
          -- ...which is past `start`, so it names no piece either.
          exact hget _ (by omega)
      -- So the indexed walk gives no bytes.
      rw [hwalk]
      -- The plain walk, over no pieces, gives no bytes either.
      simp [walk, hd]
    | cons b rest =>
      -- The piece at `start` is `b`, and `rest` are the pieces after it.
      have hget : ps.getD start [] = b := by
        -- Read the defaulted lookup as a lookup that may find nothing.
        rw [List.getD_eq_getElem?_getD]
        -- Looking up `start` in `ps` is the head of `ps.drop start`.
        have h0 : ps[start]? = (ps.drop start)[0]? := (List.getElem?_drop ps start 0).symm
        -- So the lookup is the head of `b :: rest`...
        rw [h0, hd]
        -- ...which is the piece `b`.
        rfl
      -- A drop by `start + 1` is the rest of the list.
      have hdrop : ps.drop (start + 1) = rest := by
        -- Dropping `start + 1` is dropping `start` and then one more piece.
        have h1 : ps.drop (start + 1) = (ps.drop start).drop 1 :=
          (List.drop_drop 1 start ps).symm
        -- Rewrite to that form and take its tail...
        rw [h1, hd]
        -- ...which is the pieces after `b`.
        rfl
      -- Split on how many pieces remain: one piece, or two or more.
      cases k' with
      | zero =>
        -- One piece: the index run is the singleton `[start]`, and both walks
        -- keep `b` from `skip` to `keep`.
        -- The run of one index is the singleton `[start]`.
        rw [show List.range' (start + 1) 0 1 = [] from by simp]
        -- `start :: []` is the singleton index list `[start]`.
        rw [show start :: ([] : List Nat) = [start] from rfl]
        -- So the indexed walk keeps `b` from `skip` to `keep` (`walkIndices_single`).
        rw [walkIndices_single, hget]
        -- Which is what the plain walk over one piece does (`walk`, `hd`).
        simp [walk, hd]
      | succ k'' =>
        -- Two or more: the index run starts with `start` then `start + 1`, so
        -- the indexed walk takes `b` from `skip` on and continues from byte 0.
        rw [List.range'_succ]
        -- Unfold one index of the indexed walk, and read the piece it names.
        rw [walkIndices_cons_cons, hget]
        -- The plain walk over two or more pieces does the same with `b`.
        have hstep : walk (b :: rest) (k'' + 2) skip keep =
            b.drop skip ++ walk rest (k'' + 1) 0 keep := by
          -- Unfold the walk on the head piece and the remaining count.
          simp only [walk]
          -- Two or more pieces is not the one-piece branch.
          rw [if_neg (by omega : ¬ k'' + 2 ≤ 1)]
          -- One piece is taken, so one fewer is left for the rest.
          rw [show k'' + 2 - 1 = k'' + 1 by omega]
        -- Replace the plain walk then by that step.
        rw [hstep]
        -- The indices after the first are the same run from `start + 1`.
        rw [← List.range'_succ]
        -- The induction hypothesis matches them with the pieces after the first,
        -- which is the rest of the list.
        rw [ih (start + 1) 0 keep (by omega), hdrop]

/-- The walk over `k` pieces of `qs` returns one contiguous slice of the value: from
    `skip` bytes in, up to the last piece's kept end — no piece repeated and no byte
    skipped. -/
theorem walk_is_slice : ∀ (qs : List (List Nat)) (k skip keep : Nat),
    1 ≤ k → k ≤ qs.length →
      skip ≤ (lens qs).getD 0 0 → keep ≤ (lens qs).getD (k - 1) 0 →
      walk qs k skip keep =
        ((whole qs).drop skip).take (pre (lens qs) (k - 1) + keep - skip) := by
  -- The pieces are a list, so we prove the claim for every list by induction:
  -- once for no pieces, once for a first piece followed by the rest.
  intro qs
  -- Split on the pieces. A walk of one or more pieces cannot happen in an empty
  -- list (`h2` conflicts with `h1`), so the first case is solved by arithmetic;
  -- the second, `b :: rest`, is a real piece `b` followed by the pieces `rest`,
  -- with `ih` the claim already granted for `rest` alone.
  induction qs with
  | nil =>
    -- An empty list holds no piece, so no walk covers one or more of them.
    intro k skip keep h1 h2; simp at h2; omega
  | cons b rest ih =>
    -- Name the given walk over `b :: rest`: its four promises are that it covers
    -- at least one piece, no more pieces than the list holds, and starts and
    -- ends inside the first and last pieces it covers.
    intro k skip keep hk1 hklen hskip hkeep
    -- Split on how many pieces the walk covers. Zero pieces contradicts `hk1`;
    -- otherwise write the count as one more than `k'`.
    cases k with
    | zero =>
      -- Zero pieces covered contradicts the promise of at least one.
      omega
    | succ k' =>
      -- Split `k'` again: either the walk covers exactly one piece, or two or more.
      cases k' with
      | zero =>
        -- one piece: `skip` to `keep` of it and nothing else
        -- The list of piece lengths starts with `b`'s own length, so both ends
        -- of this one-piece walk — the first piece and the last piece, which is
        -- the same piece — are limited by `b.length`.
        have hget0 : (lens (b :: rest)).getD 0 0 = b.length := by
          -- The layout starts with this piece's own length.
          simp [lens]
        have hget1 : (lens (b :: rest)).getD (0 + 1 - 1) 0 = b.length := by
          -- And the last piece covered is the same piece: the same lookup.
          simp [lens]
        -- So `skip` and `keep` both lie inside `b`.
        have hskip' : skip ≤ b.length := by
          -- `skip` starts inside the first piece, which is `b`.
          omega
        have hkeep' : keep ≤ b.length := by
          -- `keep` ends inside the last piece, which is the same `b`.
          omega
        -- No piece comes before this one, so the bytes before it are none: the
        -- target slice starts at byte 0 plus its length.
        have hpre0 : pre (lens (b :: rest)) (1 - 1) = 0 := by simp [pre]
        -- The value's bytes begin with this piece, then the later pieces.
        have hw : whole (b :: rest) = b ++ whole rest := rfl
        -- Two cases: the range keeps bytes (`skip ≤ keep`) or runs backwards so
        -- it keeps none.
        by_cases hsk : skip ≤ keep
        -- Walk one piece: this is `b`'s bytes from `skip` up to `keep`.
        · have hstep : walk (b :: rest) 1 skip keep = (b.drop skip).take (keep - skip) := by
            -- Unfold the walk on this piece...
            simp only [walk]
            -- ...which covers one piece, so the one-piece branch applies.
            rw [if_pos (by omega : 1 ≤ 1)]
          -- Drop `skip` from the value and take `keep - skip` of what remains:
          -- both cuts fall inside `b`, so this is the same slice of `b`.
          rw [hstep, hpre0, Nat.zero_add, hw, List.drop_append_of_le_length hskip',
            List.take_append_of_le_length (by simp [List.length_drop]; omega)]
        -- Empty range: `keep - skip` is 0, because counts of bytes never go
        -- negative.
        · have h0 : keep - skip = 0 := by omega
          -- So the walk asks for nothing of `b` either.
          have hstep : walk (b :: rest) 1 skip keep = (b.drop skip).take 0 := by
            -- Unfold the walk on this piece...
            simp only [walk]
            -- ...which covers one piece, so the one-piece branch applies...
            rw [if_pos (by omega : 1 ≤ 1)]
            -- ...and it keeps nothing.
            rw [h0]
          -- And the target slice is empty as well.
          rw [hstep, hpre0, Nat.zero_add, h0, hw]
          -- Both sides are the empty slice.
          simp
      | succ k'' =>
        -- more than one piece: this piece's rest, then the walk on the pieces after
        -- Two or more pieces cover the range, so the list has at least two pieces.
        have hklen' : k'' + 2 ≤ rest.length + 1 := hklen
        -- Dropping the first piece leaves `k'' + 1` pieces to walk, which is no
        -- more than the later pieces hold — the induction hypothesis can be used.
        have hkrest : k'' + 1 ≤ rest.length := by omega
        -- Because more than one piece is covered, `walk` takes its second branch:
        -- all of `b` from `skip` onward, joined to the walk of the later pieces
        -- starting at byte 0 and ending `keep` bytes into the last piece.
        have hwalk : walk (b :: rest) (k'' + 2) skip keep =
            b.drop skip ++ walk rest (k'' + 1) 0 keep := by
          -- Unfold the walk on this piece...
          simp only [walk]
          -- ...which is not the one-piece branch...
          rw [if_neg (by omega : ¬ k'' + 2 ≤ 1)]
          -- ...and one piece is taken, so one fewer is left for the rest.
          rw [show k'' + 2 - 1 = k'' + 1 by omega]
        -- `keep` stays within the last piece, which is one of the later pieces.
        have hkeep' : keep ≤ (lens rest).getD (k'' + 1 - 1) 0 := by
          -- The last piece covered sits one place later in this layout than in
          -- the layout of the later pieces alone.
          have h1 : (lens (b :: rest)).getD (k'' + 1 + 1 - 1) 0 =
              (lens rest).getD (k'' + 1 - 1) 0 := by
            -- Drop `b`'s length from the front, and the two indices agree.
            rw [show k'' + 1 + 1 - 1 = k'' + 1 by omega,
              show k'' + 1 - 1 = k'' by omega]
            -- With the two indices aligned, the layout's lookup is the rest's.
            exact List.getD_cons_succ
          -- Read the promise for this layout through that identity.
          omega
        -- `skip` lies inside `b`, because `b` is the first piece covered.
        have hskb : skip ≤ b.length := by
          -- The first piece covered is `b`, so the layout starts with its length.
          have hget0 : (lens (b :: rest)).getD 0 0 = b.length := by simp [lens]
          -- The promise for this layout, read through that identity.
          omega
        -- The induction hypothesis now applies to the later pieces, walked from
        -- byte 0.
        -- The later pieces' own promises: at least one, no more than they hold,
        -- starting at byte 0 of their first piece and ending inside their last.
        have hih := ih (k'' + 1) 0 keep (by omega) hkrest (by simp) hkeep'
        -- The bytes before the walk's last piece are `b`'s length plus the bytes
        -- before the matching piece of the later pieces.
        have hpre : pre (lens (b :: rest)) (k'' + 2 - 1) =
            b.length + pre (lens rest) k'' := by
          -- The bytes before the last piece covered are `b`'s bytes plus those
          -- before the matching piece of the later pieces.
          rw [show k'' + 2 - 1 = k'' + 1 by omega, pre_lens_cons]
        -- Same index, written for the later pieces alone.
        have hpre' : pre (lens rest) (k'' + 1 - 1) = pre (lens rest) k'' := by
          -- One fewer than `k'' + 1` is `k''`, so the two indices are the same.
          rw [show k'' + 1 - 1 = k'' by omega]
        -- The value's bytes begin with this piece, then the later pieces.
        have hw : whole (b :: rest) = b ++ whole rest := rfl
        -- The number of bytes to take from the whole value is the number taken
        -- from `b` (what remains of `b` after `skip`) plus the number taken from
        -- the later pieces (their `keep` bytes from byte 0).
        have harith : b.length + pre (lens rest) k'' + keep - skip =
            (b.drop skip).length + (pre (lens rest) (k'' + 1 - 1) + keep - 0) := by
          -- What is left of `b` after `skip` is `b.length - skip` bytes, and
          -- `pre (lens rest) (k'' + 1 - 1)` is `pre (lens rest) k''`.
          rw [hpre', List.length_drop]
          -- Then it is arithmetic.
          omega
        -- Put the two halves together: the walk is `b`'s kept bytes followed by
        -- the walk of the later pieces, and dropping `skip` then taking that
        -- many bytes from the value cuts it in exactly the same two places.
        rw [hwalk, hpre, hw, List.drop_append_of_le_length hskb, harith, List.take_append,
          hih]
        -- The two pieces' bytes added together cancel out, leaving the value's
        -- own slice over the range.
        simp

/-- What a range read hands back is the value's bytes over the range asked for: the
    pieces under the range stitched in list order, and nothing else. -/
theorem stitched_is_taken (ps : List (List Nat)) (o n : Nat) (r : Region)
    (h : region (lens ps) o n = some r) :
    stitched ps r = ((whole ps).drop o).take n := by
  -- The list's own locating code names the same region as this file's, so the
  -- range `o` of length `n` over the entries is the region `r` we were handed.
  have hr : PieceList.region (entries ps) o n = some r := by
    -- Rewrite this file's region as the list's own region, then use `h`.
    rw [← region_entries ps]; exact h
  -- A region exists only for a non-empty range that starts inside the value.
  have hsome := (region_some_iff (entries ps) o n).mp ⟨_, hr⟩
  -- The entries hold the value's whole length, the sum of its piece lengths.
  have htotal : PieceList.total (entries ps) = (lens ps).sum := by
    -- The total is the sum of the entries' lengths, which are the pieces' own.
    simp [PieceList.total, lens_entries]
  -- The region's first piece comes no later than its last: a range never reads
  -- its pieces backwards.
  have hle : r.first ≤ r.last := by
    -- Take the list's own ordering of the region's ends...
    have := region_first_le_last (entries ps) o n r hr
    -- ...read in the pieces' own lengths.
    simpa [lens_entries] using this
  -- Where the range begins and ends: the first kept byte is byte `o` of the
  -- value, and the last kept byte is where the range stops.
  obtain ⟨hends_o, hends_stop⟩ := range_end_is_absolute ps o n r h
  -- Both ends of the region lie inside pieces of the list, and `skip`/`keep`
  -- count bytes inside those pieces: `hf` and `hl` name the two pieces' lengths,
  -- `hskip_len` and `hkeep_len` bound the offsets.
  obtain ⟨⟨lenf, hf, hskip_len⟩, ⟨lenl, hl, hkeep_len⟩⟩ :=
    region_inside (entries ps) o n r hr
  -- Read the two lengths as lengths of pieces of `ps` itself.
  rw [lens_entries] at hf hl
  -- the walk's own hypotheses, read off the region
  -- The first piece read is a real piece of the list.
  have hflen : r.first < ps.length := by
    -- `hf` finds a length at `r.first`, so a piece is there.
    have := (List.getElem?_eq_some_iff.mp hf).1
    -- Read the layout as pieces' own lengths rather than entries'.
    simpa [lens] using this
  -- So is the last piece read.
  have hllen : r.last < ps.length := by
    -- Likewise `hl` finds a length at `r.last`.
    have := (List.getElem?_eq_some_iff.mp hl).1
    -- Read it the same way.
    simpa [lens] using this
  -- The walk covers at least one piece.
  have hk1 : 1 ≤ r.last + 1 - r.first := by
    -- At least one piece, because the last comes no earlier than the first.
    omega
  -- And no more pieces than remain after the ones before it.
  have hklen : r.last + 1 - r.first ≤ (ps.drop r.first).length := by
    -- Dropping `r.first` pieces leaves `ps.length - r.first` of them...
    rw [List.length_drop]
    -- ...and the last piece read is one of them.
    omega
  -- `skip` starts inside the first piece read: dropping `r.first` pieces leaves
  -- that piece at the front of the remaining lengths.
  have hskip_first : r.skip ≤ (lens (ps.drop r.first)).getD 0 0 := by
    -- Read the dropped layout and the defaulted lookup as a plain lookup...
    rw [lens_drop, List.getD_eq_getElem?_getD]
    -- ...whose first entry after dropping is the entry at `r.first`...
    have h0 : ((lens ps).drop r.first)[0]? = (lens ps)[r.first]? :=
      List.getElem?_drop (lens ps) r.first 0
    -- ...which `hf` gives as the first piece's length.
    rw [h0, hf]
    -- A found length is the length itself...
    simp
    -- ...and `skip` is inside it.
    omega
  -- `keep` ends inside the last piece read: after dropping `r.first` pieces, that
  -- piece sits at position `r.last - r.first` in the remaining lengths.
  have hkeep_last : r.keep ≤ (lens (ps.drop r.first)).getD
      (r.last + 1 - r.first - 1) 0 := by
    -- Read the dropped layout and the defaulted lookup as a plain lookup...
    rw [lens_drop, List.getD_eq_getElem?_getD]
    -- ...at the index of the last piece among the dropped ones.
    have hidx : r.last + 1 - r.first - 1 = r.last - r.first := by omega
    -- Put that index in place.
    rw [hidx]
    -- That entry is the entry at `r.last` of the whole layout...
    have h0 : ((lens ps).drop r.first)[r.last - r.first]? = (lens ps)[r.last]? := by
      -- A lookup in the dropped layout is a lookup in the whole one.
      have hh := List.getElem?_drop (lens ps) r.first (r.last - r.first)
      -- The two indices name the same piece because `r.first ≤ r.last`.
      rwa [show r.first + (r.last - r.first) = r.last by omega] at hh
    -- ...which `hl` gives as the last piece's length.
    rw [h0, hl]
    -- A found length is the length itself...
    simp
    -- ...and `keep` fits inside it.
    omega
  -- With those four promises met, the walk over the pieces under the range is a
  -- contiguous slice of their bytes, from `skip` to the last piece's kept end.
  have hwalk := walk_is_slice (ps.drop r.first) (r.last + 1 - r.first) r.skip r.keep
    hk1 hklen hskip_first hkeep_last
  -- the slice the walk returns is the value's slice over the range
  -- The bytes before the region's last piece, measured among the dropped pieces,
  -- are the bytes before it in the whole value minus the bytes before the first.
  have hpre_drop : pre (lens (ps.drop r.first)) (r.last - r.first) =
      pre (lens ps) r.last - pre (lens ps) r.first := by
    -- Drop `r.first` lengths from the layout...
    rw [lens_drop]
    -- ...and `pre_drop` gives the bytes between the two starts.
    exact pre_drop (lens ps) (by omega)
  -- How much the walk takes is exactly how far the range reaches past `o`: its
  -- end where the range stops, minus its start at `o`.
  have harg : pre (lens (ps.drop r.first)) (r.last + 1 - r.first - 1) + r.keep -
      r.skip = stop (lens ps) o n - o := by
    -- Name the last piece's index among the dropped pieces.
    have hidx : r.last + 1 - r.first - 1 = r.last - r.first := by omega
    -- Put that index and the bytes-before-the-last-piece identity in place.
    rw [hidx, hpre_drop]
    -- The bytes before the first piece are no more than those before the last.
    have hmono := pre_mono (lens ps) (f := r.first) (l := r.last) (by omega)
    -- Unfold the stop, then the arithmetic follows from `hends_stop`.
    unfold stop at hends_stop ⊢
    -- Both ends are known: the first kept byte is `o` and the last kept byte is
    -- the stop.
    omega
  -- Dropping the pieces before the region drops their bytes, so the region's
  -- value is a slice of the whole value starting where the first piece starts.
  have hbegin : whole (ps.drop r.first) = (whole ps).drop (pre (lens ps) r.first) :=
    (whole_drop_prefix ps r.first).symm
  -- Unfold the stitching, put the walk, the amount taken, and the starting point
  -- in place: what is left is the value dropped by `o` and taken that far.
  rw [stitched, readPieces,
    walk_indices_range ps (r.last + 1 - r.first) r.first r.skip r.keep (by omega),
    hwalk, harg, hbegin, List.drop_drop, hends_o]
  -- stopping at the value's end is the same slice as taking what was asked
  -- The value after `o` holds `total - o` bytes.
  have hlen : ((whole ps).drop o).length = (lens ps).sum - o := by
    -- Dropping `o` bytes leaves the value's length minus `o`...
    rw [List.length_drop, ← total_eq_length ps]
    -- ...and the value's length is the sum of the pieces' lengths.
    rfl
  -- So the amount taken — stopping at the value's end when the range runs past
  -- it — is just `n` held down to how many bytes are actually there.
  have hmin : stop (lens ps) o n - o = n.min ((whole ps).drop o).length := by
    -- Unfold the stop, so the question is about `min` only...
    unfold stop
    -- ...and read the value's remaining length as the sum minus `o`.
    rw [hlen]
    -- Case on whether the range ends inside the value or past it; in both, the
    -- smaller of the two ends is the one the `min` picks.
    by_cases hc : o + n ≤ (lens ps).sum
    · have h1 : (lens ps).sum.min (o + n) = o + n := by
        -- The range ends inside the value, so the smaller of the two is its end.
        simp only [Nat.min_def]; split <;> omega
      -- Put that end in place...
      rw [h1]
      -- ...and case on the second `min`, whose two branches both hold.
      simp only [Nat.min_def]
      split <;> omega
    · have h1 : (lens ps).sum.min (o + n) = (lens ps).sum := by
        -- The range runs past the value, so the smaller of the two is its end.
        simp only [Nat.min_def]; split <;> omega
      -- Put that end in place, then case on the second `min`.
      rw [h1]
      simp only [Nat.min_def]
      split <;> omega
  -- Taking more than there are is taking all there are, so the two agree.
  rw [hmin]
  -- Taking `n` or all that is there is the same slice (`take_min_length`).
  exact take_min_length ((whole ps).drop o) n

#print axioms PieceRange.total_eq_length
#print axioms PieceRange.pre_mono
#print axioms PieceRange.whole_drop_prefix
#print axioms PieceRange.region_lens
#print axioms PieceRange.region_entries
#print axioms PieceRange.range_end_is_absolute
#print axioms PieceRange.read_pieces_exact
#print axioms PieceRange.read_pieces_ordered
#print axioms PieceRange.walk_is_slice
#print axioms PieceRange.stitched_is_taken

end PieceRange
