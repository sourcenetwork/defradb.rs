/-!
# FieldListFlag: a field block says when a relation holds a list

The story, in plain words. A collection's definition travels between nodes as
blocks: one block for the collection and one for each field it stores. A
field block states the field's kind: a scalar's numeric kind, the collection
a relation points at, or the place in a collection set a self-relation points
at. A view's output can embed a list of another type, `books: [BookView]`.
That field had no block, so a node that received the view did not get `books`
at all. Giving it a block is not enough: a relation's block named only its
target, and a reader took every relation it read for a single object, so
`books` would arrive as one `BookView`, not a list of them.

So the field now has a block, and a relation's block also carries
`isArray: true` when the field holds a list, and leaves the key out when it
does not. Leaving it out is what keeps
every definition without a list relation exactly the bytes, and so the CID,
it had before: such definitions are almost all of them, and their CIDs name
collections every node already shares.

What must never happen:
* a field without a list relation written differently than before
  (`single_is_legacy`), which would move the CID of nearly every collection;
* a field read back as another kind (`decode_encode`), above all a list read
  back as a single object, which the flag prevents;
* a list field and a single field with the same target sharing one block
  (`list_commits`): they are different definitions, so they need different
  CIDs.

`legacyDecode_loses_list` shows why the block needs the flag: read as blocks
were before this rule, a list's block gives a single object. No node ever
wrote such a block, as list relations had none.

