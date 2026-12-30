/-!
A caller asks to delete collections by listing names separated by commas.
HTTP keeps spaces; the CLI trims each name and stops at an empty one before sending.
Neither path may skip a gap, change the wrong name or reject a valid repeat.
An empty or unknown name must never let the other collections be deleted.
This proof covers the names after splitting, before deciding whether to delete.

Rust: crates/surfaces/http/src/handlers/collections.rs
`delete_collections_by_names`
Rust: crates/entry-points/cli/src/commands/client/collection/document.rs
`execute`
Rust: crates/database/db/src/collection/ops/delete.rs
`delete_collections_as`
-/
namespace CollectionDeleteMembers -- Keep the rules about delete requests together.

def members (normalize : String → String) (names : List String) : List String := -- Choose how the client treats each name.
  names.map normalize -- Apply that rule in order, even to empty or repeated names.

-- Treating each name separately preserves the number of entries.
theorem count (normalize : String → String) (names : List String) : -- Take any client rule and any list.
    (members normalize names).length = names.length := by simp [members] -- Each input produces exactly one output.

-- An entry that becomes empty stays visible to validation wherever it occurs.
theorem gap (normalize : String → String) (before after : List String) (s : String) -- Pick an entry and the names on either side.
    (h : normalize s = "") : "" ∈ members normalize (before ++ s :: after) := by -- Suppose the client reads that entry as empty.
  simp [members, h] -- Substitute the empty string at that position to show it is in the list.

-- The HTTP path preserves spaces, order and duplicates byte-for-byte.
theorem literal (names : List String) : members id names = names := by simp [members] -- Leaving each name alone leaves the entire list unchanged.

end CollectionDeleteMembers -- Finish the rules for names in a delete request.
