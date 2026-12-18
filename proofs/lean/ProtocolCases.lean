import ProtocolStatement
import Checkpoint

/-!
The program that prints the executable cases of the protocol decisions as JSON.
ProtocolStatement.lean and Checkpoint.lean own the decisions and their cases; this
file only picks which to print:
`lake env lean --run ProtocolCases.lean statement fork-cases`,
`lake env lean --run ProtocolCases.lean checkpoint judge-cases`.

`lake env lean --run ProtocolCases.lean coverage` is the self-check of the cases.
For every decision it prints how many printed cases took each branch the decision
has, and it fails if a branch has none, or if a case took a branch that is not on
the list. So a decision cannot grow a branch that no case exercises.
-/

open Lean

/-- The branches no printed case took, as `decision:branch`. -/
def uncovered (rows : List (String × List (String × Nat))) : List String :=
  rows.flatMap fun (decision, branches) =>
    -- Keep the branches counted zero times.
    (branches.filter fun (_, count) => count == 0).map fun (branch, _) =>
      decision ++ ":" ++ branch

/-- Print the counts and fail if any branch is uncovered or unlisted. -/
def coverage : IO Unit := do
  -- The counts of both owner files.
  let rows := ProtocolStatement.coverage ++ Checkpoint.coverage
  -- One object per decision: branch to count.
  IO.println (Json.mkObj (rows.map fun (decision, branches) =>
    (decision, Json.mkObj (branches.map fun (branch, count) => (branch, toJson count))))).compress
  -- A branch with no case.
  let missing := uncovered rows
  -- A case that took a branch the list does not have.
  let stray := Checkpoint.strayTags.map fun (decision, branch) => decision ++ ":" ++ branch
  if !missing.isEmpty || !stray.isEmpty then
    throw <| IO.userError <| "coverage: no case for " ++ toString missing
      ++ "; unlisted branches taken " ++ toString stray

/-- Route the first word to the file that owns those cases, or run the self-check. -/
def main (args : List String) : IO Unit := do
  match args with
  -- The statement, vote and certificate decisions.
  | "statement" :: rest => ProtocolStatement.main rest
  -- The handoff, checkpoint, verdict, read and seat decisions.
  | "checkpoint" :: rest => Checkpoint.main rest
  -- The self-check of all cases.
  | ["coverage"] => coverage
  -- Anything else.
  | _ => throw <| IO.userError "usage: ProtocolCases <statement | checkpoint> <subcommand> | coverage"
