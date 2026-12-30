/-!
A client asks the HTTP handler to delete collection versions. The batch commits
on its own, so a nonempty transaction header, even a malformed ID, must stop it
before the service runs. No version may disappear on refusal or later on discard.
With a missing or empty header the handler must pass along the whole list,
never rejecting it, dropping a target or adding an unrelated version.

Rust: crates/surfaces/http/src/handlers/collections.rs
`delete_collection_versions`
Rust: crates/surfaces/http/src/handlers/txn_header.rs
`txn_id_from_headers`
-/
namespace VersionDeleteScope -- Keep the rules for this HTTP request together.

def dispatch (selected : Bool) (targets : List String) : Option (List String) := -- The header reader tells us whether it found a nonempty value.
  if selected then none else some targets -- Send no work for a transaction, or the entire list for a standalone request.

-- A nonempty transaction header prevents any batch from reaching the service.
theorem selected (targets : List String) : dispatch true targets = none := rfl -- The refusal branch returns no list for any targets.

-- A missing or empty header lets every requested ID through unchanged.
theorem standalone (targets : List String) : dispatch false targets = some targets := rfl -- The standalone branch returns the original list.

-- Discarding the transaction leaves every original version visible after a refusal.
theorem discard (catalog targets : List String) (commit : List String → List String) : -- Allow any starting catalog, request and batch result.
    ((dispatch true targets).map commit).getD catalog = catalog := rfl -- With no list to commit, the result is the starting catalog.

end VersionDeleteScope -- Finish the version deletion rules.
