-- Rust: crates/entry-points/cli/src/commands/client/view.rs, ViewAddArgs.
-- Each component may come from an inline flag or a file, never both.
-- Check both conflicts at parse time, before either file is opened.
namespace ViewSources -- Model the two independent argument pairs.

def compatible (inlineValue file : Bool) : Bool := !(inlineValue && file) -- Missing input remains a separate command error.

def parse (q qf s sf : Bool) : Bool := -- A query and SDL are checked independently.
  compatible q qf && compatible s sf -- Both pairs must be unambiguous.

-- Two query sources are refused, regardless of how the schema is supplied.
theorem queryConflict (s sf : Bool) : parse true true s sf = false := rfl -- No file is read.

-- Two SDL sources also prevent the earlier query from being read.
theorem schemaConflict (q qf : Bool) : parse q qf true true = false := by -- The second conflict is decisive.
  cases q <;> cases qf <;> rfl -- Cover every query source combination.

-- A query file with inline SDL and an inline query with an SDL file are both legal.
theorem mixed : parse true false false true = true ∧ parse false true true false = true := by -- Different components may choose different sources.
  exact ⟨rfl, rfl⟩ -- Both checks pass independently.

end ViewSources -- Testo executes the actual CLI against a live node.
