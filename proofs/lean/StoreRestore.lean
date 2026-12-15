/-!
# StoreRestore: what a store restore refuses, clears and leaves behind

The story, in plain words. An operator restores a store backup into a store
directory with no node running there. Before it writes anything the restore
looks at the directory (`vacancy`): one that holds nothing but the
directory's lock file is empty and is restored into; one that holds a
restore's mark (`RESTORING`) was left by a restore cut short, and its
contents are cleared (`clear`) before the restore copies; one that holds a
store (`MANIFEST`) or anything else is refused. A restore that fails removes
what it wrote (`undo`): it clears the directory, keeps the lock file a node
may already have opened, and removes its mark, unless it found the mark
there, which it leaves. Before all that the restore refuses a backup
directory that lies inside the store directory (`apart`), since clearing
removes everything in the store directory but the mark and the lock file,
and a store directory that lies inside the backup directory, since the
restore would write the store among the backup engine's own files.

What must never happen: a restore clears a store or anything it did not
write; a failed restore removes the lock file, leaves its own mark, removes
a mark it found, or leaves anything but the lock file and that mark;
clearing the store directory reaches the backup directory it reads from; or
the restore writes anything inside that backup directory.

The code it models, in `crates/engine/storage/src/backends/regolith/backups.rs`:
`vacancy` (the look), `clear`, `undo`, and `apart` (the overlap check in
`restore_holding`). A directory is modelled by the names of its entries, and
a path by its list of components, already resolved (`resolved` in the code
makes paths absolute and follows links and `..`; that resolution is taken
as given here).
-/

-- Group the claims about a store restore together.
namespace StoreRestore

-- The restore's mark, the file `RESTORING`.
def mark : String := "RESTORING"

-- The store directory's lock file, `LOCK`, which an open store takes.
def lock : String := "LOCK"

-- The file every whole store holds, `MANIFEST`.
def manifest : String := "MANIFEST"

-- What the look at a store directory decides.
inductive Verdict where
  | empty      -- nothing but the lock file: the restore writes into it
  | resumed    -- a restore cut short left its mark: clear it, then restore
  | holdsStore -- a store is there: refused
  | notEmpty   -- something else is there: refused
  deriving DecidableEq

-- The look (`vacancy`), given the names in the store directory: the mark
-- first, then a store, then anything but the lock file.
def vacancy (names : List String) : Verdict :=
  if mark ∈ names then .resumed -- a cut-short restore's directory
  else if manifest ∈ names then .holdsStore -- a store, refused
  else if names.all (· == lock) then .empty -- only the lock file, if that
  else .notEmpty -- anything else, refused

-- Whether a name is one clearing keeps: the mark or the lock file.
def kept (name : String) : Bool := name == mark || name == lock

-- Clearing (`clear`) removes every entry but the mark and the lock file.
def clear (names : List String) : List String := names.filter kept

-- A failed restore's removal (`undo`): clear, then remove the mark unless
-- the restore found the directory marked (`resumed`).
def undo (resumed : Bool) (names : List String) : List String :=
  if resumed then clear names -- a mark it found stays
  else (clear names).filter (· != mark) -- its own mark goes

-- The look never lets a restore at a store that no restore marked: it is
-- refused as holding a store.
theorem a_store_is_refused (names : List String)
    (store : manifest ∈ names) -- a store is there
    (unmarked : mark ∉ names) : -- and no restore marked the directory
    vacancy names = .holdsStore := by -- so the look refuses it
  simp [vacancy, store, unmarked] -- the second test decides

-- A look that finds the directory empty found nothing but the lock file, so
-- the restore, which then writes before it could ever clear, removes
-- nothing that was there.
theorem an_empty_look_found_only_the_lock (names : List String)
    (empty : vacancy names = .empty) : -- the look let the restore in as empty
    ∀ name ∈ names, name = lock := by -- every entry was the lock file
  intro name found -- take any entry
  unfold vacancy at empty -- open up the look
  split at empty -- the mark test
  · exact absurd empty (by decide) -- resumed is not empty
  · split at empty -- the store test
    · exact absurd empty (by decide) -- holdsStore is not empty
    · split at empty -- the lock-file-only test
      · rename_i only -- every entry compares equal to the lock file
        have := List.all_eq_true.mp only name found -- so does this one
        simpa using this -- and equal as Booleans means equal
      · exact absurd empty (by decide) -- notEmpty is not empty

