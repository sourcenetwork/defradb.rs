/-!+# A radio link keeps legacy and hybrid messages distinct

A link receives one framed body at a time. Its first byte says whether the
body is an Ed25519 hello, Ed25519 proof, datagram, hybrid hello, or hybrid
proof. The receiver accepts only the exact length for that message kind.
Truncating a hybrid message must not turn it into a legacy message. Both
signature halves and the public-key binding are modeled in
`PincHybridIdentity.lean`; transcript ordering is `ProximityLinkHandshake.tla`.

Rust: `crates/database/pinc/src/local_link/proof.rs` `Message::parse`,
`Message::body`. Payload bytes are abstract natural numbers here; the Rust
byte slices supply the byte-range bound and the frame model supplies its cap.
-/

namespace PincLocalLinkIdentity

-- The five body kinds, with no alias between legacy and hybrid forms.
inductive Kind where
  | legacyHello | legacyProof | datagram | hybridHello | hybridProof
  deriving DecidableEq

-- The exact first byte emitted by the Rust encoder.
def tag : Kind → Nat
  | .legacyHello => 1
  | .legacyProof => 2
  | .datagram => 3
  | .hybridHello => 4
  | .hybridProof => 5

-- Unknown first bytes never name a message.
def readTag : Nat → Option Kind
  | 1 => some .legacyHello
  | 2 => some .legacyProof
  | 3 => some .datagram
  | 4 => some .hybridHello
  | 5 => some .hybridProof
  | _ => none

-- Hello bodies contain two 32-byte values; hybrid proofs contain a
-- 1984-byte public key and 3373-byte signature. Datagrams are nonempty.
def validLength : Kind → Nat → Bool
  | .legacyHello, n => n == 64
  | .legacyProof, n => n == 64
  | .datagram, n => n != 0
  | .hybridHello, n => n == 64
  | .hybridProof, n => n == 5357

-- The body is a kind byte followed by exactly its payload.
def encode (kind : Kind) (payload : List Nat) : List Nat :=
  tag kind :: payload

-- Decode the tag, then require its own length rather than guessing another kind.
def decode : List Nat → Option (Kind × List Nat)
  | [] => none
  | first :: payload => (readTag first).bind fun kind =>
      if validLength kind payload.length then some (kind, payload) else none

-- Every valid message comes back with its kind and payload unchanged.
theorem roundtrip (kind : Kind) (payload : List Nat)
    (valid : validLength kind payload.length = true) :
    decode (encode kind payload) = some (kind, payload) := by
  -- Each of the five tags selects its own length check.
  cases kind <;> simp_all [encode, decode, tag, readTag]

-- Changing a payload's length never changes the kind named by its tag.
theorem accepted_kind_is_the_tag (first : Nat) (payload : List Nat)
    (kind : Kind) (body : List Nat)
    (accepted : decode (first :: payload) = some (kind, body)) :
    readTag first = some kind := by
  -- A successful decoder must have read this kind before checking its length.
  simp only [decode] at accepted
  cases found : readTag first with
  | none => simp [found] at accepted
  | some foundKind =>
      rw [found] at accepted
      change (if validLength foundKind payload.length then
        some (foundKind, payload) else none) = some (kind, body) at accepted
      split at accepted
      · simp only [Option.some.injEq, Prod.mk.injEq] at accepted
        exact congrArg some accepted.1
      · contradiction

-- A legacy proof cannot be accepted under the hybrid proof's tag.
theorem legacy_length_is_not_a_hybrid_proof : validLength .hybridProof 64 = false := by
  -- The hybrid proof includes both full public keys and both signatures.
  decide

end PincLocalLinkIdentity
