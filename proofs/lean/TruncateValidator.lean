-- A truncate may remove rows only after its embedder accepts the request.
-- Rust: crates/engine/query/src/runner/mutation.rs authorize_truncate gates execute_parsed_mutations.
-- Rust: crates/engine/query/src/runner/prepare.rs prepare_mutations asks only for an executable truncate.
namespace TruncateValidator -- Keep these promises separate from other proofs.
structure Request where -- The memo key carries the whole authorization context.
  identity : Option Nat -- A canonical identity, or the anonymous caller.
  collection : Nat -- A canonical full collection version.
  selection : Option Nat -- A canonical effective filter, or the whole collection.
  deriving DecidableEq -- Exact requests can be compared without guessing.
theorem exact_approval_selection (approved requested : Request) -- An approval cannot broaden selection.
    (same : approved = requested) : approved.selection = requested.selection := by
  exact congrArg Request.selection same -- Equal full keys have equal selection fields.
def removes (accepted : Bool) (selected : Bool) : Bool := -- A row needs both permissions.
  accepted && selected -- Acceptance alone does not broaden the filter.
theorem refusal_preserves (selected : Bool) : -- Refusal preserves every row.
    removes false selected = false := by
  simp [removes] -- False acceptance makes removal impossible.
theorem acceptance_preserves_filter (selected : Bool) : -- Acceptance keeps the original selection.
    removes true selected = selected := by
  simp [removes] -- True acceptance leaves the filter unchanged.
def preparesTruncate (containsTruncate explained : Bool) : Bool := -- These are the plan checks before asking.
  containsTruncate && !explained -- Only an actual truncate needs a decision.
theorem no_explain_preparation (containsTruncate : Bool) : -- Explain never prepares a truncate callback.
    preparesTruncate containsTruncate true = false := by
  simp [preparesTruncate] -- The explain guard rules out preparation.
end TruncateValidator -- These promises cover the gate, not storage internals.
