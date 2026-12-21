/-!
# A transaction's owner determines its projection dispatch

All namespace views borrow the same immutable owner context. No context is a
valid bare transaction. DB's context runs the configured projector, unless
that projector says it projects nothing (`projects_documents()` is false, as for
`GenesisReaders`, which only answers genesis read access): then DB's context
skips. A foreign context refuses a mutation; it never silently skips the
configured work, whatever the projector says.

Rust anchors: `NamespaceView::owner_context` in
`crates/engine/datastore/src/multistore.rs`, and `bound`, `project_document`, and
`project_host_source_change` and `has_document_projector` in
`crates/database/db/src/document_projection.rs`.
ProjectionContext.tla checks commit order.
-/

-- Keep this model's ownership names together.
namespace ProjectionContext

-- Name the three possible ownership observations without erasing errors.
inductive ProjectionOwner where
  -- No projection was configured on this transaction.
  | absent
  -- DB installed its own immutable bound projection.
  | database
  -- A caller installed a value of a type DB does not own.
  | foreign
  -- Equality lets the executable conformance checks compare observations.
  deriving DecidableEq, Repr

-- Each observed owner has exactly one dispatch result.
inductive ProjectionDispatch where
  -- A bare transaction needs no projection.
  | skip
  -- The DB-owned context must run its projector.
  | project
  -- Unknown owner metadata cannot authorize this mutation.
  | refuse
  -- The result can be compared directly in the checks below.
  deriving DecidableEq, Repr

-- Dispatch is determined by the context's actual owner, and, for DB's own
-- context, by whether its projector projects documents at all.
def projectionDispatch (owner : ProjectionOwner) (projects : Bool) : ProjectionDispatch :=
  -- Match ownership before making any permission or projection decision.
  match owner with
  -- Absence remains a valid no-op for a bare transaction.
  | .absent => .skip
  -- A configured DB projection executes, if its projector projects anything.
  | .database => if projects then .project else .skip
  -- A foreign context must never be confused with absence.
  | .foreign => .refuse

-- A foreign owner is refused, rather than silently skipping projection,
-- whatever the projector claims to project.
theorem foreign_owner_refused (projects : Bool) :
    projectionDispatch .foreign projects = .refuse := by
  -- The foreign branch has only the refusal result.
  rfl

-- DB's owner selects the configured projection when its projector projects.
theorem database_owner_projects : projectionDispatch .database true = .project := by
  -- The database branch with a projecting projector has only the project result.
  rfl

-- DB's owner with a genesis-only projector runs no projection.
theorem genesis_only_database_skips : projectionDispatch .database false = .skip := by
  -- The database branch with a non-projecting projector has only the skip result.
  rfl

-- A transaction with no configured owner remains admissible.
theorem absent_owner_skips (projects : Bool) :
    projectionDispatch .absent projects = .skip := by
  -- Only actual absence selects this no-op.
  rfl

-- Only DB's own context, with a projector that projects, can select projection.
theorem projection_requires_database (owner : ProjectionOwner) (projects : Bool) :
    projectionDispatch owner projects = .project -> owner = .database ∧ projects = true := by
  -- Check all three ownership possibilities and both projector answers.
  cases owner <;> cases projects <;> simp [projectionDispatch]

-- End the owner classification model.
end ProjectionContext
