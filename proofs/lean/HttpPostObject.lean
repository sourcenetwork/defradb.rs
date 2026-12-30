/-!
A GraphQL caller can submit named fields with nested lists or a positional array.
An outer array or duplicate query must never execute, and lists inside valid variables must never be refused.

Rust: crates/surfaces/http/src/handlers/graphql/query.rs
`TransactionalQueryRequest`, `graphql_transactional`
-/
namespace HttpPostObject -- A GraphQL caller can submit named fields with nested lists or a positional array.

inductive Body where                                                 -- Separate the outer shape from nested list contents.
  | array (items : List Nat)                                         -- A positional list has no named query.
  | object (queries : List Nat) (values : List Nat)                  -- Keep repeated query keys until validation.

def decode : Body → Option (Nat × List Nat)                          -- Only validated requests can execute.
  | .object [q] xs => some (q, xs)                                  -- Decode the named query and preserve all nested values.
  | _ => none                                                       -- All other envelopes fail before execution.

-- No number of positional fields can supply a query.
theorem positional (xs : List Nat) : decode (.array xs) = none := rfl -- A list is not a request object.

-- A second query field must not overwrite the first silently.
theorem duplicate (a b : Nat) (rest xs : List Nat) :                 -- Arbitrary extra fields cannot cure the duplicate.
    decode (.object (a :: b :: rest) xs) = none := rfl               -- Only one query is allowed.

-- A valid request keeps nested lists in their original order.
theorem nested (q : Nat) (xs : List Nat) :                           -- Include empty lists as well as populated ones.
    decode (.object [q] xs) = some (q, xs) := rfl                    -- Only the outer envelope must be an object.

end HttpPostObject -- Only a single named query reaches the executor.
