/-!
# HybridKmsEnvelope: the X-Wing key envelope's framing reads back, and refuses the rest

The story, in plain words. A node asking a peer for a document key sends its
fresh X-Wing encapsulation key as one byte string: the version byte `2`, then
the 1216 key bytes. The peer answers once per reply with its X-Wing
ciphertext the same way: `2`, then 1120 bytes. Each wrapped key in the reply
is `2`, then the AES-GCM nonce, ciphertext and tag, then a 32-byte HMAC.

What must never happen:
* a value the code writes fails to read back as the same parts
  (`readKey_frame`, `readCiphertext_frame`, `readSealed_seal`);
* a value read as an X-Wing key that does not start with the version byte, or
  does not have the exact length (`readKey_ok`);
* a version 1 request key (X25519 then ML-KEM-768, 1216 bytes with no version
  byte) read as anything but a refusal (`readKey_versionOne`);
* a sealed key led by another version byte read as anything but a refusal
  (`readSealed_otherVersion`);
* a responder refusing a bare 32-byte X25519 key, the classical request, with
  anything but `ML-KEM-768 key required` (`requestRefusal_classical`);
* a responder sealing to a version 2 value of the right length that is not a
  valid X-Wing key, or refusing it as anything but unsupported
  (`requestRefusal_invalid`, `requestRefusal_sealTo_valid`);
* a sealed key shorter than the version, nonce, tag and HMAC `seal` always
  writes read as anything but truncated (`readSealed_short`).

Bytes are natural numbers here; lengths are the only property the framing
depends on. The cryptography itself is not modelled: the Rust tests check it.
Whether a key's bytes are a valid X-Wing key (FIPS 203's modulus check) is a
predicate `valid` the responder is given, as hpke decides it in the code.

Rust anchors: `versioned`, `Recipient::parse`, `RequestKey::decapsulate`,
`ReplySealer::seal` and `ReplyOpener::open`
(`crates/foundation/crypto/src/encryption/hybrid_ecies.rs`), and
`request_refusal` (`crates/database/kms/src/ecies_envelope.rs`).
-/

namespace HybridKmsEnvelope

-- The version byte of the X-Wing envelope.
def version : Nat := 2

-- The bytes of an X-Wing encapsulation key, and of an X-Wing ciphertext.
def keySize : Nat := 1216
def ciphertextSize : Nat := 1120

-- The bytes of a bare X25519 key, the classical request's key.
def classicalSize : Nat := 32

-- The bytes of an HMAC tag.
def macSize : Nat := 32

-- The bytes of an AES-GCM nonce and tag, around a ciphertext as long as its
-- plaintext: the AES-GCM output of an empty plaintext.
def aeadSize : Nat := 12 + 16

-- Why a value is refused: `crypto::Error::UnsupportedEnvelope`, or a sealed
-- key too short to hold its version, nonce, tag and HMAC.
inductive Refusal where
  -- Another version byte, or the right one with the wrong length.
  | unsupported
  -- A sealed key shorter than the version, nonce, tag and HMAC.
  | truncated
  deriving DecidableEq, Repr

-- Reads a version-led value that must have exactly `size + 1` bytes, as
-- `versioned` does: the version byte first, then the whole length.
def readFramed (size : Nat) : List Nat → Except Refusal (List Nat)
  -- Nothing at all has no version byte.
  | [] => .error .unsupported
  -- Something: the version byte, then the body's length.
  | v :: body =>
    if v = version ∧ body.length = size then .ok body else .error .unsupported

-- An advertised requester key, and a reply's encapsulation.
def readKey : List Nat → Except Refusal (List Nat) := readFramed keySize
def readCiphertext : List Nat → Except Refusal (List Nat) := readFramed ciphertextSize

-- Promise: a key of the right size, led by the version, reads back as itself.
theorem readKey_frame (key : List Nat) (h : key.length = keySize) :
    readKey (version :: key) = .ok key := by
  -- Unfold: the version matches and the size fits.
  simp [readKey, readFramed, h]

-- Promise: a ciphertext of the right size, led by the version, reads back as itself.
theorem readCiphertext_frame (ct : List Nat) (h : ct.length = ciphertextSize) :
    readCiphertext (version :: ct) = .ok ct := by
  -- The same check, with the ciphertext's size.
  simp [readCiphertext, readFramed, h]

