/-!
# Ed25519KeyAdmission: which 32 bytes become an Ed25519 public key

A caller hands the node 32 bytes and says "this is an Ed25519 public key".
The node takes the bytes as a key only when they name a point on the curve,
are the one encoding that point compresses to, and the point is not of small
order. There are eight points of small order. They are not the public key of
any signer, so no one is meant to hold one, and the node refuses them when it
reads the bytes, before any signature is checked against them.

What must never happen:
* a key of the wrong length is taken as a public key;
* bytes that name no point are taken as a public key;
* a second spelling of one point is taken as a key;
* a small-order point, such as the one written `[1, 0, ..., 0]`, is taken
  as a public key;
* a signature is accepted against a key the node would have refused to read.

Rust anchors: `crates/foundation/crypto/src/keys/ed25519.rs`
`Ed25519PublicKey::from_bytes`, `Ed25519PublicKey::verify`.
-/

namespace Ed25519KeyAdmission

-- What the node can tell about a candidate key before it uses it.
structure Candidate where
  -- The bytes as the caller sent them.
  bytes : List Nat
  -- Whether the bytes name a point on the curve.
  onCurve : Bool
  -- Whether the bytes are the encoding that point compresses to.
  canonical : Bool
  deriving Repr

-- An Ed25519 public key is 32 bytes long.
def keyLength : Nat := 32

-- The encoding of one of the eight small-order points (first).
def firstBytes : List Nat :=
  [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]

-- The encoding of one of the eight small-order points (orderTwo).
def orderTwoBytes : List Nat :=
  [236, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 127]

-- The encoding of one of the eight small-order points (orderFourPlus).
def orderFourPlusBytes : List Nat :=
  [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]

-- The encoding of one of the eight small-order points (orderFourMinus).
def orderFourMinusBytes : List Nat :=
  [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128]

-- The encoding of one of the eight small-order points (orderEightA).
def orderEightABytes : List Nat :=
  [199, 23, 106, 112, 61, 77, 216, 79, 186, 60, 11, 118, 13, 16, 103, 15, 42, 32, 83, 250, 44, 57, 204, 198, 78, 199, 253, 119, 146, 172, 3, 122]

-- The encoding of one of the eight small-order points (orderEightB).
def orderEightBBytes : List Nat :=
  [199, 23, 106, 112, 61, 77, 216, 79, 186, 60, 11, 118, 13, 16, 103, 15, 42, 32, 83, 250, 44, 57, 204, 198, 78, 199, 253, 119, 146, 172, 3, 250]

-- The encoding of one of the eight small-order points (orderEightC).
def orderEightCBytes : List Nat :=
  [38, 232, 149, 143, 194, 178, 39, 176, 69, 195, 244, 137, 242, 239, 152, 240, 213, 223, 172, 5, 211, 198, 51, 57, 177, 56, 2, 136, 109, 83, 252, 5]

-- The encoding of one of the eight small-order points (orderEightD).
def orderEightDBytes : List Nat :=
  [38, 232, 149, 143, 194, 178, 39, 176, 69, 195, 244, 137, 242, 239, 152, 240, 213, 223, 172, 5, 211, 198, 51, 57, 177, 56, 2, 136, 109, 83, 252, 133]

-- The encodings of the eight points of small order.
def smallOrderEncodings : List (List Nat) :=
  [firstBytes, orderTwoBytes, orderFourPlusBytes, orderFourMinusBytes,
   orderEightABytes, orderEightBBytes, orderEightCBytes, orderEightDBytes]

-- A candidate is a small-order point when its bytes are one of those encodings.
def smallOrder (c : Candidate) : Bool := smallOrderEncodings.contains c.bytes

-- The node takes a candidate as a key only when it has the right length, names
-- a point in its one canonical encoding, and that point is not of small order.
def admit (c : Candidate) : Bool :=
  c.bytes.length == keyLength && c.onCurve && c.canonical && !smallOrder c

-- A signature is accepted only for an admitted key; the strict check adds to
-- the admission and never replaces it. `signatureHolds` stands for the
-- signature equation under the strict rules.
def accept (c : Candidate) (signatureHolds : Bool) : Bool :=
  admit c && signatureHolds

-- Promise: the first listed encoding is a one followed by thirty-one zeros, the
-- bytes the Rust tests feed to `from_bytes`. Changing it breaks this proof.
theorem first_bytes_are_one_then_zeros : firstBytes = 1 :: List.replicate 31 0 := by
  decide -- Compare the two lists byte by byte.

-- Promise: those bytes are never admitted, whatever else is said of the candidate.
theorem first_refused (c : Candidate) (hb : c.bytes = firstBytes) :
    admit c = false := by
  simp [admit, smallOrder, smallOrderEncodings, hb] -- The bytes are on the list.

-- Promise: every one of the eight small-order encodings is refused.
theorem small_order_refused (c : Candidate) (e : List Nat)
    (he : e ∈ smallOrderEncodings) (hb : c.bytes = e) : admit c = false := by
  have listed : smallOrderEncodings.contains c.bytes = true := by
    rw [hb] -- The bytes are the listed encoding.
    exact List.elem_eq_true_of_mem he -- A listed encoding is found on the list.
  have h : smallOrder c = true := listed -- That is what `smallOrder` says.
  simp [admit, h] -- The last conjunct is false.

-- Promise: an admitted key has the right length, names a point, is canonical,
-- and is not of small order.
theorem admit_sound (c : Candidate) (h : admit c = true) :
    c.bytes.length = keyLength ∧ c.onCurve = true ∧ c.canonical = true ∧
      smallOrder c = false := by
  simp only [admit, Bool.and_eq_true, beq_iff_eq, Bool.not_eq_true'] at h -- Unpack the checks.
  exact ⟨h.1.1.1, h.1.1.2, h.1.2, h.2⟩ -- Each conjunct is one of the checks.

-- Promise: a signature is never accepted for a key the node would refuse.
theorem accept_needs_admission (c : Candidate) (s : Bool) (h : accept c s = true) :
    admit c = true := by
  simp only [accept, Bool.and_eq_true] at h -- Split the conjunction.
  exact h.1 -- The first half is the admission.

-- Promise: a small-order key accepts no signature at all.
theorem small_order_accepts_nothing (c : Candidate) (s : Bool)
    (h : smallOrder c = true) : accept c s = false := by
  simp [accept, admit, h] -- No admission, so no acceptance.

end Ed25519KeyAdmission

#print axioms Ed25519KeyAdmission.first_bytes_are_one_then_zeros
#print axioms Ed25519KeyAdmission.first_refused
#print axioms Ed25519KeyAdmission.small_order_refused
#print axioms Ed25519KeyAdmission.admit_sound
#print axioms Ed25519KeyAdmission.accept_needs_admission
#print axioms Ed25519KeyAdmission.small_order_accepts_nothing
