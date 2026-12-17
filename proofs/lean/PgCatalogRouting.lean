import Std

/-!
# PgCatalogRouting: parsed catalog references control routing and projection

Who acts: the PostgreSQL compatibility layer classifies the relations in a
parsed SELECT, builds the selected output columns, and uses that same list for
Describe and Execute.

What can happen: a user table is mistaken for a catalog table, a query
qualified with the user's own schema is treated as a system view, or Execute
reads a different field than Describe announced.

What must never happen: text such as `pg_catalog` in a comment or cast changes
routing, a user table such as `pg_events` is routed to catalog handling, or the
described column and the executed field disagree in position or alias.

Rust owner: crates/database/pg-compat/src/bridge/catalog.rs
`is_system_catalog_query`, `table_class`, `parse_projection`;
crates/database/pg-compat/src/handler/catalog.rs `describe_system_catalog`,
`handle_system_catalog`.
-/
namespace PgCatalogRouting

-- A parsed relation occurrence: either an unqualified table or schema.table.
inductive Relation where
  | bare (name : String) -- A table written without a schema.
  | qualified (schema name : String) -- A table written as schema.table.
  deriving Repr, DecidableEq

-- The bare PostgreSQL metadata views this compatibility layer recognizes.
def knownPg : String → Bool
  | "pg_type" => true -- Type discovery.
  | "pg_indexes" => true -- Index introspection.
  | "pg_index" => true -- Primary-key lookup.
  | "pg_attribute" => true -- Primary-key lookup.
  | "pg_enum" => true -- Enum introspection.
  | "pg_class" => true -- Relation introspection.
  | "pg_namespace" => true -- Schema introspection.
  | "pg_constraint" => true -- Constraint introspection.
  | "pg_attrdef" => true -- Default introspection.
  | _ => false -- Every other bare table is a user table.

-- A parsed relation routes to catalog handling only when its schema is a
-- system schema or it is a recognized unqualified PostgreSQL metadata view.
def isCatalog : Relation → Bool
  | .bare name => knownPg name -- Bare names use the recognized metadata list.
  | .qualified schema _ => -- A qualified name uses its explicit schema.
      schema = "information_schema" || schema = "pg_catalog"

-- A query's FROM and JOIN relations route through catalog handling when any
-- parsed occurrence is a catalog relation.
def referencesCatalog (relations : List Relation) : Bool :=
  relations.any isCatalog -- Comments and casts never enter this list.

-- Promise: the reported user table `pg_events` stays on normal translation.
theorem user_table_not_catalog :
    referencesCatalog [.bare "pg_events"] = false := by
  decide -- The unknown bare table is not in `knownPg`.

-- Promise: a system-view spelling in the user's own schema is still a user table.
theorem user_schema_not_catalog :
    referencesCatalog [.qualified "public" "pg_indexes"] = false := by
  decide -- An explicit non-system schema wins over the view name.

-- Promise: any relation explicitly in pg_catalog is recognized, so an
-- unsupported one is refused instead of falling through as a user table.
theorem pg_catalog_schema_always_recognized (name : String) :
    isCatalog (.qualified "pg_catalog" name) = true := by
  simp [isCatalog] -- The explicit pg_catalog schema always classifies as catalog.

-- Promise: any relation explicitly in information_schema is recognized.
theorem information_schema_always_recognized (name : String) :
    isCatalog (.qualified "information_schema" name) = true := by
  simp [isCatalog] -- The explicit information_schema schema always classifies as catalog.

-- One base field in a catalog dataset.
structure Field where
  source : String -- The source occurrence alias.
  column : String -- The column name inside that source.
  deriving Repr, DecidableEq

-- One selected output: the field index Execute reads and the name Describe emits.
structure Output where
  field : Nat -- Index into the flattened catalog field list.
  name : String -- The selected column name or SQL alias.
  deriving Repr, DecidableEq

-- Describe announces the names of the selected outputs in SELECT order.
def describe (outputs : List Output) : List String :=
  outputs.map Output.name -- Keep every alias in its selected position.

-- Execute reads the selected field index for each output in SELECT order.
def executeRow (outputs : List Output) (row : List String) : List (Option String) :=
  outputs.map (fun output => row[output.field]?) -- Read only the announced field.

-- Promise: Describe and Execute always have the same column width.
theorem describe_execute_same_width (outputs : List Output) (row : List String) :
    (describe outputs).length = (executeRow outputs row).length := by
  simp [describe, executeRow] -- Both are maps over the same output list.

-- Promise: at every selected position, Execute reads the field attached to the
-- same output whose name Describe announced.
theorem execute_uses_described_output (outputs : List Output) (row : List String)
    (index : Nat) :
    (executeRow outputs row)[index]? =
      Option.map (fun output => row[output.field]?) outputs[index]? := by
  simp [executeRow] -- Both sides look up the same output position.

-- Promise: aliases are preserved in Describe order.
theorem describe_preserves_alias (outputs : List Output) (index : Nat) :
    (describe outputs)[index]? = (outputs[index]?).map Output.name := by
  simp [describe] -- The map applies Output.name at every position unchanged.

-- A one-column aliased projection selects field 1 and reports `name`.
private def aliasedProjection : List Output :=
  [{ field := 1, name := "name" }] -- Select table_name under the alias `name`.

-- A wrong projection reads the schema field while keeping the same alias.
private def wrongProjection : List Output :=
  [{ field := 0, name := "name" }] -- Read table_schema under the alias `name`.

-- Promise: the aliased projection reports `name` and reads the selected field.
theorem aliased_projection_case :
    describe aliasedProjection = ["name"] ∧ -- Describe reports the alias.
      executeRow aliasedProjection ["table_schema", "pg_events"] = [some "pg_events"] := by
  decide -- The concrete projection reads the selected field and preserves its alias.

-- Red example: reading the schema field instead returns the wrong value while
-- keeping the same announced alias.
theorem wrong_field_changes_the_value :
    executeRow wrongProjection ["table_schema", "pg_events"] ≠
      executeRow aliasedProjection ["table_schema", "pg_events"] := by
  decide -- Different field indices read different catalog columns.

end PgCatalogRouting