-- Promise: whatever reads as a key started with the version byte and has
-- exactly the key's size after it.
theorem readKey_ok (bytes key : List Nat) (h : readKey bytes = .ok key) :
    bytes = version :: key ∧ key.length = keySize := by
  -- Split on the bytes: empty is refused; otherwise follow the one check.
  cases bytes with
  | nil => simp [readKey, readFramed] at h
  | cons v body =>
    -- Unfold the read in the hypothesis.
    simp only [readKey, readFramed] at h
    -- The refused branch contradicts `h`; the accepted one names the parts.
    split at h
    · -- The check passed: the value read is the body itself.
      rename_i hc
      cases h
      -- So the bytes are the version then the key, and the key has its size.
      exact ⟨by rw [hc.1], hc.2⟩
    · -- A refusal is not `ok`.
      contradiction

-- Promise: a version 1 request key, 1216 bytes with no version byte in front,
-- is refused whatever its first byte is.
theorem readKey_versionOne (bytes : List Nat) (h : bytes.length = keySize) :
    readKey bytes = .error .unsupported := by
  -- 1216 bytes are not empty, so split off the first byte.
  cases bytes with
  | nil => simp [keySize] at h
  | cons v body =>
    -- The body then has 1215 bytes, not 1216, so the length check fails.
    simp only [List.length_cons] at h
    simp [readKey, readFramed, keySize] at h ⊢
    omega

-- Promise: a value led by another version byte is refused, as a key and as
-- a ciphertext.
theorem readKey_otherVersion (v : Nat) (body : List Nat) (hv : v ≠ version) :
    readKey (v :: body) = .error .unsupported := by
  -- The version half of the check fails.
  simp [readKey, readFramed, hv]

theorem readCiphertext_otherVersion (v : Nat) (body : List Nat) (hv : v ≠ version) :
    readCiphertext (v :: body) = .error .unsupported := by
  -- The same check decides for a ciphertext.
  simp [readCiphertext, readFramed, hv]

-- What a responder answers a request key with: the classical refusal for a
-- bare X25519 key, otherwise what reading the key gives.
inductive Answer where
  -- `ML-KEM-768 key required`.
  | hybridKeyRequired
  -- `X-Wing key envelope version 2 required`.
  | unsupportedEnvelope
  -- The key read, ready to encapsulate to.
  | sealTo (key : List Nat)
  deriving DecidableEq, Repr

-- `request_refusal` after `Recipient::parse`: the length of a bare X25519 key
-- decides first; a framed key that is not a valid X-Wing key is unsupported.
def requestRefusal (valid : List Nat → Bool) (bytes : List Nat) : Answer :=
  if bytes.length = classicalSize then .hybridKeyRequired
  else match readKey bytes with
    | .ok key => if valid key then .sealTo key else .unsupportedEnvelope
    | .error _ => .unsupportedEnvelope

-- Promise: a bare 32-byte key is refused as the classical request.
theorem requestRefusal_classical (valid : List Nat → Bool) (bytes : List Nat)
    (h : bytes.length = classicalSize) :
    requestRefusal valid bytes = .hybridKeyRequired := by
  -- The first check decides.
  simp [requestRefusal, h]

-- Promise: a version 1 key is refused as unsupported, never sealed to.
theorem requestRefusal_versionOne (valid : List Nat → Bool) (bytes : List Nat)
    (h : bytes.length = keySize) :
    requestRefusal valid bytes = .unsupportedEnvelope := by
  -- 1216 is not 32, and reading the key refuses it.
  have hk := readKey_versionOne bytes h
  simp [requestRefusal, h, hk, keySize, classicalSize]

-- Promise: a version 2 value of the right length that is not a valid X-Wing
-- key gets the version refusal, not a crypto failure the requester never sees.
theorem requestRefusal_invalid (valid : List Nat → Bool) (key : List Nat)
    (h : key.length = keySize) (hv : valid key = false) :
    requestRefusal valid (version :: key) = .unsupportedEnvelope := by
  -- 1217 is not 32, the frame reads back, and the key fails validation.
  have hk := readKey_frame key h
  simp [requestRefusal, hk, hv, h, keySize, classicalSize]

-- Promise: a responder seals only to a valid key.
theorem requestRefusal_sealTo_valid (valid : List Nat → Bool) (bytes key : List Nat)
    (h : requestRefusal valid bytes = .sealTo key) : valid key = true := by
  -- Follow each branch: only the valid one answers `sealTo`.
  unfold requestRefusal at h
  split at h
  · contradiction
  · split at h
    · split at h
      · rename_i hv
        cases h
        exact hv
      · contradiction
    · contradiction

-- A sealed key's parts: the AES-GCM output (nonce, ciphertext, tag) and the HMAC.
structure Sealed where
  body : List Nat
  mac : List Nat

-- The sealed key as `ReplySealer::seal` writes it.
def sealKey (s : Sealed) : List Nat := version :: (s.body ++ s.mac)

