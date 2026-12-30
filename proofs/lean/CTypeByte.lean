-- Rust: schema/src/ctype.rs, numeric branch of CType::deserialize.
namespace CTypeByte -- The existing from_u8 table includes unknown byte codes.

def decode (code : Nat) : Option (Fin 256) :=
  if h : code < 256 then some ⟨code, h⟩ else none -- Check before dispatch, never reduce modulo 256.

theorem keep (b : Fin 256) : decode b.val = some b := by
  exact dif_pos b.isLt -- Unknown codes preserve their original byte too.

theorem refuse (code : Nat) (h : 256 ≤ code) : decode code = none := by
  exact dif_neg (Nat.not_lt.mpr h) -- There is no byte to dispatch.

theorem noAlias (code : Nat) (b : Fin 256) (ok : decode code = some b) : code = b.val := by
  unfold decode at ok -- A successful conversion witnesses the original code.
  split at ok -- Only the in-range branch yields a byte.
  · cases ok -- Identify the returned byte.
    rfl -- Its value is the unchanged input.
  · contradiction -- No rejected integer describes a field.

end CTypeByte -- String names and custom objects bypass numeric dispatch.
