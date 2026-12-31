/-!
A collection patch supplies a numeric CRDT type for a new field. The
decoder must keep every byte, including an unnamed code, and refuse a
larger number rather than turn it into a different type.

Rust: crates/foundation/schema/src/ctype.rs
`deserialize`, `from_u8`.
-/
namespace CTypeByte -- The existing from_u8 table includes unknown byte codes.

def decode (code : Nat) : Option (Fin 256) :=
  if h : code < 256 then some ⟨code, h⟩ else none -- Check before dispatch, never reduce modulo 256.

-- Each code that fits in one byte keeps its exact value.
theorem keep (b : Fin 256) : decode b.val = some b := by
  exact dif_pos b.isLt -- Unknown codes preserve their original byte too.

-- A number above 255 is rejected before any type can be selected.
theorem refuse (code : Nat) (h : 256 ≤ code) : decode code = none := by
  exact dif_neg (Nat.not_lt.mpr h) -- There is no byte to dispatch.

-- A successful decode cannot substitute another code for the one supplied.
theorem noAlias (code : Nat) (b : Fin 256) (ok : decode code = some b) : code = b.val := by
  unfold decode at ok -- A successful conversion witnesses the original code.
  split at ok -- Only the in-range branch yields a byte.
  · cases ok -- Identify the returned byte.
    rfl -- Its value is the unchanged input.
  · contradiction -- No rejected integer describes a field.

end CTypeByte -- String names and custom objects bypass numeric dispatch.
