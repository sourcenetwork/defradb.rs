/-!
A reader gives the database a commit and perhaps a list of document names.
Several names may be aliases for the same document. The database walks the
actual owners of the block, not the names in the request. It must keep every
listed owner in the collection, once, even if the matching name comes last.
A missing list lets all owners through; a present empty list lets none through.
The block index supplies distinct owners, and a collection snapshot supplies
one version per document. We model their common selection, before replay and
access checks. The companion state model also checks missing and pruned blocks.

Rust owner: crates/engine/query/src/runner/version.rs
`QueryRunner::execute_cid_query_with_version`.

Rust owner: crates/engine/query/src/fetcher.rs
`DocFetcher::get_documents_at_cid`.

Rust owner: crates/database/db/src/read/versioned.rs
`VersionedFetcher::get_documents_at_cid`, `VersionedFetcher::read_at_cid`, `VersionedFetcher::canonical_doc_id`, `VersionedFetcher::get_documents_at_collection_cid`.
-/
namespace VersionCidOwners -- Keep these names local to this proof.

-- Names and owners are numbers; any number of aliases can map to one owner.
variable (canonical : Nat → Nat) (localOwner : Nat → Bool) -- Resolve aliases and check the collection.

-- Translate the names before testing the block owner's membership.
def allows (ids : Option (List Nat)) (owner : Nat) : Bool := -- Ask about one owner at a time.
  match ids with -- The absence of a list is different from an empty one.
  | none => true -- No restriction was given.
  | some names => (names.map canonical).contains owner -- Any matching alias suffices.

-- Only the owners in this collection and allowed by the request are replayed.
def selected (ids : Option (List Nat)) (owners : List Nat) : List Nat := -- Start with actual block owners.
  owners.filter fun owner => localOwner owner && allows canonical ids owner -- One pass over owners.

-- A supplied list keeps exactly the local owners named somewhere in it.
theorem membership (names owners : List Nat) (o : Nat) : -- Pick any candidate and block.
    o ∈ selected canonical localOwner (some names) owners ↔ -- This candidate appears exactly when
      o ∈ owners ∧ localOwner o = true ∧ ∃ n ∈ names, canonical n = o := by -- it owns the block, belongs here and has a listed name.
  simp [selected, allows] -- Membership in the translated names has an original witness.

-- Reordering the list never changes the selected rows or their order.
theorem permutation (a b owners : List Nat) (h : a.Perm b) : -- Take two orders of the same names.
    selected canonical localOwner (some a) owners = selected canonical localOwner (some b) owners := by -- Their complete answers agree.
  have same : allows canonical (some a) = allows canonical (some b) := by -- Compare each owner.
    funext o -- Pick any owner.
    apply Bool.eq_iff_iff.mpr -- It suffices that both tests accept the same owners.
    simpa only [allows, List.contains_iff_mem] using (h.map canonical).mem_iff (a := o) -- Moving names preserves membership.
  simp only [selected, same] -- The same filter walks the very same owner list.

-- Duplicated names and aliases cannot multiply rows from a unique owner list.
theorem once (ids : Option (List Nat)) (owners : List Nat) (h : owners.Nodup) : -- Assume the block lists each owner once.
    (selected canonical localOwner ids owners).Nodup := by -- The result also has no repeated owner.
  exact h.filter _ -- Dropping owners never introduces a duplicate.

-- Explicitly naming nobody returns nothing, unlike omitting the argument.
theorem empty_and_omitted (owners : List Nat) : -- Compare the two ways to give no names.
    selected canonical localOwner (some []) owners = [] ∧ -- Printing empty brackets requests nobody.
    selected canonical localOwner none owners = owners.filter localOwner := by -- Omitting the list requests all local owners.
  simp [selected, allows] -- An empty set never matches; omission leaves only collection scope.

end VersionCidOwners -- End of the owner selection proof.
