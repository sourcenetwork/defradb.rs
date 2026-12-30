/-!
A GraphQL reader can send no variables, an empty parameter, or JSON.
An empty parameter must never fail, valid bindings must never vanish, and malformed input must never run.

Rust: crates/surfaces/http/src/handlers/graphql/query.rs
`graphql_get`
-/
namespace HttpGetVariables -- A GraphQL reader can send no variables, an empty parameter, or JSON.

inductive Input where                                               -- Distinguish the decoded parameter from a missing one.
  | missing | empty | object (value : Nat) | broken                 -- Represent a binding by its numeric value.

def run : Input → Option (Option Nat)                               -- No outer result means the read did not run.
  | .missing | .empty => some none                                  -- Both use the query's own defaults.
  | .object value => some (some value)                              -- Forward the supplied value, including zero.
  | .broken => none                                                 -- Never send malformed JSON to the executor.

-- An empty parameter has exactly the effect of omission.
theorem equivalent : run .empty = run .missing := rfl              -- Both perform one unbound read.

-- A populated binding is neither erased nor replaced by the default.
theorem populated (n : Nat) : run (.object n) = some (some n) := rfl -- The value is unchanged.

-- Malformed nonempty input never reaches execution.
theorem malformed : run .broken = none := rfl                       -- A space alone is not an empty parameter.

end HttpGetVariables -- Only the empty value is treated like omission.
