/-!
# KmsKeyEnvelope: the hybrid key envelope's framing reads back, and refuses the rest

The story, in plain words. A node asking a peer for a document key sends its
fresh X-Wing encapsulation key as one byte string: the version byte `2`, then
the 1216 key bytes. The peer answers with its X-Wing ciphertext the same way:
`2`, then 1120 bytes. Each wrapped key is `2`, then a 12-byte nonce, the
AES-GCM ciphertext and tag, and a 32-byte HMAC.

What must never happen:
* a value the code writes fails to read back as the same parts
  (`readKey_advertise`, `readCiphertext_frame`, `readSealed_seal`);
* a value read as an X-Wing key that does not start with the version byte, or
  does not have the exact length (`readKey_ok`);
* a bare 32-byte X25519 key, the classical envelope, read as anything but
  its own refusal (`readKey_classical`, `readCiphertext_classical`);
* another version byte read as anything but a refusal naming that version
  (`readKey_otherVersion`, `readSealed_otherVersion`).

Bytes are natural numbers here; lengths are the only property the framing
depends on. The cryptography itself is not modelled: the Rust tests check it.

Rust anchors: `XWingEncapsulationKey::advertise` and `::from_advertised`
(`crates/foundation/crypto/src/encryption/hybrid/key.rs`),
`EnvelopeSealer::encapsulate_with_rng`, `EnvelopeOpener::decapsulate`,
`EnvelopeSealer::seal_with_rng` and `EnvelopeOpener::open`
(`crates/foundation/crypto/src/encryption/hybrid/schedule.rs`).
-/

namespace KmsKeyEnvelope

-- The version byte of the X-Wing envelope.
def version : Nat := 2

-- The bytes of an X-Wing encapsulation key, and of an X-Wing ciphertext.
def keySize : Nat := 1216
def ciphertextSize : Nat := 1120

-- The bytes of a bare X25519 key, the classical envelope's recipient key.
def classicalSize : Nat := 32

-- The bytes of a nonce, and of an HMAC tag.
def nonceSize : Nat := 12
def macSize : Nat := 32

-- Why a value is refused, as `EnvelopeError` names it.
inductive Refusal where
  -- Nothing was sent.
  | missing
  -- A bare X25519 key: the classical envelope.
  | classical
  -- A version byte other than `2`.
  | unsupported (v : Nat)
  -- The right version with the wrong length.
  | invalid
  -- A sealed key shorter than its fixed parts.
  | truncated
  deriving DecidableEq, Repr

-- The advertised form of a key: the version byte, then the key.
def advertise (key : List Nat) : List Nat := version :: key

-- Reads a version-led value whose body must have `size` bytes, in the order
-- the Rust code checks: empty, then the classical length, then the version
-- byte, then the body's length.
def readFramed (size : Nat) : List Nat → Except Refusal (List Nat)
  -- Nothing at all.
  | [] => .error .missing
  -- Something: first the classical length, then the version, then the size.
  | v :: body =>
    if (v :: body).length = classicalSize then .error .classical
    else if v ≠ version then .error (.unsupported v)
    else if body.length ≠ size then .error .invalid
    else .ok body

-- An advertised recipient key, and a reply's encapsulation.
def readKey : List Nat → Except Refusal (List Nat) := readFramed keySize
def readCiphertext : List Nat → Except Refusal (List Nat) := readFramed ciphertextSize

-- Promise: a key of the right size, advertised, reads back as itself.
theorem readKey_advertise (key : List Nat) (h : key.length = keySize) :
    readKey (advertise key) = .ok key := by
  -- Unfold both sides: the length is not 32, the version is 2, the size fits.
  simp [readKey, readFramed, advertise, h, keySize, classicalSize, version]

-- Promise: a ciphertext of the right size, framed, reads back as itself.
theorem readCiphertext_frame (ct : List Nat) (h : ct.length = ciphertextSize) :
    readCiphertext (version :: ct) = .ok ct := by
  -- The same three checks, with the ciphertext's size.
  simp [readCiphertext, readFramed, h, ciphertextSize, classicalSize, version]