-- A failed restore keeps the lock file: a node that opened it to wait for
-- the lock takes the same file the next opener does.
theorem undo_keeps_the_lock (resumed : Bool) (names : List String)
    (held : lock ∈ names) : -- the lock file was there
    lock ∈ undo resumed names := by -- it is still there after the undo
  have cleared : lock ∈ clear names := by -- clearing keeps it
    simp [clear, kept, held] -- the lock file is a kept name
  cases resumed with -- whether the restore found a mark
  | true => simpa [undo] using cleared -- nothing more is removed
  | false =>
      simp only [undo, if_neg (by decide : ¬ (false = true))] -- remove its own mark
      exact List.mem_filter.mpr ⟨cleared, by decide⟩ -- the lock file is not the mark

-- A failed restore that found a cut-short restore's mark leaves it, so no
-- node opens the directory until a restore into it runs again.
theorem undo_keeps_a_found_mark (names : List String)
    (found : mark ∈ names) : -- the mark was there when the restore looked
    mark ∈ undo true names := by -- it is still there after the undo
  simp [undo, clear, kept, found] -- clearing keeps the mark

-- A failed restore that marked the directory itself removes its mark.
theorem undo_drops_its_own_mark (names : List String) :
    mark ∉ undo false names := by -- no mark is left
  simp [undo] -- the last filter removes every mark

-- A failed restore that found no mark leaves nothing but the lock file.
theorem undo_leaves_only_the_lock (names : List String) :
    ∀ name ∈ undo false names, name = lock := by -- every entry left is the lock file
  intro name left -- take any entry left
  simp only [undo, clear, if_neg (by decide : ¬ (false = true)), List.mem_filter] at left
  obtain ⟨⟨_, keep⟩, notMark⟩ := left -- it was kept, and it is not the mark
  simp only [kept, Bool.or_eq_true, beq_iff_eq] at keep -- kept: the mark or the lock file
  simp only [bne_iff_ne, ne_eq] at notMark -- and not the mark
  rcases keep with isMark | isLock -- which of the two it is
  · exact absurd isMark notMark -- not the mark
  · exact isLock -- so the lock file

-- A path is inside another when the other's components start it.
def inside (path outer : List String) : Prop := outer <+: path

-- Clearing the store directory `into` removes the entries `into ++ [name]`
-- and all below them. When the backup directory `source` is not inside
-- `into`, which the restore checks first (`apart`), no removed path is the
-- backup directory or a directory above it.
theorem clearing_never_reaches_a_backup_apart (into source : List String)
    (apart : ¬ inside source into) : -- the restore's check passed
    ∀ name, ¬ inside source (into ++ [name]) := by -- no removal reaches it
  intro name reaches -- suppose a removed entry sits above the backups
  obtain ⟨rest, joined⟩ := reaches -- the backups are below it
  exact apart ⟨name :: rest, by simpa using joined⟩ -- then they are inside `into`

-- Without the check, a backup directory inside a cut-short store directory
-- is removed by clearing: the bug the check closes.
theorem clearing_reaches_a_backup_inside (into : List String) (name : String) :
    inside (into ++ [name]) (into ++ [name]) := -- the backup directory's own entry
  List.prefix_refl _ -- is removed with it

-- The restore's check (`apart`): neither directory is the other or inside
-- it. A backup directory inside the store directory would be cleared; a
-- store directory inside the backup directory would be written among the
-- backup engine's own files.
def apart (source into : List String) : Prop :=
  ¬ inside source into ∧ ¬ inside into source -- both directions refused

-- Once the check passes, nothing the restore writes in the store directory,
-- the directory itself or any path below it, lies in the backup directory.
theorem the_restore_writes_outside_the_backups (into source : List String)
    (checked : apart source into) : -- the restore's check passed
    ∀ below, ¬ inside (into ++ below) source := by -- no written path is in the backups
  intro below written -- suppose one is
  have under : into <+: into ++ below := List.prefix_append into below -- it is below `into`
  rcases List.prefix_or_prefix_of_prefix written under with backups | store
  · exact checked.2 backups -- the backups sit above `into`: refused by the check
  · exact checked.1 store -- `into` sits above the backups: refused by the check

-- Without the store-inside-backups half of the check, a store directory
-- inside the backup directory is written among its files: the case the
-- second refusal closes.
theorem a_store_inside_the_backups_is_written_among_them (into source : List String)
    (inner : inside into source) : -- the store directory is inside the backups
    ∀ below, inside (into ++ below) source := -- so every written path is too
  fun below => List.IsPrefix.trans inner (List.prefix_append into below) -- below `into`, below the backups

-- Close the group of restore claims.
end StoreRestore
