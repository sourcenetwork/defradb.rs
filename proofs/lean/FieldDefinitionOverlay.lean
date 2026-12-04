/-!
# FieldDefinitionOverlay: a partial field block keeps what it does not restate

The story, in plain words. A peer patches a collection and sends the patched
version's field definitions. A field that already exists keeps its stable
`FieldID`, and its new block names the old block as its head, so the receiver
recognises it and replaces that field. The block is allowed to leave a member
out: it may carry no name, no kind, no CRDT type. An omitted member means
"unchanged", so the receiver must keep the value the field already holds. A
brand-new field has nothing to keep, so an omitted member takes the initial
definition's default there.

What must never happen (`overlay_keeps_absent`): an omitted member replacing a
value the field holds, which would rename a field to a placeholder name or
reset its CRDT type on the replica that merely applied a change.
`overlay_states_present` says a member the block does state is applied, so a
lens's rename or kind change still lands. `initial_default` pins the
new-field rule.

Rust anchors: `DbMergeHandler::field_definition_to_description` and the
changed-field overlay in `DbMergeHandler::process_collection_definition_delta`,
`crates/database/db/src/merge/merge_handler/definition.rs`;
`FieldDefinitionDeltaPayload`'s optional members in
`crates/foundation/defra-core/src/block_delta.rs`.
-/

namespace FieldDefinitionOverlay

/-- The members of a field description a block may restate. -/
structure Field where
  -- The field's name.
  name : String
  -- The field's kind, as the schema's string spelling.
  kind : String
  -- The field's CRDT type, as its code.
  crdt : Nat
  deriving DecidableEq, Repr

/-- A field block: the members it states; `none` is an omitted member. -/
structure Block where
  -- The name the block states, if it states one.
  name : Option String
  -- The kind the block states, if it states one.
  kind : Option String
  -- The CRDT code the block states, if it states one.
  crdt : Option Nat

/-- The member a block states, else the value the replaced field holds. -/
def keepOr {α : Type} (stated : Option α) (held : α) : α :=
  match stated with
  | some value => value
  | none => held

/-- The default a new field takes for an omitted member. -/
def defaultName (id : String) : String := s!"field_{id}"

/-- Overlay `block` onto the field it replaces: each member is the block's
statement when it carries one, else the held value. -/
def overlay (held : Field) (block : Block) : Field :=
  { name := keepOr block.name held.name
    kind := keepOr block.kind held.kind
    crdt := keepOr block.crdt held.crdt }

/-- An initial definition has nothing to keep, so an omitted member takes the
initial default. -/
def initial (id : String) (block : Block) : Field :=
  { name := block.name.getD (defaultName id)
    kind := block.kind.getD ""
    crdt := block.crdt.getD 0 }

/-- Promise: an omitted member of a changed field leaves the held value alone. -/
theorem overlay_keeps_absent (held : Field) (block : Block) :
    block.name = none → block.kind = none → block.crdt = none →
      overlay held block = held := by
  intro hname hkind hcrdt
  simp [overlay, keepOr, hname, hkind, hcrdt]

/-- Promise: a member a block states is the member the field takes, so a
lensed rename or kind change still lands. -/
theorem overlay_states_present (held : Field) (block : Block) (name : String)
    (h : block.name = some name) :
    (overlay held block).name = name := by
  simp [overlay, keepOr, h]

/-- Promise: a new field with no name takes the initial placeholder name. -/
theorem initial_default (id : String) (block : Block) (h : block.name = none) :
    (initial id block).name = defaultName id := by
  simp [initial, h]

/-- The old overlay took every member from the block's defaults, so a block
that omits the name renamed the field. -/
def oldOverlay (id : String) (_held : Field) (block : Block) : Field :=
  initial id block

/-- Promise: the old overlay really lost data, which is the bug this rule
prevents. -/
theorem oldOverlay_renames (id : String) (held : Field) (block : Block)
    (h : block.name = none) (hname : held.name ≠ defaultName id) :
    oldOverlay id held block ≠ overlay held block := by
  intro heq
  have oldName : (oldOverlay id held block).name = defaultName id := by
    simp [oldOverlay, initial, h]
  have newName : (overlay held block).name = held.name := by
    simp [overlay, keepOr, h]
  have same := congrArg Field.name heq
  rw [oldName, newName] at same
  exact hname same.symm

end FieldDefinitionOverlay
