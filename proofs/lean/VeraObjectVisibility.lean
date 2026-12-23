/-!
# VeraObjectVisibility: a document is public only on its own statement

The story, in plain words. Vera answers one of four things about a document:
it is live, it was archived, it was never registered under a live policy, or
its policy retired. "Never registered" hides two cases Vera cannot tell
apart: a document added without an identity, which has no owner, and a
document whose creator's registration is still on its way. The document's
first block tells them apart. A node in Vera mode signs every block it
writes, and the first block of a document added without an identity states,
under that signature, that the document has no owner; a node that stores the
block records the statement.

A document with the statement is public and is never given an owner, whatever
somebody registers under its id later. A document without it that Vera holds
no registration for waits: nobody reads it and nothing merges until its
registration lands. A replicated block with no signature is refused for good.

One rule says who governs a change, for the gate that admits a document and
for the write check on its updates: the document's own live registration;
else, for a document with no owner in a branchable collection whose own
registration is live, the collection's; else nobody. An update needs its
signer's grant on whichever registration governs it. Archived objects and
retired policies stay closed.

Rust anchors: `Block::no_owner` in
`crates/foundation/defra-core/src/block.rs`; `UnownedDocuments` in
`crates/engine/acp/src/unowned.rs`; `ExternalDocumentAcp::stated` in
`crates/engine/acp/src/external.rs`; `ObjectRegistration` in
`crates/engine/vera/src/provider.rs`;
`VeraDocumentACP::document_registration` in `crates/engine/vera/src/dac.rs`;
`refuses_unsigned` in `crates/database/db/src/merge/unsigned.rs`;
`governed_by` and the strict merge gates in
`crates/database/db/src/merge/acp_merge_handler.rs`.
-/

namespace VeraObjectVisibility

-- The provider's four registration answers.
inductive Registration where
  | live
  | archived
  | absent
  | retiredPolicy
deriving DecidableEq, Repr

-- Who governs a change to a document.
inductive Governor where
  -- The document's own live registration.
  | document
  -- Its branchable collection's live registration.
  | collection
  -- Nobody: the document has no owner and no registered collection.
  | nobody
  -- Nothing yet: its creator's registration is awaited.
  | awaited
  -- Nothing ever: archived, or its policy retired.
  | closed
deriving DecidableEq, Repr

-- Whether an archive or a retired policy closed the object for good.
def closed : Registration → Bool
  | .archived => true
  | .retiredPolicy => true
  | _ => false

-- Whether the document has no owner: its first block says so (`stated`) and
-- nothing closed it. A live registration under its id changes nothing.
def unowned (stated : Bool) (state : Registration) : Bool :=
  stated && !closed state

-- A read is public only for a document with no owner.
def readAllowed (stated : Bool) (state : Registration) : Bool :=
  unowned stated state

-- A block with no signature (`signed` false) is refused before any gate.
def refused (signed : Bool) : Bool := !signed

-- Who governs: closed state nobody ever; a document with no owner its
-- collection when that is registered (`collectionLive`), else nobody; a
-- live registration the document itself; anything else waits.
def governor (stated collectionLive : Bool) (state : Registration) : Governor :=
  if closed state then .closed
  else if unowned stated state then (if collectionLive then .collection else .nobody)
  else match state with
    | .live => .document
    | _ => .awaited

-- The gate that admits a document lets a signed block through when
-- somebody, or nobody, governs it, and holds what waits or is closed.
def mergeAllowed (signed stated collectionLive : Bool) (state : Registration) : Bool :=
  signed && match governor stated collectionLive state with
    | .document => true
    | .collection => true
    | .nobody => true
    | _ => false

-- An update's write check follows the same governor: the signer's grant on
-- the document (`onDoc`) or on the collection (`onCol`), whichever governs;
-- every signed change when nobody does; nothing when it waits or is closed.
def updateAllowed (signed stated onDoc onCol collectionLive : Bool)
    (state : Registration) : Bool :=
  signed && match governor stated collectionLive state with
    | .document => onDoc
    | .collection => onCol
    | .nobody => true
    | _ => false

-- Archived state is never public to a read.
theorem archived_read_denied (stated : Bool) :
    readAllowed stated .archived = false := by
  cases stated <;> rfl