A list relation used to have no block at all: it is the secondary side of
its relation, rebuilt from the other side's block. A list of an embedded type
(an `interface` of a view's SDL) has no other side, so it now has a block of
its own; every other secondary side still has none.

Rust anchors: `SdlParser::build_collection` in
`crates/engine/query/src/sdl_parse/builder.rs` (gives a list of an embedded
type a field ID, so it has a block); `field_to_delta_with_priority` in
`crates/foundation/schema/src/cid.rs` (writes the flag);
`FieldDefinitionDeltaPayload::is_array` in
`crates/foundation/defra-core/src/block_delta.rs` (the optional `isArray` key,
skipped when false); `DbMergeHandler::field_definition_to_description` in
`crates/database/db/src/merge/merge_handler/definition.rs` (reads it back).

The model is over the entries of the block, not over bytes: that DAG-CBOR
writes one entry list as one byte string every time is the encoder's,
assumed here, as in `PolicyBindingIdentity`.
-/

namespace FieldListFlag

/-- The kind a field block can state. -/
inductive Kind where
  -- A scalar, by its numeric kind (a scalar list has a numeric kind of its own).
  | scalar (code : Nat)
  -- A relation to another collection, by its collection ID, and whether it holds a list.
  | relation (collection : String) (isArray : Bool)
  -- A relation inside a collection set, by its relative ID, and whether it holds a list.
  | selfRef (relative : Int) (isArray : Bool)
  deriving DecidableEq, Repr

/-- A field block's kind members, as the Rust payload holds them. -/
structure Delta where
  -- `scalarKind`, when the block states one.
  scalarKind : Option Nat
  -- `collectionID`, when the block states one.
  collectionID : Option String
  -- `relativeID`, when the block states one.
  relativeID : Option Int
  -- `isArray`; false is written as no key at all.
  isArray : Bool
  deriving DecidableEq, Repr

/-- One entry of the block as it is written: a key and its value. -/
structure Entry where
  -- The key, such as `collectionID` or `isArray`.
  key : String
  -- The value, written as text in this model.
  value : String
  deriving DecidableEq, Repr

/-- Whether a kind holds a list of related objects. -/
def holdsList : Kind → Bool
  -- A scalar's list-ness is in its numeric kind, never in the flag.
  | .scalar _ => false
  -- A relation says it itself.
  | .relation _ isArray => isArray
  -- So does a self-relation.
  | .selfRef _ isArray => isArray

/-- The block the writer makes for a kind. -/
def encode : Kind → Delta
  -- A scalar states its numeric kind and no flag.
  | .scalar code => ⟨some code, none, none, false⟩
  -- A relation states its target and whether it holds a list.
  | .relation collection isArray => ⟨none, some collection, none, isArray⟩
  -- A self-relation states its relative ID and whether it holds a list.
  | .selfRef relative isArray => ⟨none, none, some relative, isArray⟩

/-- The entries the members other than the flag write: each stated member, in
one fixed order. -/
def baseEntries (d : Delta) : List Entry :=
  -- The scalar kind, if stated.
  (d.scalarKind.map (fun code => [⟨"scalarKind", toString code⟩])).getD [] ++
  -- The target collection, if stated.
  (d.collectionID.map (fun id => [⟨"collectionID", id⟩])).getD [] ++
  -- The relative ID, if stated.
  (d.relativeID.map (fun id => [⟨"relativeID", toString id⟩])).getD []

/-- The entries a block writes: the members, then `isArray` only when true
(`skip_serializing_if = "is_false"`). -/
def entries (d : Delta) : List Entry :=
  -- The flag adds an entry only when it is set.
  baseEntries d ++ (if d.isArray then [⟨"isArray", "true"⟩] else [])

/-- The entries a block wrote before the flag existed: the members alone. -/
def legacyEntries (k : Kind) : List Entry :=
  -- The same members, and never a flag.
  baseEntries (encode k)

/-- The reader: the kind a block states. The target decides the kind, as in
`field_definition_to_description`: a collection ID first, then a relative ID,
then a scalar kind. -/
def decode (d : Delta) : Option Kind :=
  -- Look at which member the block states.
  match d.collectionID, d.relativeID, d.scalarKind with
  -- A target collection: a relation, a list when the flag says so.
  | some collection, _, _ => some (.relation collection d.isArray)
  -- A relative ID: a self-relation, a list when the flag says so.
  | none, some relative, _ => some (.selfRef relative d.isArray)
  -- A scalar kind alone: a scalar.
  | none, none, some code => some (.scalar code)
  -- Nothing stated: the block names no kind.
  | none, none, none => none

/-- Promise: every kind reads back as itself, so a list relation arrives as a
list. -/
theorem decode_encode (k : Kind) : decode (encode k) = some k := by
  -- Check each kind of field in turn; each is one line of `decode`.
  cases k <;> rfl

/-- Promise: a field that holds no list relation writes exactly the entries it
wrote before the flag existed, so its block and CID stay the same. -/
theorem single_is_legacy (k : Kind) (h : holdsList k = false) :
    entries (encode k) = legacyEntries k := by
  -- In each case the flag is false, so it adds nothing to the members.
  cases k with
  -- A scalar never sets the flag.
  | scalar code => simp [entries, legacyEntries, encode]
  -- A single relation leaves the flag false.
  | relation collection isArray =>
    simp [holdsList] at h
    simp [entries, legacyEntries, encode, h]
  -- A single self-relation leaves the flag false.
  | selfRef relative isArray =>
    simp [holdsList] at h
    simp [entries, legacyEntries, encode, h]

/-- Promise: a list relation and a single one to the same collection write
different entries, so they are different definitions with different CIDs. -/
theorem list_commits (collection : String) :
    entries (encode (.relation collection true)) ≠
      entries (encode (.relation collection false)) := by
  -- The list's entries are one longer: the flag's entry.
  intro heq
  have hlen := congrArg List.length heq
  simp [entries, encode, baseEntries] at hlen

/-- The reader before the flag existed: a relation read from a block alone
was always taken as a single object. -/
def legacyDecode (d : Delta) : Option Kind :=
  -- The same reader with the flag ignored.
  decode { d with isArray := false }

/-- Promise: without the flag, a list's block would read back as a single
object, so giving the list a block is not enough by itself. -/
theorem legacyDecode_loses_list :
    legacyDecode (encode (.relation "BookView" true)) ≠ some (.relation "BookView" true) := by
  -- It reads back a single `BookView`, not a list of them.
  decide

end FieldListFlag
