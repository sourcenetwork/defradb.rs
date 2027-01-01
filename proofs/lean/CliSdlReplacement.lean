/-!
An SDL author can allow an existing schema to be replaced.
A partial write must never reach the destination. Failed publication must never erase the old file or leave a temporary file.

Rust: crates/entry-points/cli/src/commands/sdl.rs
`write_output`, `write_output_with`
Rust: crates/entry-points/cli/src/commands/wizard/replace_file.rs
`replace_output`, `keep_permissions`
-/
namespace CliSdlReplacement -- An SDL author can allow an existing schema to be replaced.

structure Files where                                                 -- Separate the public name from its private staging file.
  visible : List Nat                                                  -- The schema readers can open now.
  staged : Option (List Nat)                                          -- Bytes prepared beside the public file.

def finish (old written : List Nat) (synced renamed : Bool) : Files := -- Write errors prevent a complete sync.
  if synced && renamed then ⟨written, none⟩ else ⟨old, none⟩          -- Publish only after both steps, cleaning up on failure.

-- A short write cannot expose its prefix even if renaming would work.
theorem failed_write (old fragment : List Nat) (rename : Bool) :     -- The bytes may stop anywhere in the new schema.
    finish old fragment false rename = ⟨old, none⟩ := rfl              -- Readers still see the complete previous file.

-- Failure to install a finished file must also preserve the old name.
theorem failed_publish (old new : List Nat) :                         -- A successful write alone is not publication.
    finish old new true false = ⟨old, none⟩ := rfl                    -- No private file survives the error.

-- After publication readers see exactly the completed bytes.
theorem complete (old new : List Nat) :                               -- The prior contents need not resemble the new ones.
    finish old new true true = ⟨new, none⟩ := rfl                     -- The temporary name has disappeared.

-- The system applies the umask at creation; an existing file supplies its own permissions instead.
def publishedMode (before : Option Nat) (created : Nat) := -- Compare ordinary creation with replacing a file.
  before.getD created -- A missing target has no previous mode to copy.

-- A new schema has the same access as an ordinary file created in that directory.
theorem fresh (created : Nat) : publishedMode none created = created := rfl -- No prior permissions.

-- An existing schema keeps its own mode even under a different current umask.
theorem existing (before created : Nat) : -- The two modes may differ in either direction.
    publishedMode (some before) created = before := rfl -- The prior mode wins.

end CliSdlReplacement -- Only a successfully finished replacement changes the visible schema.
