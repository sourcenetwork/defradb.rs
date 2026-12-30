-- A client inserts the same spelling into JSON and text columns.
-- One stores the parsed value, the other the original characters.
-- A malformed JSON value must fail before any row is written.
-- Rust: crates/database/pg-compat/src/bridge/expr.rs value, into_variables, variables
-- Rust: crates/database/pg-compat/src/bridge/dml.rs translate_insert, translate_update, translate_upsert
-- Rust: crates/database/pg-compat/src/handler/execute.rs translate_sql, run_upsert_rows
-- Rust: crates/database/pg-compat/src/handler/mod.rs handle_mutation_single
namespace PgJsonInput

inductive Column where | text | json -- The destination type decides how to bind a literal.
inductive Cell where | text (source : String) | json (tree : Nat) | absent -- Distinguish raw text, a decoded tree and a missing value.
  deriving DecidableEq -- Two cells agree only if their kinds and contents match.

def bind (parse : String → Option Cell) : Column → String → Option Cell -- The parser either supplies a typed cell or rejects the input.
  | .text, s => some (.text s) -- An ordinary text column keeps the original spelling.
  | .json, s => parse s -- A JSON column receives the parse result.

def plan (parse : String → Option Cell) : List (Column × String) → Option (List Cell) -- Build a complete assignment list before dispatch.
  | [] => some [] -- No more values remain to check.
  | (kind, source) :: rest => do -- Check the next destination and input together.
    let value ← bind parse kind source -- A parse failure stops the entire plan.
    return value :: (← plan parse rest) -- Publish a complete list only if the suffix also succeeds.

-- Only the JSON column receives the parsed value when the two inputs are identical.
theorem decode_once (parse : String → Option Cell) (s : String) (n : Nat) -- Use identical spelling in two differently typed columns.
    (h : parse s = some (.json n)) : -- Assume the literal denotes this JSON tree.
    plan parse [(.json, s), (.text, s)] = some [.json n, .text s] := by -- Keep the tree in JSON and the spelling in text.
  simp [plan, bind, h] -- Expand both bindings using the successful parse.

-- One malformed JSON value prevents every prefix and suffix from being dispatched.
theorem reject_batch (parse : String → Option Cell) (s : String) (h : parse s = none) -- Take a malformed JSON literal.
    (before after : List (Column × String)) : -- It may appear anywhere in a batch.
    plan parse (before ++ (.json, s) :: after) = none := by -- There can be no executable prefix.
  induction before with -- Induct on the values before the bad input.
  | nil => simp [plan, bind, h] -- A leading malformed input fails immediately.
  | cons entry rest ih => -- Consider one more preceding value.
    obtain ⟨kind, source⟩ := entry -- Separate the column from the source spelling.
    cases he : bind parse kind source <;> simp [plan, he, ih] -- The preceding value fails itself or the suffix rejects the batch.

end PgJsonInput
