-- A chunk shares its parent's read gate. An ordinary row does not, so
-- matching its stored ID alone must never reveal an unreadable target.
-- Rust: crates/engine/query/src/planner/builder/filter_prep.rs chunk_source_filter
-- and crates/engine/query/src/plan/fk_lookup.rs scan.
namespace ChunkSourceLookup
-- Rust: crates/engine/query/src/plan/type_join/join_side.rs JoinSide::target.
-- A target either declares a back-reference with its own flag or has none.
def targetPrimary (back : Option Bool) : Bool := back.getD false
-- A single-valued join checks a target key only for a real primary back-reference.
theorem target_key (back : Option Bool) : targetPrimary back = true ↔ back = some true := by
  -- Check a missing declaration and both possible declared flags.
  cases back <;> simp [targetPrimary]
-- Only generated chunks with a standalone source ID test may skip the join.
def localId (chunk eligible : Bool) := chunk && eligible
-- A match needs root access, a matching ID and, unless local, target access.
def answer (chunk eligible root target matchesId : Bool) :=
  root && matchesId && (localId chunk eligible || target)
-- The shortcut preserves the joined result when chunk access implies parent access.
theorem same_rows (chunk eligible root target matchesId : Bool)
    (gate : chunk = true → root = true → target = true) :
    answer chunk eligible root target matchesId = (root && matchesId && target) := by
  -- Check each kind of row and access decision, excluding impossible grants.
  cases chunk <;> cases eligible <;> cases root <;> cases target <;>
    simp_all [answer, localId]
-- A single ID fills the whole key only if there is no suffix.
def exact (ids fields : Nat) := ids == 1 && fields == 1
-- A composite key always requires a prefix, whatever the ID count.
theorem composite_prefix (ids extra : Nat) : exact ids (extra + 2) = false := by
  -- Two or more fields cannot be one field.
  simp [exact]
-- One ID on a simple key retains the exact scan and its page limit.
theorem simple_exact : exact 1 1 = true := by
  rfl
end ChunkSourceLookup
