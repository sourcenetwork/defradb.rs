-- The story, in plain words.
--
-- A node tells its peers the shape of a query it prepared. The shape travels as
-- a list of bytes. In front of it the node puts ONE byte, the format number, so
-- that a later format can be told apart from this one.
--
-- Who acts: a sender, which wraps a shape, and a receiver, which unwraps it.
-- What can happen: the receiver gets any bytes at all, from any peer.
-- What must never happen: the receiver unwraps a message into a shape other than
-- the one the sender wrapped, or accepts a message of a format it does not know.
--
-- crates/engine/query/src/sagax_bridge/sharing.rs encode_shared_plan wraps, and
-- decode_shared_plan unwraps.

-- Everything here lives under one name so it cannot clash with other proofs.
namespace SagaxPlanEnvelope

-- The format number this version writes and accepts.
def formatNumber : Nat := 1

-- Wrapping: the format number first, then the shape's bytes unchanged.
def encode (shape : List Nat) : List Nat := formatNumber :: shape

-- Unwrapping: an empty message is refused; a message whose first byte is the
-- format number gives back the rest; any other first byte is refused.
def decode : List Nat → Option (List Nat)
  | [] => none
  | first :: rest => if first = formatNumber then some rest else none

-- Promise: unwrapping a wrapped shape gives back exactly that shape.
theorem decode_encode (shape : List Nat) : decode (encode shape) = some shape := by
  -- Open both definitions; the first byte is the format number, so the rest comes back.
  simp [decode, encode]

-- Promise: an empty message is refused.
theorem decode_refuses_empty : decode [] = none := by
  -- This is the first line of the definition of decode.
  rfl

-- Promise: a message of any other format is refused, whatever follows.
theorem decode_refuses_other_format (first : Nat) (rest : List Nat)
    (other : first ≠ formatNumber) : decode (first :: rest) = none := by
  -- Open the definition; the test "first = formatNumber" is false by assumption.
  simp [decode, other]

-- Promise: two different shapes never wrap to the same bytes.
theorem encode_injective (a b : List Nat) (same : encode a = encode b) : a = b := by
  -- Unwrap both sides: each gives back its own shape, and the sides are equal.
  have unwrapped : decode (encode a) = decode (encode b) := by rw [same]
  -- Replace each unwrapping by the shape it returns.
  rw [decode_encode, decode_encode] at unwrapped
  -- "some a = some b" means a = b.
  exact Option.some.inj unwrapped

-- Promise: whatever the receiver accepts is exactly what a sender could have wrapped.
theorem decode_some_is_encoded (message shape : List Nat)
    (accepted : decode message = some shape) : message = encode shape := by
  -- Look at the message: empty, or a first byte followed by the rest.
  cases message with
  | nil =>
    -- An empty message is refused, so it cannot have been accepted.
    simp [decode] at accepted
  | cons first rest =>
    -- Open the definition of decode on a non-empty message.
    simp only [decode] at accepted
    -- Split on whether the first byte is the format number.
    by_cases known : first = formatNumber
    · -- It is: the accepted shape is the rest, so the message is the wrapped shape.
      simp [known] at accepted
      simp [encode, known, accepted]
    · -- It is not: the message was refused, so it cannot have been accepted.
      simp [known] at accepted

end SagaxPlanEnvelope
