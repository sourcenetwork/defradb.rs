-- Algebraic correctness of the ACP bitmask helpers and `DenseShortIdMask`.
-- Models crates/building-blocks/acp-contract/src/bitmask.rs words_for, set_all_bits,
-- and crates/building-blocks/acp-contract/src/session.rs DenseShortIdMask.
namespace AcpBitmask

-- Mirrors `words_for(len) = len.div_ceil(64)`.
def wordsFor (len : Nat) : Nat :=
  (len + 63) / 64

-- Promise: `wordsFor 0 = 0`, and for every `len > 0`, `wordsFor len` is the exact
-- minimal number of 64-bit words holding `len` bits.
theorem words_for_exact (len : Nat) :
    (len = 0 → wordsFor len = 0) ∧
    (len > 0 → 64 * (wordsFor len - 1) < len ∧ len ≤ 64 * wordsFor len) := by
  refine ⟨?_, ?_⟩
  · intro h0; subst h0; rfl
  · intro hPos
    simp only [wordsFor]
    omega

-- Exact bit value at position `idx` produced by `set_all_bits(mask, len)`:
-- words `0 .. len / 64` are `u64::MAX` (all 64 bits set), the partial word `len / 64`
-- (when `len % 64 > 0`) has `(1 <<< (len % 64)) - 1` (low `len % 64` bits set, high bits 0),
-- and all subsequent words are 0.
def setAllBitsBit (len idx : Nat) : Bool :=
  let full := len / 64
  let rem := len % 64
  let wordIdx := idx / 64
  let bitOff := idx % 64
  if wordIdx < full then
    true
  else if wordIdx = full ∧ rem > 0 then
    decide (bitOff < rem)
  else
    false

-- Promise: `set_all_bits` sets every bit `idx < len` to `true` and clears every trailing
-- bit `idx ≥ len` to `false`.
theorem set_all_bits_clears_trailing (len idx : Nat) :
    setAllBitsBit len idx = decide (idx < len) := by
  simp only [setAllBitsBit]
  by_cases h1 : idx / 64 < len / 64
  · simp only [h1, ↓reduceIte]
    have hLt : idx < len := by omega
    simp [hLt]
  · simp only [h1, ↓reduceIte]
    by_cases h2 : idx / 64 = len / 64 ∧ len % 64 > 0
    · have ⟨hEq, hRem⟩ := h2
      simp only [hEq, hRem, and_self, ↓reduceIte, decide_eq_decide]
      constructor <;> omega
    · simp only [h2, ↓reduceIte]
      have hGe : ¬(idx < len) := by omega
      simp [hGe]

-- Abstract model of `DenseShortIdMask::contains(short_id)` built from `ids` with
-- `base_short_id = minId` and `span = maxId - minId + 1`.
def denseContains (minId span : Nat) (ids : List Nat) (sid : Nat) : Bool :=
  if sid < minId then
    false
  else if sid - minId ≥ span then
    false
  else
    ids.contains sid

-- Promise: for any list of allowed IDs bounded in `[minId, minId + span)`,
-- `DenseShortIdMask::contains` returns `true` iff `sid ∈ ids`, returns `false`
-- outside `[minId, minId + span)`, and every allowed ID's word index lies strictly
-- within `wordsFor span`.
theorem dense_short_id_mask_sound
    (minId span : Nat) (ids : List Nat) (sid : Nat)
    (hBound : ∀ x, x ∈ ids → minId ≤ x ∧ x - minId < span) :
    (denseContains minId span ids sid = true ↔ sid ∈ ids) ∧
    (sid ∈ ids → (sid - minId) / 64 < wordsFor span) := by
  refine ⟨?_, ?_⟩
  · constructor
    · intro h
      simp only [denseContains] at h
      split at h
      · contradiction
      · split at h
        · contradiction
        · exact List.contains_iff_mem.mp h
    · intro hMem
      have ⟨hGe, hOff⟩ := hBound sid hMem
      have hNotLt : ¬(sid < minId) := by omega
      have hNotGe : ¬(sid - minId ≥ span) := by omega
      simp only [denseContains, hNotLt, hNotGe, ↓reduceIte]
      exact List.contains_iff_mem.mpr hMem
  · intro hMem
    have ⟨_, hOff⟩ := hBound sid hMem
    simp only [wordsFor]
    omega

end AcpBitmask
