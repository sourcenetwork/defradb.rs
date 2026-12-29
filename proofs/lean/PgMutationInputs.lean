-- The Postgres bridge can change rows from one table. Throwing away a second
-- input can turn a query that matched no rows into a write. Check the shape
-- before reducing it to a target in bridge/mod.rs, parse_statement.
namespace PgMutationInputs

-- Each flag records a separate piece of the parsed SQL, not the final verdict.
inductive Shape where
  -- UPDATE has a target, possibly joined, and an optional FROM.
  | update (joined fromClause : Bool)
  -- DELETE has an optional target list, FROM tables, joins and optional USING.
  | delete (targets : Bool) (tables : Nat) (joined usingClause : Bool)

-- An update must have neither source of extra rows. A delete must also
-- select exactly one FROM input and must not name separate targets.
def admitted : Shape → Bool
  | .update j f => !j && !f
  | .delete t n j u => !t && n == 1 && !j && !u

-- Precisely the two single-input forms can reach target-only planning.
theorem single_input (s : Shape) : admitted s = true ↔
    s = .update false false ∨ s = .delete false 1 false false := by
  -- Inspect each kind and turn its Boolean checks into facts about the fields.
  cases s <;> simp [admitted, and_assoc]

-- The size of the external table never permits the bridge to ignore it.
-- For any number of targets, USING and FROM must each stop the mutation.
theorem extra_input_refused (n : Nat) (j t : Bool) :
    admitted (.update j true) = false ∧ admitted (.delete t n j true) = false := by
  -- These clauses alone rule out the two allowed shapes.
  simp [admitted]

end PgMutationInputs

#print axioms PgMutationInputs.single_input
#print axioms PgMutationInputs.extra_input_refused
