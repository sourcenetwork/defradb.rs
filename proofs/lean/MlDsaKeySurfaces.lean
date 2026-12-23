-- A host supplies key and signature bytes, and the CLI gives a user a key to reuse.
-- The byte limits must admit the real sizes, and the marker must preserve the seed.
-- These rules model register_bytes, Host::sign_now, signature, IdentityNewArgs::execute,
-- decode_identity_hex, StartArgs::identity_from_hex and KeyHandle::get_key_bytes.

-- The CLI puts this marker before the seed (hex text) or before the bytes in the keyring.
def mlDsaMarker : List Char := "mldsa65:".toList

-- A consumer drops exactly the marker's length after recognizing it.
theorem mlDsaMarkerRoundTrip {Element : Type} (marker seed : List Element) :
    (marker ++ seed).drop marker.length = seed := by
  -- Removing an appended list's first component leaves the second component.
  simp

-- The marked binary key has the marker and exactly 32 seed bytes.
theorem mlDsaStoredLength (seed : List Nat) (size : seed.length = 32) :
    (mlDsaMarker.map Char.toNat ++ seed).length = 40 := by
  -- The marker contributes eight bytes.
  simp [mlDsaMarker, size, String.toList]

-- The host may pass only a nonempty value within the limit for its key type.
def fitsRemoteBound (size limit : Nat) : Prop :=
  0 < size ∧ size ≤ limit

-- Registration and signing admit the full FIPS 204 encodings.
theorem mlDsaRemoteBounds :
    fitsRemoteBound 1952 1952 ∧ fitsRemoteBound 3309 3309 := by
  -- Each encoding exactly fits the applicable limit.
  simp [fitsRemoteBound]

-- The same limits exclude any larger key or signature before its bytes are read.
theorem mlDsaRemoteOversized (keySize sigSize : Nat)
    (keyLarge : 1952 < keySize) (sigLarge : 3309 < sigSize) :
    ¬ fitsRemoteBound keySize 1952 ∧ ¬ fitsRemoteBound sigSize 3309 := by
  -- A size above a limit cannot also be at or below it.
  exact ⟨fun fits => Nat.not_le_of_lt keyLarge fits.2,
         fun fits => Nat.not_le_of_lt sigLarge fits.2⟩
