/-!
# BackupRestoreOwner: a restored document ends with the owner its backup names

The story, in plain words. A backup holds each document's blocks first and the
owners of its documents last. A document without an owner is public on this
node, so a document an import creates is given its genesis's signer as owner
until the whole file has been read. Then the owner the backup names stands,
and a document the backup gives no owner has none.

Who acts: an import, which merges documents, stores the backup's owners and
finishes.

What must never happen: a document whose owner is still unknown is public; a
finished import leaves an owner the backup does not name; the finish takes the
owner from a document the import did not create.

Assumed, not modelled: a DID is a natural number, so equality is exact. The
order of the steps, a cut-off import and a peer's change are in the TLA+ model
`BackupRestoreOwner.tla`.

Rust anchors: `crates/database/db/src/backup/car_import/state.rs`
`store_relationships`, `release_unowned`, `remove_owners`;
`crates/database/db/src/backup/car_import/record.rs` `record`, `release_mark`;
`crates/database/db/src/backup/car_import/restore/batch.rs` `publish_created`.
-/

namespace BackupRestoreOwner

-- Who owns a document: `none` is nobody, which makes it public.
abbrev Owner := Option Nat

-- The owner once the backup's relationships are stored: the backup's owner
-- replaces the one the merge registered, and a backup that names nobody
-- changes nothing yet (`store_relationships`).
def related (held backup : Owner) : Owner :=
  -- The backup's owner when there is one, else the owner the document has.
  backup.or held

-- The owner once the file has checked out: a document this import created
-- that the backup gives no owner loses the one it has (`release_unowned`).
def released (created : Bool) (held backup : Owner) : Owner :=
  -- Only a created document with no owner in the backup is changed.
  if created && backup.isNone then none else held

-- Promise: until the import finishes, a document whose genesis has a signer
-- is never public, whatever the backup says.
theorem never_public_before_the_end (signer : Nat) (backup : Owner) :
    related (some signer) backup ≠ none := by
  -- Either the backup names an owner or the signer stands.
  cases backup <;> simp [related]

-- Promise: a finished import gives a document it created exactly the owner
-- the backup names, nobody included.
theorem owner_is_the_backups (signer : Nat) (backup : Owner) :
    released true (related (some signer) backup) backup = backup := by
  -- With no owner in the backup the signer goes; else the backup's stands.
  cases backup <;> simp [released, related]

-- Promise: finishing never changes a document the import did not create.
theorem others_keep_their_owner (held backup : Owner) :
    released false held backup = held := by
  -- The condition is false for a document the import did not create.
  simp [released]

-- Promise: finishing twice, as a run after one cut short does, is the same
-- as finishing once.
theorem finishing_again_changes_nothing (created : Bool) (held backup : Owner) :
    released created (released created held backup) backup = released created held backup := by
  -- Check both answers to each question the rule asks.
  cases created <;> cases backup <;> simp [released]

def mayRelease (createdByCaller releaseMark : Bool) : Bool :=
  createdByCaller || releaseMark

theorem another_importer_releases_without_claiming (held : Owner) :
    released (mayRelease false true) held none = none := by rfl

theorem purged_marks_keep_the_recreated_owner (held backup : Owner) :
    released (mayRelease false false) held backup = held := by simp [mayRelease, released]

end BackupRestoreOwner
