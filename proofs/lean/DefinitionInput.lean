/-!
A CLI caller sends JSON as a patch, migration or lens configuration.
Only a positional dash requests stdin. A file named dash must remain a file.
Two positional dashes must fail before reading input or contacting the node.

Rust: crates/entry-points/cli/src/commands/client/mod.rs
`definition_input`
Rust: crates/entry-points/cli/src/commands/client/collection/document.rs
`execute`
Rust: crates/entry-points/cli/src/commands/client/lens.rs
`execute`
-/
namespace DefinitionInput -- A CLI caller sends JSON as a patch, migration or lens configuration.

inductive Source where -- The command distinguishes positionals and file arguments.
  | text | dash | file -- Inline JSON, a stdin marker, or a literal path.
  deriving DecidableEq -- Compare command argument kinds.

def reads : Source → Source → Option Nat -- Count stdin reads, with no result for an invalid pair.
  | .dash, .dash => none -- Reject the ambiguity without consuming either value.
  | .dash, _ | _, .dash => some 1 -- Exactly one position owns stdin.
  | _, _ => some 0 -- File and inline values need no stdin.

-- A successful command can have at most one stdin owner.
theorem once (a b : Source) (n : Nat) (h : reads a b = some n) : n ≤ 1 := by -- Check every pair of argument kinds.
  cases a <;> cases b <;> simp [reads] at h <;> subst n <;> decide -- Only zero and one are accepted.

-- Only two positional dashes make the choice ambiguous.
theorem conflict (a b : Source) : reads a b = none ↔ a = .dash ∧ b = .dash := by -- Files never trigger this conflict.
  cases a <;> cases b <;> simp [reads] -- Each possible command has one disposition.

end DefinitionInput -- Use one positional stdin source and keep file arguments literal.
