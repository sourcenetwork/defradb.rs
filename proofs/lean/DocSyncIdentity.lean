/-!
A DocSync head names a schema version. Two versions of Users still name Users,
not two collections. Missing and placeholder definitions cannot invent a stable
identity. A stored definition and a cached definition have the same meaning.
Rust: db/src/merge/head_provider.rs collection_id_for_version and
p2p/src/sync/coordinator/dag_context.rs resolve_collection_from_block.
The resolver decodes the root once; an unknown definition retains its version
as a merge hint, while a known definition supplies the stable identity directly.
-/
namespace DocSyncIdentity
-- The finite witnesses include old and new versions and another collection.
inductive Version where
  -- An absent version has nothing to resolve.
  | empty
  -- Both Users versions belong to the same collection.
  | usersOld | usersNew
  -- Orders must not acquire Users' identity.
  | orders
  -- A placeholder is not a known collection.
  | placeholder
  deriving DecidableEq
-- Stable identities never depend on which Users version supplied the head.
inductive Collection where
  -- The two distinct stable identities in this model.
  | users | orders
  deriving DecidableEq
-- Both the cache and the durable lookup apply this definition filter.
def resolve : Version → Option Collection
  -- Empty or incomplete definitions provide no identity.
  | .empty | .placeholder => none
  -- A schema patch does not create a new collection.
  | .usersOld | .usersNew => some .users
  -- An unrelated collection remains distinct.
  | .orders => some .orders
-- A grant snapshot is indexed by stable identity, not version.
def explicitUsers (version : Version) : Bool := resolve version == some .users
-- The merge hint keeps an unknown version available for later schema resolution.
def mergeHint (version : Version) : Collection ⊕ Version :=
  -- Known definitions supply identity; unknown definitions retain only a hint.
  match resolve version with
  | some stable => .inl stable
  | none => .inr version
-- Retaining a placeholder as a hint cannot turn it into a grant.
theorem placeholder_hint_not_grant : mergeHint .placeholder = .inr .placeholder ∧
    explicitUsers .placeholder = false := by exact ⟨rfl, rfl⟩
-- Both versions resolve to exactly the same stable identity.
theorem patch_preserves_identity : resolve .usersOld = resolve .usersNew := by rfl
-- Resolving before classifying gives the same grant for both versions.
theorem patch_preserves_classification : explicitUsers .usersOld = explicitUsers .usersNew := by rfl
-- A grant for Users never becomes a grant for Orders.
theorem unrelated_not_explicit : explicitUsers .orders = false := by rfl
-- Empty and placeholder definitions cannot supply stable identities.
theorem incomplete_not_identity : resolve .empty = none ∧ resolve .placeholder = none := by
  exact ⟨rfl, rfl⟩
-- Selecting cache or storage changes cost, not the resolution result.
def lookup (_cached : Bool) (version : Version) := resolve version
-- Every cache hit and durable read agree on the identity they return.
theorem cache_matches_storage (version : Version) : lookup true version = lookup false version := by rfl
-- Storage is needed only for a nonempty uncached version.
def readsStorage (cached : Bool) (version : Version) : Bool := !cached && version != .empty
-- A cache hit never opens a metadata transaction.
theorem cached_never_reads (version : Version) : readsStorage true version = false := by rfl
-- An empty version never opens a metadata transaction.
theorem empty_never_reads (cached : Bool) : readsStorage cached .empty = false := by
  -- Either cache state short-circuits before metadata I/O.
  cases cached <;> rfl
end DocSyncIdentity
