-- A sender cuts a block into pieces. The receiver accepts only a piece of
-- the expected size, then checks the identifier of the whole block.
-- The transfer codecs apply these rules in bitswap/src/chunked.rs
-- write and read, and p2p/src/sync/car/chunked.rs encode and Reader::received.
namespace BlockTransfer

-- Each step takes at most one frame of payload and leaves the rest for later.
def cut (frame : Nat) (bytes : List UInt8) : List UInt8 × List UInt8 :=
  (bytes.take frame, bytes.drop frame)

-- Joining the bytes on either side of a cut gives the original block.
theorem cut_rejoins (frame : Nat) (bytes : List UInt8) :
    (cut frame bytes).1 ++ (cut frame bytes).2 = bytes := by
  exact List.take_append_drop frame bytes

-- A piece produced by a cut fits in the frame's payload budget.
theorem cut_fits (frame : Nat) (bytes : List UInt8) :
    (cut frame bytes).1.length ≤ frame := by
  exact List.length_take_le _ _

-- Accepted pieces fill at most the remainder of the declared block.
def accepts (offset size frame piece : Nat) : Prop :=
  offset ≤ size ∧ 0 < piece ∧ piece = min frame (size - offset)

-- Accepting the next piece keeps the buffer below the admitted byte cap.
theorem append_bounded {offset size frame piece cap : Nat}
    (accepted : accepts offset size frame piece) (admitted : size ≤ cap) :
    offset + piece ≤ cap := by
  obtain ⟨offsetFits, _, rfl⟩ := accepted
  have pieceFits := Nat.min_le_right frame (size - offset)
  omega

-- One unit of fuel permits one more cut before the final piece.
def split (frame : Nat) : Nat → List UInt8 → List (List UInt8)
  | 0, bytes => [bytes]
  | fuel + 1, bytes => (cut frame bytes).1 :: split frame fuel (cut frame bytes).2

-- Joining all pieces in the order they arrived recovers the original bytes.
theorem split_rejoins (frame fuel : Nat) (bytes : List UInt8) :
    (split frame fuel bytes).flatten = bytes := by
  induction fuel generalizing bytes with
  | zero => simp [split]
  | succ n next =>
    simp only [split, List.flatten_cons, next]
    exact cut_rejoins frame bytes

-- A frame count large enough to carry the block never produces an oversized piece.
theorem every_piece_fits (frame fuel : Nat) (bytes : List UInt8)
    (fits : bytes.length ≤ (fuel + 1) * frame) :
    ∀ piece ∈ split frame fuel bytes, piece.length ≤ frame := by
  induction fuel generalizing bytes with
  | zero => simpa [split] using fits
  | succ n next =>
    intro piece member
    simp only [split, List.mem_cons] at member
    rcases member with first | later
    · subst piece
      exact cut_fits frame bytes
    · have restFits : (cut frame bytes).2.length ≤ (n + 1) * frame := by
        simp only [cut, List.length_drop]
        rw [Nat.succ_mul] at fits
        omega
      exact next _ restFits piece later

end BlockTransfer
