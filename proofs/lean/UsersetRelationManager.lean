import Lean

/-!
# UsersetRelationManager: who may change a document's relationships

The story, in plain words. Someone asks to add or remove a relationship on a
document under a policy. Before the policy's log records it, the node checks
the requester in the same transaction (`authorize_change`). The document's
owner may. Anyone else needs a relation the resource declares and manages by
someone other than the owner, and the acp-rs library's `Evaluation::check_management`,
run over this node's copy of the view (`acp_view::manages`), must find the
requester among its managers: named directly, by a wildcard, or through a
userset on one exact document of another resource. In the bound test that
resource is `nodes`, and its `owner` and `administrator` relations are the
usersets (`nodes->owner`, `nodes->administrator`): relations the policy
declares, not the node administrator's dropped route. A userset on another
document, or a manager of another relation, is no authority. The transaction
validates every read when it commits (`UsersetRelationManager.tla`).

The field names below are the JSON keys the bound Rust test sends, so they
keep their names: `declared` is "the resource declares the relation and a
non-owner manager rule names it"; `nodeAdmin` is "the requester is the current
`administrator` of the exact `nodes` document the userset names".

A delete of a relationship whose target is the requester itself, named as an
actor, needs none of that: the relation only has to be declared (a subject
may always leave, acp1.5 decision 77, `defra.acp.relationship_collection.leave`).
`mayChange` is the whole check; `mayManage` is the part the bound test sends.

What must never happen:
* the owner is refused (`owner_allowed`);
* a subject is refused a delete of a declared relationship naming itself
  (`subject_leaves`), or a delete passes for someone who is neither owner, nor
  manager, nor the target itself (`stranger_delete_denied`), or being the
  target lets anyone add (`add_needs_management`);
* a relation the resource does not declare, or only the owner manages, is
  changed by a non-owner (`undeclared_denied`);
* a userset on another document gives authority (`foreign_node_denied`);
* a direct, wildcard, userset-owner or userset-administrator manager is
  refused (`direct_allowed`, `wildcard_allowed`, `node_owner_allowed`,
  `node_admin_allowed`).

Rust: `authorize_change` in `crates/engine/acp/src/zanzibar/acp/document_acp.rs`;
`manages` in `crates/engine/acp/src/acp_view/mod.rs`. Bound by
`userset_manager_admission_matches_executed_lean_model` in
`crates/entry-points/defra-node/tests/unit/userset_manager.rs`, which runs this
file's `main`.
-/
namespace UsersetRelationManager
open Lean

-- The facts the view and check_management give for one request.
structure Input where
  -- The requester owns the document.
  owner : Bool
  -- The resource declares the relation and a non-owner manager rule names it.
  declared : Bool
  -- The requester is named directly as a manager.
  direct : Bool
  -- A wildcard names every requester as a manager.
  wildcard : Bool
  -- The manager userset names this exact `nodes` document.
  sameNode : Bool
  -- The requester owns that `nodes` document.
  nodeOwner : Bool
  -- The requester is that `nodes` document's current administrator.
  nodeAdmin : Bool
  deriving FromJson, ToJson

-- The rule: the owner, or, for a declared and managed relation, a direct,
-- wildcard or exact-document userset manager.
def mayManage (i : Input) : Bool :=
  i.owner || (i.declared && (i.direct || i.wildcard ||
    (i.sameNode && (i.nodeOwner || i.nodeAdmin))))

-- Promise: the owner may always change its document's relationships.
theorem owner_allowed (i : Input) (h : i.owner = true) : mayManage i = true := by
  -- The first disjunct holds.
  simp [mayManage, h]

-- Promise: a non-owner cannot change a relation the resource does not declare
-- or only the owner manages.
theorem undeclared_denied (i : Input) (owner : i.owner = false) (declared : i.declared = false) :
    mayManage i = false := by simp [mayManage, owner, declared]

-- Promise: with no direct or wildcard naming, a userset on another document
-- gives a non-owner nothing.
theorem foreign_node_denied (i : Input) (owner : i.owner = false) (direct : i.direct = false)
    (wildcard : i.wildcard = false) (same : i.sameNode = false) :
    mayManage i = false := by simp [mayManage, owner, direct, wildcard, same]

-- Promise: a manager named directly may change the relation.
theorem direct_allowed (i : Input) (declared : i.declared = true) (direct : i.direct = true) :
    mayManage i = true := by simp [mayManage, declared, direct]

-- Promise: a manager named by a wildcard may change the relation.
theorem wildcard_allowed (i : Input) (declared : i.declared = true) (wildcard : i.wildcard = true) :
    mayManage i = true := by simp [mayManage, declared, wildcard]

-- Promise: the owner of the exact `nodes` document is a manager through
-- the `nodes->owner` userset.
theorem node_owner_allowed (i : Input) (declared : i.declared = true)
    (same : i.sameNode = true) (owner : i.nodeOwner = true) :
    mayManage i = true := by simp [mayManage, declared, same, owner]

-- Promise: that document's current administrator is a manager through the
-- `nodes->administrator` userset.
theorem node_admin_allowed (i : Input) (declared : i.declared = true)
    (same : i.sameNode = true) (admin : i.nodeAdmin = true) :
    mayManage i = true := by simp [mayManage, declared, same, admin]

-- One change as `authorize_change` sees it: the facts above, whether it is a
-- delete, whether its target is the requester itself as an actor, and whether
-- the resource declares the relation at all.
structure Change where
  -- The management facts.
  input : Input
  -- The change deletes the relationship.
  delete : Bool
  -- The target is the requester itself, named as an actor.
  self : Bool
  -- The resource declares the relation.
  named : Bool

-- The whole check: a delete naming the requester itself on a declared
-- relation, or the management rule.
def mayChange (c : Change) : Bool :=
  (c.delete && c.self && c.named) || mayManage c.input

-- Promise: a subject may always delete a declared relationship naming itself.
theorem subject_leaves (c : Change) (d : c.delete = true) (s : c.self = true)
    (n : c.named = true) : mayChange c = true := by
  -- The first disjunct holds.
  simp [mayChange, d, s, n]

-- Promise: a delete passes only for the owner, a manager, or the target itself.
theorem stranger_delete_denied (c : Change) (m : mayManage c.input = false)
    (s : c.self = false) : mayChange c = false := by
  -- Neither disjunct holds.
  simp [mayChange, m, s]

-- Promise: being the target lets nobody add a relationship; an add needs
-- the management rule.
theorem add_needs_management (c : Change) (a : c.delete = false) :
    mayChange c = mayManage c.input := by
  -- The leave disjunct is false for an add.
  simp [mayChange, a]

-- The bound Rust test sends the facts of its cases as JSON and compares the
-- answers with what the node decided.
def evaluate (json : Json) : Except String Json := do
  let inputs : Array Input ← fromJson? json
  pure <| toJson <| inputs.map fun i => mayManage i
end UsersetRelationManager

def main : IO Unit := do
  let input ← (← IO.getStdin).getLine
  match Lean.Json.parse input >>= UsersetRelationManager.evaluate with
  | .ok output => IO.println output.compress
  | .error error => throw <| IO.userError error
