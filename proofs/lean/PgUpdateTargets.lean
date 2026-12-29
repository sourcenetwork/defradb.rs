-- Rust: crates/database/pg-compat/src/bridge/dml.rs validate_assignment_targets, describe_target
-- Rust: crates/database/pg-compat/src/bridge/mod.rs translate_statement
-- A client sends SET qty = 1, item = 2, qty = 3. The bridge must refuse
-- the whole statement, not pick a winner or let the first row through.
-- Check two promises for lists of any length: only repeated names stop
-- this check, and on a repeat no part of the batch reaches the writer.
-- Each pair is a parsed name and its value. We need no database or SQL
-- evaluator because the values have no say in whether a name repeats.
namespace PgUpdateTargets

-- Rust remembers earlier names. Here we look ahead instead: a repeat
-- always has both an earlier occurrence and a later one.
def accepts {α : Type} : List (String × α) → Bool  -- α can be any kind of value.
  | [] => true  -- No names left, so no repeats.
  | (name, _) :: rest =>  -- Take the first pair and ignore its value.
    if name ∈ rest.map Prod.fst then false else accepts rest  -- Look for its name in the remaining pairs.

-- The two-way arrow means the check cannot miss a repeat or invent one.
theorem exact_targets {α : Type} (assignments : List (String × α)) :
    accepts assignments = true ↔ (assignments.map Prod.fst).Nodup := by  -- Nodup: no name occurs twice.
  induction assignments with  -- Start empty, then show adding one pair preserves the claim.
  | nil => simp [accepts]  -- The empty list passes and has no repeats.
  | cons pair rest ih =>  -- ih is the claim already proved for the shorter list.
    obtain ⟨name, value⟩ := pair  -- Separate the name from its assigned value.
    by_cases h : name ∈ rest.map Prod.fst  -- Does the first name occur again?
    · simp only [accepts, if_pos h, List.map_cons, List.nodup_cons, h]  -- Yes: both checks find it.
      simp  -- Both sides are false, so they agree.
    · simp only [accepts, if_neg h, List.map_cons, List.nodup_cons, h]  -- No: set this name aside.
      simpa using ih  -- The remaining question is exactly the shorter-list claim.

-- Model the bridge's one decision before it sends any rows to storage.
def dispatch {α β : Type} (assignments : List (String × α)) (batch : List β) :=
  if accepts assignments then batch else []  -- Send every row or none of them.

-- Even a first row that would not hit a conflict must stay back.
theorem no_prefix {α β : Type} (assignments : List (String × α)) (batch : List β)
    (repeated : ¬ (assignments.map Prod.fst).Nodup) : dispatch assignments batch = [] := by
  simp [dispatch, exact_targets, repeated]  -- A repeated name rules out the branch that sends rows.

end PgUpdateTargets
