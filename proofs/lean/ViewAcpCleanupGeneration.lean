import Std.Tactic

/-!
A cleanup reserves an engine ID before committing its claim. Regolith keeps
that reservation whenever the claim survives a crash. The high word marks
the new encoding so it cannot equal any legacy process-local u64 token.
Rust: `view_acp_durable_token` in `crates/database/db/src/txn/mod.rs` and
`DB::claim_view_acp_cleanup` in `crates/database/db/src/txn/registry/views.rs`.
-/
namespace ViewAcpCleanupGeneration

-- A legacy counter or an engine allocation fits in an unsigned 64-bit word.
abbrev Word := Fin 18446744073709551616

-- New tokens occupy the next word-sized interval, outside the legacy range.
def encode (id : Word) : Nat := 18446744073709551616 + id.val

-- A new cleanup token never equals an old process-local token.
theorem legacy_is_distinct (legacy id : Word) : legacy.val < encode id := by
  -- The legacy upper bound is below the new encoding's lower bound.
  have bound := legacy.isLt
  simp only [encode]
  omega

-- Distinct engine allocations always give distinct cleanup tokens.
theorem encoding_is_injective (a b : Word) : encode a = encode b ↔ a = b := by
  -- Removing the common high word leaves exactly the original IDs.
  simp [encode, Fin.ext_iff]

-- Increasing engine allocations remain increasing across process restarts.
theorem allocation_order_is_preserved (a b : Word) (ordered : a.val < b.val) :
    encode a < encode b := by
  -- Adding the same high word preserves the allocator's strict ordering.
  exact Nat.add_lt_add_left ordered _

-- Every encoded token fits in the u128 representation used by Rust.
theorem encoded_token_fits (id : Word) :
    encode id < 340282366920938463463374607431768211456 := by
  -- A 64-bit ID plus one high word needs at most 65 bits.
  have bound := id.isLt
  simp only [encode]
  omega

end ViewAcpCleanupGeneration
