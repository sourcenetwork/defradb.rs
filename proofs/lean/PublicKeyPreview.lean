/-!
# PublicKeyPreview — reporting invalid key text

The verifier shows the caller as many whole characters as fit. It must
not split a character or omit a character that fits. Search down from the
byte limit to model Rust's `str::floor_char_boundary`.

Rust: `crates/foundation/crypto/src/keys/generation.rs` `public_key_from_string`.
-/
namespace PublicKeyPreview

-- A mark is a byte offset where a new character may start, including the end.
def cut (mark : Nat → Bool) : Nat → Nat
  | 0 => 0 -- The empty prefix always fits.
  | n + 1 => if mark (n + 1) then n + 1 else cut mark n -- Step back if inside a character.

-- The cut lands on a character boundary and no later boundary fits the byte budget.
theorem whole_and_longest (mark : Nat → Bool) (start : mark 0 = true) (limit : Nat) :
    mark (cut mark limit) = true ∧ cut mark limit ≤ limit ∧
    ∀ p ≤ limit, mark p = true → p ≤ cut mark limit := by
  induction limit with -- Increase the byte budget one step at a time.
  | zero => simp [cut, start] -- No other cut can fit.
  | succ n ih => -- Use the longest prefix for n if the next byte splits a character.
    simp only [cut] -- Check the last byte offset first.
    split -- Is the new limit itself a boundary?
    · rename_i fits -- The limit itself is a mark.
      exact ⟨fits, Nat.le_refl _, fun _ h _ => h⟩ -- No allowed prefix can exceed the limit.
    · rename_i inside -- Otherwise the previous answer still fits.
      refine ⟨ih.1, Nat.le.step ih.2.1, ?_⟩ -- The old cut stays within the larger budget.
      intro p bound valid -- Any fitting mark must also fit the smaller budget.
      have different : p ≠ n + 1 := fun eq => inside (eq ▸ valid) -- A mark cannot split a character.
      exact ih.2.2 p (by omega) valid -- The induction bound covers every remaining candidate.

end PublicKeyPreview