-- Reads a sealed key as `ReplyOpener::open` does: the version byte first,
-- then at least the AES-GCM output of an empty plaintext and the HMAC, then
-- the HMAC from the back.
def readSealed : List Nat → Except Refusal Sealed
  -- Nothing at all has no version byte.
  | [] => .error .unsupported
  -- Something: the version, then the length, then the two parts.
  | v :: rest =>
    if v ≠ version then .error .unsupported
    else if rest.length < aeadSize + macSize then .error .truncated
    else
      .ok
        { body := rest.take (rest.length - macSize)
          mac := rest.drop (rest.length - macSize) }

-- Promise: a sealed key with an AES-GCM output at least a nonce and a tag
-- long and a 32-byte HMAC reads back as the same two parts.
theorem readSealed_seal (s : Sealed) (hb : aeadSize ≤ s.body.length)
    (hm : s.mac.length = macSize) :
    readSealed (sealKey s) = .ok s := by
  cases s with
  | mk body mac =>
    simp only at hb hm
    -- The bytes after the version: the body's length and the HMAC's.
    have hlen : (body ++ mac).length = body.length + macSize := by
      simp [hm]
    -- The body is everything before the last thirty-two bytes.
    have hbody : (body ++ mac).take ((body ++ mac).length - macSize) = body := by
      rw [hlen]
      exact List.take_left' (by omega)
    -- The HMAC is the last thirty-two bytes.
    have hmac : (body ++ mac).drop ((body ++ mac).length - macSize) = mac := by
      rw [hlen]
      exact List.drop_left' (by omega)
    -- The version matches, the length covers the nonce, tag and HMAC, and each part is cut
    -- where it was put.
    simp only [sealKey, readSealed, ne_eq, not_true_eq_false, if_false]
    rw [if_neg (by omega), hbody, hmac]

-- Promise: a sealed key led by another version byte, version 1 included, is refused.
theorem readSealed_otherVersion (v : Nat) (rest : List Nat) (hv : v ≠ version) :
    readSealed (v :: rest) = .error .unsupported := by
  -- The version check comes first.
  simp [readSealed, hv]

-- Promise: a version-led value shorter than the smallest block `seal` writes
-- is refused as truncated.
theorem readSealed_short (rest : List Nat) (h : rest.length < aeadSize + macSize) :
    readSealed (version :: rest) = .error .truncated := by
  -- The version passes; the length check refuses.
  simp [readSealed, h]

-- `ReplyOpener::open` is the same version-led read as `readSealed`.
def openReply : List Nat → Except Refusal Sealed := readSealed

-- Promise: `ReplyOpener::open` refuses another version byte before inspecting
-- the body length or authentication tag.
theorem openReply_otherVersion (v : Nat) (rest : List Nat) (hv : v ≠ version) :
    openReply (v :: rest) = .error .unsupported := by
  -- Unfold the alias and apply the version check.
  exact readSealed_otherVersion v rest hv

-- Promise: `ReplyOpener::open` refuses a version 2 value shorter than the
-- nonce, tag and HMAC it always expects.
theorem openReply_short (rest : List Nat) (h : rest.length < aeadSize + macSize) :
    openReply (version :: rest) = .error .truncated := by
  exact readSealed_short rest h

-- The ordered inputs to HKDF's expand: domain separator, recipient key,
-- encapsulation and decapsulation context. `derive_keys` feeds each component
-- separately through `expand_multi_info`, so changing the context changes the
-- label even when the shared secret and both wire values stay the same.
def keyLabel (domain recipient encapsulation context : String) : List String :=
  [domain, recipient, encapsulation, context]

-- Promise: two decapsulations with different responder contexts derive
-- different key labels, so a reply bound to one peer cannot open under another.
theorem derive_keys_context_separation
    (domain recipient encapsulation first second : String)
    (different : first ≠ second) :
    keyLabel domain recipient encapsulation first ≠
      keyLabel domain recipient encapsulation second := by
  -- Reduce list equality to equality of the four components; the last differs.
  intro same
  simp [keyLabel] at same
  exact different same

-- Promise: changing the recipient key also changes the derived label.
theorem derive_keys_recipient_separation
    (domain first second encapsulation context : String)
    (different : first ≠ second) :
    keyLabel domain first encapsulation context ≠
      keyLabel domain second encapsulation context := by
  -- The second component differs, so the labels cannot match.
  intro same
  simp [keyLabel] at same
  exact different same

-- Promise: changing the encapsulation also changes the derived label.
theorem derive_keys_encapsulation_separation
    (domain recipient first second context : String)
    (different : first ≠ second) :
    keyLabel domain recipient first context ≠
      keyLabel domain recipient second context := by
  -- The third component carries the encapsulation.
  intro same
  simp [keyLabel] at same
  exact different same

end HybridKmsEnvelope
