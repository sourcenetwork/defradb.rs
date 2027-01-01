import Std

/-!
# PublicationOrder: the order stored beside a tree's roots reads back as it was written

The story, in plain words.

* Who acts: the owner of a store's prolly trees. Each publication carries two numbers:
  the *handle* that took it (a 128-bit name for one run of the owner) and the *put
  generation* it was taken at (a 64-bit count). The commit that replaces a tree's roots
  also writes those two numbers under `x/prolly-publication/<tree>`, 24 bytes in all:
  the handle, then the generation, each with its biggest byte first.
* What can happen: the next publication of that tree reads the 24 bytes back, in the
  same transaction as the roots, and compares. If the stored handle is its own and the
  stored generation is later than its own, it was taken before the publication that
  wrote the roots, so it is refused (`stale publication`). A different handle, such
  as another process or a restart, is not compared: it replaces the roots.
* What must never happen: reading back a handle or a generation that is not the one
  written, so that a stale publication goes through or a fresh one is refused; or
  taking bytes of some other length for an order, which would compare numbers nobody
  wrote.

The ordering over time (publications taken, committed and refused in any order) is
`proofs/tla/ProllyPublicationOrder.tla`. This file is the part TLA does not see: the
bytes.

Rust anchors:
* `crates/engine/storage/src/stores/prolly_nodes/publish.rs` `Publication::order_value`:
  writes the handle's 16 bytes then the generation's 8, biggest byte first. Modeled by
  `encode`.
* `Publication::refuse_stale`: reads the stored bytes, refuses any other length as
  malformed, and refuses the publication when the handle is its own and the stored
  generation is later. Modeled by `decode` and `stale`.

Verify: `cd proofs/lean && lake build PublicationOrder`
-/

namespace PublicationOrder

-- A byte string is a list of natural numbers, each one byte (0 to 255).
abbrev Bytes := List Nat

-- How many bytes the handle takes (`u128`), the generation (`u64`), and both.
def OWNER_BYTES : Nat := 16
def TAKEN_BYTES : Nat := 8
def ORDER_BYTES : Nat := OWNER_BYTES + TAKEN_BYTES

/-- A number written in `width` bytes, biggest byte first (`to_be_bytes`). The last byte
    is the number's remainder by 256; the bytes before it write the number divided by
    256, one byte narrower. -/
def be : Nat → Nat → Bytes
  | 0, _ => []
  | n + 1, v => be n (v / 256) ++ [v % 256]

/-- Bytes read back as one number, biggest byte first (`from_be_bytes`): each byte moves
    what came before up a place. -/
def val (bs : Bytes) : Nat := bs.foldl (fun acc b => acc * 256 + b) 0

/-- The 24 bytes stored with a tree's roots: the handle, then the generation. -/
def encode (owner taken : Nat) : Bytes := be OWNER_BYTES owner ++ be TAKEN_BYTES taken

/-- The two numbers in stored bytes, or nothing when the bytes are not exactly 24 long
    (Rust fails the publication with "the stored publication order is malformed"). -/
def decode (bs : Bytes) : Option (Nat × Nat) :=
  if bs.length = ORDER_BYTES then
    some (val (bs.take OWNER_BYTES), val (bs.drop OWNER_BYTES))
  else none

/-- A publication taken at generation `mine` by handle `me` is stale against stored
    `(owner, taken)` when the handle is its own and the stored generation is later. -/
def stale (me mine owner taken : Nat) : Prop := owner = me ∧ mine < taken

instance (me mine owner taken : Nat) : Decidable (stale me mine owner taken) := by
  unfold stale; exact inferInstance

/-- Writing a number in `n` bytes gives `n` bytes. -/
theorem be_length (n v : Nat) : (be n v).length = n := by
  induction n generalizing v with
  | zero => rfl
  | succ n ih => simp [be, ih]

/-- Reading `n` bytes written from a number gives the number back, as long as it fits
    (the part that does not fit is cut off, which is why the remainder appears). -/
