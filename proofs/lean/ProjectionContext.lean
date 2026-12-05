/-!
# A transaction's owner determines its projection dispatch

All namespace views borrow the same immutable owner context. No context is a
valid bare transaction. DB's context runs the configured projector. A foreign
context refuses a mutation; it never silently skips the configured work.

Rust anchors: `NamespaceView::owner_context` in
`crates/engine/datastore/src/multistore.rs`, and `bound`, `project_document`, and
`project_host_source_change` in `crates/database/db/src/document_projection.rs`.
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

-- Dispatch is determined by the context's actual owner.
def projectionDispatch (owner : ProjectionOwner) : ProjectionDispatch :=
  -- Match ownership before making any permission or projection decision.
  match owner with
  -- Absence remains a valid no-op for a bare transaction.
  | .absent => .skip
  -- A configured DB projection must execute.
  | .database => .project
  -- A foreign context must never be confused with absence.
  | .foreign => .refuse

-- A foreign owner is refused, rather than silently skipping projection.
theorem foreign_owner_refused : projectionDispatch .foreign = .refuse := by
  -- The foreign branch has only the refusal result.
  rfl

-- DB's owner always selects the configured projection.
theorem database_owner_projects : projectionDispatch .database = .project := by
  -- The database branch has only the project result.
  rfl

-- A transaction with no configured owner remains admissible.
theorem absent_owner_skips : projectionDispatch .absent = .skip := by
  -- Only actual absence selects this no-op.
  rfl

-- Only DB's own context can select projection.
theorem projection_requires_database (owner : ProjectionOwner) :
    projectionDispatch owner = .project -> owner = .database := by
  -- Check all three ownership possibilities, including the refusal case.
  cases owner <;> simp [projectionDispatch]

-- End the owner classification model.
end ProjectionContext
