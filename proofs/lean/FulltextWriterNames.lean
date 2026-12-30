/-!
A collection loads ordinary index writers and full-text postings by name. A
stored description can already use a name reserved by an SDL posting. The
posting must never replace an unrelated writer or disable a uniqueness check.

Rust owner: crates/foundation/schema/src/collection.rs
`CollectionVersion::validate_index_writer_name`, `CollectionVersion::validate_no_duplicate_index_names`.

Rust owner: crates/database/db/src/index/manager/mod.rs
`IndexManager::from_indexes`.

Rust owner: crates/database/db/src/merge/merge_handler/definition.rs
`DbMergeHandler::process_collection_definition_delta_merge`.
-/
namespace FulltextWriterNames

-- An index writer dispatches by name. A second declaration with the same
-- name must not change which ordinary keys the next write maintains.
inductive Kind where -- A writer enforces a key or maintains a text posting.
  | key | text -- The two jobs cannot share an address.

def bind (old : Kind) (name derived : String) (sdl : Bool) : Option Kind := -- Choose a writer, or refuse the definition on a conflict.
  if sdl && name == derived then    -- only an actual SDL posting can replace a writer
    match old with -- Distinguish an ordinary key from a repeated posting.
    | .key => none                  -- reject the collection, not just the repeated name
    | .text => some .text           -- both descriptions denote a text writer
  else some old                     -- unrelated names keep their own writer

-- A generated posting must never replace an ordinary writer.
theorem no_shadow (key : String) : -- the ordinary writer cannot turn into a posting
    bind .key key key true = none := by -- There is no legal replacement at the same address.
  simp [bind] -- Matching addresses force the ordinary-key conflict.

-- A posting for a different field leaves the existing key intact.
theorem independent (key field : String) (h : key ≠ field) (sdl : Bool) : -- Assume the writer and the derived posting have different names.
    bind .key key field sdl = some .key := by  -- disjoint keys still enforce uniqueness
  simp [bind, h] -- The collision check fails, so the writer remains.

-- Reusing a posting for the same field is harmless.
theorem postings (key : String) : -- preserve the existing SDL posting preference
    bind .text key key true = some .text := by -- A repeated description is still a text writer.
  simp [bind] -- Both descriptions maintain the same posting.

end FulltextWriterNames