-- Archived state is never admitted by a protected merge.
theorem archived_merge_denied (signed stated collectionLive : Bool) :
    mergeAllowed signed stated collectionLive .archived = false := by
  cases signed <;> cases stated <;> cases collectionLive <;> rfl

-- A retired policy is never public to a read.
theorem retired_read_denied (stated : Bool) :
    readAllowed stated .retiredPolicy = false := by
  cases stated <;> rfl

-- A retired policy is never admitted by a protected merge.
theorem retired_merge_denied (signed stated collectionLive : Bool) :
    mergeAllowed signed stated collectionLive .retiredPolicy = false := by
  cases signed <;> cases stated <;> cases collectionLive <;> rfl

-- A signed block of a document with a live registration of its own is
-- always admitted by a protected merge.
theorem live_merge_admitted (collectionLive : Bool) :
    mergeAllowed true false collectionLive .live = true := by
  cases collectionLive <;> rfl

-- A never-registered document is public to a read exactly when its first
-- block states it has no owner.
theorem absent_read_matches_statement (stated : Bool) :
    readAllowed stated .absent = stated := by
  cases stated <;> rfl

-- An unsigned block is refused, and passes neither the merge gate nor an
-- update's write check, whatever the provider answers.
theorem unsigned_is_refused (stated onDoc onCol collectionLive : Bool)
    (state : Registration) :
    refused false = true ∧
      mergeAllowed false stated collectionLive state = false ∧
      updateAllowed false stated onDoc onCol collectionLive state = false :=
  ⟨rfl, rfl, rfl⟩

-- Registration lag: a never-registered document whose first block does not
-- state it has no owner is not public to a read and passes neither the
-- merge gate nor an update's write check, whatever its collection holds.
theorem awaited_waits (signed onDoc onCol collectionLive : Bool) :
    readAllowed false .absent = false ∧
      mergeAllowed signed false collectionLive .absent = false ∧
      updateAllowed signed false onDoc onCol collectionLive .absent = false := by
  cases signed <;> cases collectionLive <;> exact ⟨rfl, rfl, rfl⟩

-- A signed block of a document with no owner passes the merge gate, whether
-- the provider holds nothing under its id or somebody registered it.
theorem unowned_merges (collectionLive : Bool) :
    mergeAllowed true true collectionLive .absent = true ∧
      mergeAllowed true true collectionLive .live = true := by
  cases collectionLive <;> exact ⟨rfl, rfl⟩

-- A document with no owner is never given one: with no registered
-- collection it takes every signed change, even when somebody registered
-- its id and the signer holds no grant there.
theorem unowned_never_owned (onDoc onCol : Bool) :
    updateAllowed true true onDoc onCol false .live = true ∧
      updateAllowed true true onDoc onCol false .absent = true :=
  ⟨rfl, rfl⟩

-- The update rule: an update that passes holds the signer's grant on the
-- document's own live registration; or, for a document with no owner, on
-- its collection's live registration; or the document has no owner and no
-- registered collection at all.
theorem update_needs_own_registration (signed stated onDoc onCol collectionLive : Bool)
    (state : Registration)
    (passes : updateAllowed signed stated onDoc onCol collectionLive state = true) :
    (state = .live ∧ stated = false ∧ onDoc = true) ∨
      (unowned stated state = true ∧ collectionLive = true ∧ onCol = true) ∨
      (unowned stated state = true ∧ collectionLive = false) := by
  cases signed <;> cases stated <;> cases onDoc <;> cases onCol <;>
    cases collectionLive <;> cases state <;> simp_all [updateAllowed, governor, unowned, closed]

-- A document with no owner in a branchable collection whose registration is
-- live is updated exactly by a signer who holds the grant on the collection.
theorem collection_update_needs_collection_grant (onDoc onCol : Bool) :
    updateAllowed true true onDoc onCol true .absent = onCol := rfl

-- An update to a document with a live registration of its own passes
-- exactly when it is signed by a signer who holds the grant on it.
theorem live_update_needs_signed_grant (signed onDoc onCol collectionLive : Bool) :
    updateAllowed signed false onDoc onCol collectionLive .live = (signed && onDoc) := by
  cases signed <;> cases collectionLive <;> rfl

end VeraObjectVisibility
