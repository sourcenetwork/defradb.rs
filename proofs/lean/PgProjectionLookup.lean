/-!
A client asks for rows or result columns from a named table.
If the table is missing, sending the request to the engine first can hide
the cause behind an internal error. Resolve the table in the session's
schema and keep absence separate from a failed lookup or an empty result.

Rust: crates/database/pg-compat/src/handler/execute.rs
`translate_sql`, `execute_sql`
Rust: crates/database/pg-compat/src/bridge/dml.rs
`describe_target`
Rust: crates/database/pg-compat/src/handler/protocol.rs
`build_field_infos_for_describe`
Rust: crates/database/pg-compat/src/handler/mod.rs
`session_collections`, `require_collection`
-/
namespace PgProjectionLookup -- A client asks for rows or result columns from a named table.

inductive Lookup where -- The provider can answer or fail independently of a table's contents.
  | missing -- No collection exists in this snapshot.
  | failed (reason : String) -- The snapshot could not be read.
  | found (schema : Nat) -- Preserve the schema selected for this request.

-- This covers only requests that need lookup. Describing a write without
-- RETURNING stops at NoData before the provider is consulted.
def resolve (request : Nat → String) : Lookup → String -- A request can run only with a known schema.
  | .missing => "42P01" -- No relation exists to query.
  | .failed reason => "XX000: " ++ reason -- Report the original failure.
  | .found schema => request schema -- Use the same snapshot for this request.

-- The engine's response cannot replace the missing-table diagnostic.
theorem absent (request : Nat → String) : resolve request .missing = "42P01" := by -- Any downstream answer is irrelevant.
  rfl -- No handler runs for a missing table.

-- A provider failure retains its diagnostic instead of claiming a table is absent.
theorem failed (request : Nat → String) (why : String) : -- A failure can carry any explanation.
    resolve request (.failed why) = "XX000: " ++ why := by -- Report exactly the original message.
  rfl -- This branch cannot be confused with absence.

-- An existing table uses its resolved schema even if the result contains no rows.
theorem known (request : Nat → String) (version : Nat) : -- The schema version need not be the globally newest one.
    resolve request (.found version) = request version := by -- Only successful binding reaches the handler.
  rfl -- Neither the result nor the version is changed.

end PgProjectionLookup -- A failed schema read cannot dispatch a request.
