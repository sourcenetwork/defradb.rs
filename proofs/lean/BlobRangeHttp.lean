/-!
# BlobRangeHttp — a `Range` request answers exactly the bytes it names

The story, in plain words. A player asks for some bytes of a large value. It can
ask in four ways: for everything, for the bytes from one place to another, for
the bytes from one place to the end, or for the last so many bytes. The node
knows how long the value is. It turns the question into the first and the last
byte it will send, or it says that no byte of the value fits the question. Then
it sends the bytes a step at a time, so it never holds the whole value.

Who acts: the client, which asks; the node, which works out the answer
(`resolve_range`) and then sends it in steps (`BlobReader::read`, called by the
route's body, `body_of`).

What must never happen:

* an answer that names a byte the value does not have;
* a promised length that differs from the bytes sent;
* a byte that was asked for, and that the value has, left out of the answer;
* a request refused although the value has a byte it asks for;
* a step repeating a byte or skipping one.

Rust anchors: `crates/foundation/defra-core/src/blob_range.rs` `RangeAsk`,
`RangeAnswer`, `parse_range`, `resolve_range`;
`crates/database/db/src/read/blob_reader.rs` `BlobReader::read`;
`crates/surfaces/http/src/handlers/blob_read.rs` `get_blob`, `body_of`.

Correspondence note: the model starts after the header was read. `parse_range`
refuses a range whose last byte is before its first, and a suffix of no bytes,
so the theorems that need it take `Readable` as a premise. The Rust tests pin
that the parser refuses both.

Correspondence note: the code counts in 64-bit numbers and the model in numbers
without a limit. The code never adds to a position without a check, and a
position it keeps is below the value's size, which is a 64-bit number itself.
-/

namespace BlobRangeHttp

/-! ## 1. The question and the answer -/

/-- What a request asks for. The crate's `RangeAsk` and `ByteRange`. -/
inductive Ask where
  /-- Everything: no `Range` header, or one in a unit the node does not serve. -/
  | whole
  /-- From byte `first` to byte `last`, both included. No `last` means to the end. -/
  | span (first : Nat) (last : Option Nat)
  /-- The last `len` bytes. -/
  | suffix (len : Nat)

/-- What the node answers. The crate's `RangeAnswer`. -/
inductive Answer where
  /-- Status 200, with every byte. -/
  | whole
  /-- Status 206, with byte `first` to byte `last`, both included. -/
  | part (first last : Nat)
  /-- Status 416, with no byte. -/
  | refused

/-- The questions the parser lets through. -/
def Readable : Ask → Prop
  -- Everything can always be asked for.
  | .whole => True
  -- The last byte does not come before the first.
  | .span first (some last) => first ≤ last
  -- To the end is always fine.
  | .span _ none => True
  -- A suffix has at least one byte.
  | .suffix len => 0 < len

/-- The answer to `ask` over a value of `size` bytes. The crate's `resolve_range`. -/
def resolve : Ask → Nat → Answer
  -- Everything was asked for.
  | .whole, _ => .whole
  | .span first last, size =>
    -- The empty value has no byte a range could name, so it is sent whole.
    if size = 0 then .whole
    -- The range starts where the value has already ended.
    else if size ≤ first then .refused
    -- It ends at the byte asked for, or at the value's last byte if that comes first.
    else .part first (min (last.getD (size - 1)) (size - 1))
  | .suffix len, size =>
    -- As above.
    if size = 0 then .whole
    -- A suffix longer than the value starts at its first byte: 0 is the lowest number.
    else .part (size - len) (size - 1)

/-- The bytes an answer sends of the value `v`. -/
def body {β : Type} (v : List β) : Answer → List β
  -- All of them.
  | .whole => v
  -- Skip to the first one, and take as many as the range counts.
  | .part first last => (v.drop first).take (last + 1 - first)
  -- None.
  | .refused => []

/-! ## 2. The answer fits the value -/

/-- Every byte an answer names is a byte of the value, and it names at least one. -/
theorem a_part_is_inside_the_value (ask : Ask) (size first last : Nat)
    (readable : Readable ask) (h : resolve ask size = .part first last) :
    first ≤ last ∧ last < size := by
  -- Look at each way of asking, and at each branch of the answer.
  cases ask with
  | whole => simp [resolve] at h
  | span f l =>
    simp only [resolve] at h
    split at h
    · cases h
    · split at h
      · cases h
      · injection h with h1 h2
        cases l with
        | none => simp at h2; omega
        | some l => simp [Readable] at readable; simp at h2; omega
  | suffix n =>
    simp only [resolve] at h
    split at h
    · cases h
    · injection h with h1 h2
      simp [Readable] at readable
      omega

/-- The length promised in the header is the number of bytes sent. -/
theorem the_promised_length_is_sent {β : Type} (v : List β) (ask : Ask) (first last : Nat)
    (readable : Readable ask) (h : resolve ask v.length = .part first last) :
    (body v (.part first last)).length = last + 1 - first := by
  -- The last byte is inside the value, so there are enough bytes to take.
  have inside := a_part_is_inside_the_value ask v.length first last readable h
  simp [body, List.length_take, List.length_drop]
  omega

/-- Byte number `i` of the answer is byte `first + i` of the value. -/
theorem a_part_sends_the_bytes_it_names {β : Type} (v : List β) (first last i : Nat)
    (h : i < last + 1 - first) :
    (body v (.part first last))[i]? = v[first + i]? := by
  -- Taking keeps the bytes before the cut, and dropping shifts them.
  simp [body, List.getElem?_take, List.getElem?_drop, h]

/-! ## 3. Nothing asked for is left out -/

/-- A byte that was asked for, and that the value has, is in the answer. -/
theorem every_byte_asked_for_is_sent (f p size : Nat) (l : Option Nat)
    (after : f ≤ p) (before : ∀ last, l = some last → p ≤ last) (has : p < size) :
    ∃ first last, resolve (.span f l) size = .part first last ∧ first ≤ p ∧ p ≤ last := by
  -- The value has byte `p`, so it is not empty and does not end before the range starts.
  have not_empty : ¬ size = 0 := by omega
  have starts_inside : ¬ size ≤ f := by omega
  refine ⟨f, min (l.getD (size - 1)) (size - 1), ?_, after, ?_⟩
  · simp [resolve, not_empty, starts_inside]
  · cases l with
    | none => simp; omega
    | some last => have := before last rfl; simp; omega

/-- A suffix answers the last bytes of the value, all of them if it is shorter. -/
theorem a_suffix_is_the_end (len size : Nat) (h : 0 < size) :
    resolve (.suffix len) size = .part (size - len) (size - 1) := by
  -- The value is not empty, so the first branch is not taken.
  have : ¬ size = 0 := by omega
  simp [resolve, this]

/-- A request is refused only when the value has bytes and the range starts
    behind the last of them. -/
theorem refused_only_past_the_end (ask : Ask) (size : Nat) (h : resolve ask size = .refused) :
    0 < size ∧ ∃ first last, ask = .span first last ∧ size ≤ first := by
  -- Only one branch of one way of asking refuses.
  cases ask with
  | whole => simp [resolve] at h
  | span f l =>
    simp only [resolve] at h
    split at h
    · cases h
    · split at h
      · exact ⟨by omega, f, l, rfl, by assumption⟩
      · cases h
  | suffix n =>
    simp only [resolve] at h
    split at h <;> cases h

/-- The empty value answers every question whole, and refuses none. -/
theorem the_empty_value_is_sent_whole (ask : Ask) : resolve ask 0 = .whole := by
  cases ask <;> simp [resolve]

/-! ## 4. Sent a step at a time -/

/-- Sends `left` bytes from place `pos`, at most `step` at a time. `fuel` bounds
    how many steps there are, so that Lean sees the walk end. -/
def walk {β : Type} (v : List β) (step : Nat) : Nat → Nat → Nat → List β
  -- No steps left.
  | 0, _, _ => []
  | fuel + 1, pos, left =>
    -- Everything was sent.
    if left = 0 then []
    -- Send one step, and go on behind it.
    else (v.drop pos).take (min step left) ++
      walk v step fuel (pos + min step left) (left - min step left)

/-- The steps joined are the bytes one read would answer: none twice, none missing. -/
theorem the_steps_join_to_the_range {β : Type} (v : List β) (step : Nat) (h : 0 < step) :
    ∀ fuel pos left, left ≤ fuel → walk v step fuel pos left = (v.drop pos).take left := by
  intro fuel
  induction fuel with
  | zero =>
    -- No steps means that nothing was left to send.
    intro pos left enough
    have : left = 0 := by omega
    simp [walk, this]
  | succ fuel ih =>
    intro pos left enough
    unfold walk
    split
    · -- Everything was sent.
      next done => simp [done]
    · next more =>
      -- The rest is shorter by one step at least, so the claim holds for it.
      rw [ih (pos + min step left) (left - min step left) (by omega)]
      -- Taking a step and then the rest is taking both at once.
      have split_up : left = min step left + (left - min step left) := by omega
      conv => rhs; rw [split_up, List.take_add]
      rw [List.drop_drop]

/-- A part sent in steps is the part. -/
theorem a_part_in_steps_is_the_part {β : Type} (v : List β) (step first last : Nat)
    (h : 0 < step) :
    walk v step (last + 1 - first) first (last + 1 - first) = body v (.part first last) := by
  -- One step for every byte is always enough.
  rw [the_steps_join_to_the_range v step h _ _ _ (Nat.le_refl _)]
  rfl

/-! ## 5. The rules are needed -/

/-- Without the check against the end, a range would name a byte the value does
    not have: of a value of 5 bytes, `bytes=2-9` would promise byte 9. -/
theorem neg_without_the_end : ¬ (∀ first last size : Nat, first < size → first ≤ last → last < size) := by
  intro h
  have := h 2 9 5 (by omega) (by omega)
  omega

/-- Without the parser's rule, a suffix of no bytes would promise a first byte
    behind its last one. -/
theorem neg_a_suffix_of_nothing :
    ∃ first last, resolve (.suffix 0) 5 = .part first last ∧ last < first :=
  ⟨5, 4, by simp [resolve], by omega⟩

/-! ## 6. An example -/

-- The value `10, 11, 12, 13, 14`: bytes 1 to 2, from byte 3, the last 2, past the end.
#guard body [10, 11, 12, 13, 14] (resolve (.span 1 (some 2)) 5) = [11, 12]
#guard body [10, 11, 12, 13, 14] (resolve (.span 3 none) 5) = [13, 14]
#guard body [10, 11, 12, 13, 14] (resolve (.suffix 2) 5) = [13, 14]
#guard body [10, 11, 12, 13, 14] (resolve (.span 5 none) 5) = []
-- The same bytes 1 to 3, sent two at a time.
#guard walk [10, 11, 12, 13, 14] 2 3 1 3 = [11, 12, 13]

end BlobRangeHttp
