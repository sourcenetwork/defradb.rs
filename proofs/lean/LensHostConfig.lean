/-!
An operator runs lens-host on an array of documents. Only a recognized configuration may run.
A misspelled module list must never return the original array as a successful transformation.
Valid lists are executed in order; an empty pipeline must preserve even null entries.

Rust: tools/lens-host/src/main.rs
`HostConfig`, `run`
-/
namespace LensHostConfig -- An operator runs lens-host on an array of documents. Only a recognized configuration may run.

inductive Choice where -- Decide what the host does before processing input.
  | refuse -- The file has an unsupported key.
  | identity -- There are no modules to run.
  | run (modules : List Nat) -- The numbers name modules in their supplied order.

def decide (unknown : Bool) (modules : List Nat) : Choice := -- Keep key validation separate from the empty case.
  if unknown then .refuse else -- Reject a misspelling even if a valid key was also present.
    match modules with -- Only recognized files get here.
    | [] => .identity -- Leave the array untouched.
    | xs => .run xs -- Run the whole list.

-- Unsupported fields cannot reach either success branch.
theorem refusal (xs : List Nat) : decide true xs = .refuse := by -- Include files with mixed keys.
  rfl -- Key validation comes first.

-- A valid empty configuration selects identity.
theorem empty : decide false [] = .identity := by -- No unknown field and no modules.
  rfl -- This is the only identity branch.

-- A recognized nonempty list is passed on without dropping or reordering a module.
theorem modules (first : Nat) (rest : List Nat) : -- Name the first module so the list is nonempty.
    decide false (first :: rest) = .run (first :: rest) := by -- The entire sequence reaches the engine.
  rfl -- Unfold the two decisions.

end LensHostConfig -- Known lists run and only a valid empty configuration selects identity.
