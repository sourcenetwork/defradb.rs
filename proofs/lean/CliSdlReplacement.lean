/-!
An SDL author can allow an existing schema to be replaced.
A partial write must never reach the destination. Failed publication must never erase the old file or leave a temporary file.

Rust: crates/entry-points/cli/src/commands/sdl.rs
`write_output`, `write_output_with`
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

end CliSdlReplacement -- Only a successfully finished replacement changes the visible schema.
