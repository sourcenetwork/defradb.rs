/-!
A Rust caller constructs an ID directly, parses it or reads JSON.
Different accepted spellings of one version and UUID must never split set membership or
produce different output. Distinct UUIDs must not collapse. Invalid IDs must not be
accepted, and unchecked input must not be rewritten.

Rust: crates/foundation/defra-core/src/types.rs
`new`, `from_str`, `deserialize`
-/
namespace CheckedDocumentId -- A Rust caller constructs an ID directly, parses it or reads JSON.

structure Text where -- Split the spelling from what a successful parse recovered.
  spelling : String -- A client may use separators, braces, or a compact UUID.
  parsed : Option (Nat × Nat) -- A missing pair stands for invalid input.

-- A checked ID uses the parsed pair, not a spelling from the request.
def checked (text : Text) (render : Nat × Nat → String) := text.parsed.map render -- Reuse the canonical renderer.

-- Two accepted spellings have the same stored text under every common renderer.
theorem equivalent (a b : Text) (render : Nat × Nat → String) (h : a.parsed = b.parsed) : -- Compare the actual decoded fields.
    checked a render = checked b render := by -- Equality feeds display, JSON and set membership.
  unfold checked -- Ignore the original strings.
  rw [h] -- Equal fields give the same result.

-- A renderer which distinguishes pairs keeps different identities separate.
theorem distinct (a b : Text) (render : Nat × Nat → String) (faithful : ∀ {x y}, render x = render y → x = y) -- Canonical text must identify the pair.
    (h : a.parsed ≠ b.parsed) : checked a render ≠ checked b render := by -- Do not collapse two UUIDs.
  intro eq -- Suppose two different identities produced the same text.
  apply h -- Recover equality of the parsed values.
  unfold checked at eq -- Compare both optional renderer outputs.
  cases ha : a.parsed <;> cases hb : b.parsed <;> simp [ha, hb] at eq ⊢ -- Reject mixed success and failure.
  exact faithful eq -- A successful rendering preserves the pair.

-- A parse failure cannot yield a checked value.
theorem invalid (a : Text) (render : Nat × Nat → String) (h : a.parsed = none) : -- No parsed components exist.
    checked a render = none := by -- A refusal stays a refusal.
  unfold checked -- A renderer needs a successful input.
  rw [h] -- No string is returned.
  rfl -- Mapping a missing value leaves it missing.

end CheckedDocumentId -- Equivalent spellings store and emit the same checked identity.