theorem val_be (n v : Nat) : val (be n v) = v % 256 ^ n := by
  induction n generalizing v with
  | zero => simp [be, val, Nat.mod_one]
  | succ n ih =>
    have h : val (be n (v / 256) ++ [v % 256]) = val (be n (v / 256)) * 256 + v % 256 := by
      simp [val, List.foldl_append]
    rw [be, h, ih, Nat.pow_succ', Nat.mod_mul]
    omega

/-- A number that fits its bytes reads back unchanged. -/
theorem val_be_fits (n v : Nat) (h : v < 256 ^ n) : val (be n v) = v := by
  rw [val_be]
  exact Nat.mod_eq_of_lt h

/-- The stored order is exactly 24 bytes. -/
theorem encode_length (owner taken : Nat) : (encode owner taken).length = ORDER_BYTES := by
  simp [encode, be_length, ORDER_BYTES, OWNER_BYTES, TAKEN_BYTES]

/-- What is written is read back: the handle and the generation of the publication that
    wrote the roots are the ones the next publication compares against. -/
theorem decode_encode (owner taken : Nat) (ho : owner < 256 ^ OWNER_BYTES)
    (ht : taken < 256 ^ TAKEN_BYTES) :
    decode (encode owner taken) = some (owner, taken) := by
  have hlen : (be OWNER_BYTES owner).length = OWNER_BYTES := be_length _ _
  unfold decode
  rw [if_pos (by rw [encode_length])]
  have htake : (encode owner taken).take OWNER_BYTES = be OWNER_BYTES owner := by
    unfold encode
    exact List.take_left' hlen
  have hdrop : (encode owner taken).drop OWNER_BYTES = be TAKEN_BYTES taken := by
    unfold encode
    exact List.drop_left' hlen
  rw [htake, hdrop, val_be_fits _ _ ho, val_be_fits _ _ ht]

/-- Two orders that read back differently were written from different numbers, and the
    other way round: the bytes name one handle and one generation. -/
theorem encode_injective (o t o' t' : Nat) (ho : o < 256 ^ OWNER_BYTES)
    (ht : t < 256 ^ TAKEN_BYTES) (ho' : o' < 256 ^ OWNER_BYTES) (ht' : t' < 256 ^ TAKEN_BYTES)
    (h : encode o t = encode o' t') : o = o' ∧ t = t' := by
  have hd : decode (encode o t) = decode (encode o' t') := by rw [h]
  rw [decode_encode o t ho ht, decode_encode o' t' ho' ht'] at hd
  exact Prod.mk.inj (Option.some.inj hd)

/-- Bytes of any other length are not an order: they are refused, not read as numbers. -/
theorem decode_refuses_other_length (bs : Bytes) (h : bs.length ≠ ORDER_BYTES) :
    decode bs = none := by
  unfold decode
  rw [if_neg h]

/-- One byte short and one byte over are both refused. -/
theorem decode_refuses_short_and_long (owner taken b : Nat) :
    decode ((encode owner taken).dropLast) = none ∧
    decode (encode owner taken ++ [b]) = none := by
  constructor
  · apply decode_refuses_other_length
    rw [List.length_dropLast, encode_length]
    decide
  · apply decode_refuses_other_length
    rw [List.length_append, encode_length]
    simp

/-- A publication of a different handle, a restart or another process, is never stale,
    whatever generation is stored: it replaces the roots. -/
theorem other_handle_never_stale (me mine owner taken : Nat) (h : owner ≠ me) :
    ¬ stale me mine owner taken := by
  unfold stale
  intro ⟨ho, _⟩
  exact h ho

/-- A publication of the same handle is stale exactly when the stored generation is
    later than its own: an earlier or equal one (a retry of the commit that wrote
    the roots) goes through. -/
theorem same_handle_stale_iff (me mine taken : Nat) :
    stale me mine me taken ↔ mine < taken := by
  unfold stale
  exact ⟨fun h => h.2, fun h => ⟨rfl, h⟩⟩

/-- The whole decision, from the bytes: a stale publication is refused, written order
    and all. -/
theorem refused_from_written_order (me mine owner taken : Nat) (ho : owner < 256 ^ OWNER_BYTES)
    (ht : taken < 256 ^ TAKEN_BYTES) :
    (match decode (encode owner taken) with
      | some (o, t) => decide (stale me mine o t)
      | none => false) = decide (stale me mine owner taken) := by
  rw [decode_encode owner taken ho ht]

end PublicationOrder

#print axioms PublicationOrder.be_length
#print axioms PublicationOrder.val_be
#print axioms PublicationOrder.decode_encode
#print axioms PublicationOrder.encode_injective
#print axioms PublicationOrder.decode_refuses_other_length
#print axioms PublicationOrder.decode_refuses_short_and_long
#print axioms PublicationOrder.other_handle_never_stale
#print axioms PublicationOrder.same_handle_stale_iff
#print axioms PublicationOrder.refused_from_written_order