-- Promise: whatever reads as a key started with the version byte and has
-- exactly the key's size after it.
theorem readKey_ok (bytes key : List Nat) (h : readKey bytes = .ok key) :
    bytes = version :: key ∧ key.length = keySize := by
  -- Split on the bytes: empty fails; otherwise follow each check.
  cases bytes with
  | nil => simp [readKey, readFramed] at h
  | cons v body =>
    -- Each refused branch contradicts `h`; the accepted one names the parts.
    simp only [readKey, readFramed] at h
    -- The classical-length branch is a refusal, not `ok`.
    split at h <;> try contradiction
    -- The other-version branch is a refusal, not `ok`.
    split at h <;> try contradiction
    -- The wrong-size branch is a refusal, not `ok`.
    split at h <;> try contradiction
    -- What is left passed every check: the version is 2 and the size fits.
    rename_i _ hv hs
    -- The value read is the body itself.
    cases h
    -- So the bytes are the version then the key, and the key has its size.
    exact ⟨by simp_all, by simp_all⟩

-- Promise: a bare 32-byte value is refused as the classical envelope, as a
-- key and as a ciphertext.
theorem readKey_classical (bytes : List Nat) (h : bytes.length = classicalSize) :
    readKey bytes = .error .classical := by
  -- 32 bytes is not empty, so the classical-length check decides.
  cases bytes with
  | nil => simp [classicalSize] at h
  | cons v body => simp [readKey, readFramed, h]

theorem readCiphertext_classical (bytes : List Nat) (h : bytes.length = classicalSize) :
    readCiphertext bytes = .error .classical := by
  -- The same check decides for a ciphertext.
  cases bytes with
  | nil => simp [classicalSize] at h
  | cons v body => simp [readCiphertext, readFramed, h]

-- Promise: a key led by another version byte is refused naming that version,
-- unless it is the classical length.
theorem readKey_otherVersion (v : Nat) (body : List Nat) (hv : v ≠ version)
    (hl : (v :: body).length ≠ classicalSize) :
    readKey (v :: body) = .error (.unsupported v) := by
  -- Not the classical length, then the version check refuses.
  simp only [List.length_cons] at hl
  simp [readKey, readFramed, hl, hv]

-- A sealed key's parts: nonce, AES-GCM ciphertext with tag, HMAC.
structure Sealed where
  nonce : List Nat
  body : List Nat
  mac : List Nat

-- The sealed key as the Rust code writes it.
def sealKey (s : Sealed) : List Nat := version :: (s.nonce ++ s.body ++ s.mac)

-- Reads a sealed key: the version byte first, then at least the fixed parts,
-- then the nonce from the front and the HMAC from the back.
def readSealed : List Nat → Except Refusal Sealed
  -- Nothing at all is truncated.
  | [] => .error .truncated
  -- Something: the version, then the length, then the three parts.
  | v :: rest =>
    if v ≠ version then .error (.unsupported v)
    else if rest.length < nonceSize + macSize then .error .truncated
    else
      .ok
        { nonce := rest.take nonceSize
          body := (rest.drop nonceSize).take (rest.length - nonceSize - macSize)
          mac := rest.drop (rest.length - macSize) }

-- Promise: a sealed key with a 12-byte nonce and a 32-byte HMAC reads back as
-- the same three parts.
theorem readSealed_seal (s : Sealed) (hn : s.nonce.length = nonceSize)
    (hm : s.mac.length = macSize) : readSealed (sealKey s) = .ok s := by
  cases s with
  | mk nonce body mac =>
    simp only at hn hm
    -- The bytes after the version: their length is the three parts' lengths.
    have hlen : (nonce ++ body ++ mac).length = nonceSize + body.length + macSize := by
      simp [hn, hm]
      omega
    -- The nonce is the first twelve bytes.
    have hnonce : (nonce ++ body ++ mac).take nonceSize = nonce := by
      rw [List.append_assoc]
      exact List.take_left' hn
    -- The body sits between the nonce and the HMAC.
    have hbody : ((nonce ++ body ++ mac).drop nonceSize).take
        ((nonce ++ body ++ mac).length - nonceSize - macSize) = body := by
      rw [hlen, List.append_assoc, List.drop_left' hn]
      exact List.take_left' (by omega)
    -- The HMAC is the last thirty-two bytes.
    have hmac : (nonce ++ body ++ mac).drop ((nonce ++ body ++ mac).length - macSize) = mac := by
      rw [hlen]
      exact List.drop_left' (by simp [hn])
    -- The version matches, the length covers the fixed parts, and each part
    -- is cut where it was put.
    simp only [sealKey, readSealed, ne_eq, not_true_eq_false, if_false]
    rw [if_neg (by omega), hnonce, hbody, hmac]

-- Promise: a sealed key led by another version byte is refused naming it.
theorem readSealed_otherVersion (v : Nat) (rest : List Nat) (hv : v ≠ version) :
    readSealed (v :: rest) = .error (.unsupported v) := by
  -- The version check comes first.
  simp [readSealed, hv]

end KmsKeyEnvelope
