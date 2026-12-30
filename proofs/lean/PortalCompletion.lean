/-!
A PostgreSQL client executes a named portal twice.
A finished query must not emit another row or run a write twice.
An unfinished stream must still resume, and a fresh binding may run again.

Rust: crates/database/pg-compat/src/handler/protocol.rs
`on_execute`
-/
namespace PortalCompletion -- A PostgreSQL client executes a named portal twice.

inductive Stage where -- Each Bind creates an independent execution state.
  | initial | suspended | finished -- Only a new binding can dispatch SQL.

def execute (stage : Stage) (more : Bool) : Stage × Nat := -- Return the next state and dispatch count.
  match stage with -- Empty results also finish.
  | .finished => (.finished, 0) -- A later Execute returns NoData.
  | .suspended => (if more then .suspended else .finished, 0) -- Continue the existing stream.
  | .initial => (if more then .suspended else .finished, 1) -- Start exactly once.

-- A second Execute cannot repeat the SQL, even if there were no rows on the first page.
theorem once (more again : Bool) : -- Allow both unpaged completion and suspension.
    (execute (execute .initial more).1 again).2 = 0 := by -- No second dispatch from this binding.
  cases more <;> rfl -- Neither a suspended nor a finished result is new.

-- A finished binding stays terminal unless replaced by a new Bind.
theorem terminal (again : Bool) : -- Row limits cannot reopen the query.
    execute (execute .initial false).1 again = (.finished, 0) := by -- No SQL or rows remain.
  rfl -- An empty tail is final.

end PortalCompletion -- Only a fresh binding dispatches again; a suspended stream resumes.
