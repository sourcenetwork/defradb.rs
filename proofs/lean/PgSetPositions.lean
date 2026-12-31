-- The two SELECT lists can call the same value by different names. Read each
-- source in its own order, then compare complete rows without their labels.
-- Rust: crates/database/pg-compat/src/handler/query_set_ops.rs
-- bind_set_operation, common_type, translate_set_arm, row_key and apply_set_op.
-- If the first list returns integer 2 and the other double 2.0, UNION must
-- return just one double. Keeping the original type tags would return two.
namespace PgSetPositions -- Keep these SQL names separate from other model families.

-- A slot tells us where to look and what to print above the result.
structure Slot where
  source : String  -- The document field.
  label : String   -- The SQL output label, possibly an alias.

-- A missing field, like a database null, has no value.
abbrev Document (α : Type) := String → Option α
-- A row has one cell per position, not one per distinct label.
abbrev Row (α : Type) := List (Option α)
-- The same claims work for any collection of typed cell keys.
variable {α : Type}

-- Keep the first list's labels but read the supplying list's own fields.
def output (left arm : List Slot) (doc : Document α) : List String × Row α :=
  (left.map Slot.label, arm.map (fun slot => doc slot.source)) -- No lookup by output label.

-- The right arm cannot change even a repeated header.
theorem header (left arm : List Slot) (doc : Document α) :
    (output left arm doc).1 = left.map Slot.label := rfl -- Header depends only on the left.

-- Every position points to its own source, even if the value there is null.
theorem position (left arm : List Slot) (doc : Document α) (i : Nat) :
    (output left arm doc).2[i]? = (arm[i]?).map (fun slot => doc slot.source) := by -- Out-of-range positions are absent on both sides.
  simp [output] -- Looking up after mapping is mapping the lookup.

-- Once the widths agree, there is a cell for each header.
theorem width (left arm : List Slot) (doc : Document α) (h : arm.length = left.length) :
    (output left arm doc).2.length = (output left arm doc).1.length := by -- Compare the two lengths after projection.
  simp [output, h] -- Neither mapping drops repeated occurrences.

-- SQL equality includes pairs of nulls for set operations.
variable [DecidableEq α]
-- Think of the seen set backwards: keep a row only if it is not already present.
def unique : List (Row α) → List (Row α)
  | [] => [] -- No input gives no rows.
  | x :: xs => if x ∈ xs then unique xs else x :: unique xs -- One representative per key.

-- Bind each numeric position before comparing rows. Model the type decision
-- separately from rounding: the payload here is the already converted value.
inductive Numeric where -- PostgreSQL numeric types supported in this path.
  | int8 | float4 | float8 -- Integer, real and double precision.
  deriving DecidableEq -- Different type tags distinguish otherwise equal keys.

def common : Numeric → Numeric → Numeric -- The widest type of the pair.
  | .float8, _ | _, .float8 => .float8 -- A double on either side wins.
  | .float4, _ | _, .float4 => .float4 -- Otherwise a real wins over integer.
  | .int8, .int8 => .int8 -- Two integers stay integers.

def keyed (own peer : Numeric) (value : α) : Row (Numeric × α) :=
  [some (common own peer, value)] -- One position, typed by the whole operation.

-- Swapping the arms cannot change the key of an equal converted value.
omit [DecidableEq α] in
theorem common_key (a b : Numeric) (value : α) :
    keyed a b value = keyed b a value := by -- Both use the same result field.
  cases a <;> cases b <;> rfl -- Check every numeric pair, including equal types.

-- The two copies collapse and the surviving key is double, not integer.
theorem mixed_union :
    unique [keyed .int8 .float8 2, keyed .float8 .int8 2] = [[some (Numeric.float8, 2)]] := by
  simp [keyed, common, unique] -- Both representations of two give the same row.

-- With arm-local tags the very same operation would see two different rows.
theorem local_miss :
    keyed .int8 .int8 2 ≠ keyed .float8 .float8 2 := by
  decide -- The source types really do differ.

-- Removing copies preserves exactly the values that occurred.
@[simp] theorem unique_mem (x : Row α) (xs : List (Row α)) : x ∈ unique xs ↔ x ∈ xs := by
  induction xs with -- Compare each head with the remaining keys.
  | nil => simp [unique] -- Neither list contains anything.
  | cons y ys ih => -- Only the new head could change membership.
    by_cases h : y ∈ ys -- Was it already present?
    · simp only [unique, h, if_true, ih, List.mem_cons] -- Skip a duplicate.
      exact ⟨Or.inr, fun p => p.elim (fun e => e.symm ▸ h) id⟩ -- The tail still has it.
    · simp [unique, h, ih] -- A fresh head is kept.

-- There can never be two copies of a surviving key.
theorem no_copies (xs : List (Row α)) : (unique xs).Nodup := by
  induction xs with -- Start empty and add one row at a time.
  | nil => simp [unique] -- The empty answer has no duplicates.
  | cons y ys ih => -- Skip an old key or prepend a new one.
    by_cases h : y ∈ ys <;> simp [unique, h, ih] -- A new key is absent from the retained tail too.

-- Union takes both inputs and keeps one copy of every row from either.
theorem union_mem (x : Row α) (l r : List (Row α)) :
    x ∈ unique (l ++ r) ↔ x ∈ l ∨ x ∈ r := by simp -- Concatenation is the UNION ALL input.

-- Intersection keeps just the left keys also present on the right.
theorem intersect_mem (x : Row α) (l r : List (Row α)) :
    x ∈ unique (l.filter (fun y => decide (y ∈ r))) ↔ x ∈ l ∧ x ∈ r := by -- The right side acts as a membership test.
  simp -- First filter by right membership, then remove copies.

-- Difference keeps just the left keys missing from the right.
theorem except_mem (x : Row α) (l r : List (Row α)) :
    x ∈ unique (l.filter (fun y => decide (y ∉ r))) ↔ x ∈ l ∧ x ∉ r := by -- Here right membership excludes the row.
  simp -- The opposite filter is used for EXCEPT.

end PgSetPositions -- End of the set-operation laws.
