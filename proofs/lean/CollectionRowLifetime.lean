-- A collection's versions share physical storage. An inactive version can
-- be removed while a sibling survives, but dropping the active or last
-- version requires an empty store. A collection can have had both document
-- and query versions, so its current kind cannot tell us which rows remain.
-- Rust: crates/database/db/src/collection/ops/version.rs
-- DB::ensure_collection_empty and ensure_collection_empty;
-- crates/database/db/src/view/paged.rs DB::switch_builds and
-- crates/database/views/src/generation/build.rs write_page, complete_build.
namespace CollectionRowLifetime

-- The three ranges can be occupied independently, even after a change of kind.
structure Rows where
  -- A document version may have left a live row.
  blob : Bool
  -- A deleted document may have left only its marker.
  marker : Bool
  -- A query version may have left a cached result.
  cached : Bool

-- Looking up the first key of each range stops as soon as one is occupied.
def occupied (rows : Rows) : Bool :=
  -- The current version's kind does not limit which ranges we check.
  rows.blob || rows.marker || rows.cached

-- An empty store has no live documents, deleted documents or cached results.
def empty (rows : Rows) : Prop :=
  -- All three ranges must be empty at the same time.
  rows.blob = false ∧ rows.marker = false ∧ rows.cached = false

-- Only an inactive version with a surviving sibling can skip this check.
def allowed (active sibling : Bool) (rows : Rows) : Bool :=
  -- The decision is independent of which sibling is visited first.
  (!active && sibling) || !(occupied rows)

-- Every accepted last-version deletion has an empty physical store.
theorem last_empty (active : Bool) (rows : Rows) (ok : allowed active false rows = true) :
    empty rows := by
  -- Without a sibling, all three scans must have found nothing.
  simpa [allowed, occupied, empty, and_assoc] using ok

-- An active head requires emptiness even if earlier versions survive.
theorem active_empty (sibling : Bool) (rows : Rows) (ok : allowed true sibling rows = true) :
    empty rows := by
  -- A surviving sibling does not weaken the active check.
  simpa [allowed, occupied, empty, and_assoc] using ok

-- A non-final inactive version can be removed without losing the owner.
theorem inactive_sibling (rows : Rows) : allowed false true rows = true := by
  -- This branch does not examine any stored rows.
  rfl

-- DeleteVersions::delete_selected_versions and delete_one_collection retire the root
-- with the last version, whether or not that version itself was a view.
def remainingRoot (root : Nat) (sibling : Bool) : Option Nat :=
  -- A surviving sibling still owns that same root.
  if sibling then some root else none

-- Both a document and a view leave the root in place only for a sibling.
theorem root_lifetime (root : Nat) :
    remainingRoot root true = some root ∧ remainingRoot root false = none := by
  -- These are the two outcomes of the surviving-version check.
  simp [remainingRoot]

-- The old refresh is valid only if its root still belongs to this version.
def canPublish (prepared : Nat) (current : Option Nat) : Prop :=
  -- A missing definition has no current root.
  current = some prepared

-- ReplaceViewCache and database/action.rs WriteAction both compare the root.
-- No old rows or failure can be published after deletion or same-ID recreation.
theorem stale_rejected (prepared fresh : Nat) (different : fresh ≠ prepared) :
    ¬canPublish prepared none ∧ ¬canPublish prepared (some fresh) := by
  -- A missing root cannot match, and the fresh root differs by hypothesis.
  simp [canPublish, different]

-- register_view_refresh compares the selected query with the query in the
-- generation snapshot. ReplaceViewCache then checks that generation again.
-- Assume the same active version and root throughout this in-place patch.
structure Snapshot where
  query : Nat -- Identify the query independently of the collection version.
  generation : Nat -- A committed query patch advances this counter.

-- A patch may win before registration or after it, but never between the
-- two reads of the registration snapshot.
def accepts (selected : Nat) (registration current : Snapshot) : Prop :=
  selected = registration.query ∧ registration.generation = current.generation

-- Neither ordering can authorize a writer carrying the pre-patch query.
theorem patch_fences_selection (before after : Snapshot)
    (changed : before.query ≠ after.query) (advanced : before.generation < after.generation) :
    ¬accepts before.query after after ∧ ¬accepts before.query before after := by
  -- The first case fails by query, the second by generation.
  simp [accepts, changed, Nat.ne_of_lt advanced]

-- DeleteVersions::delete_selected_versions collects the block IDs of removed definitions,
-- then takes out every ID named by a survivor or by an addition to the patch.
def retired (removed live : List String) : List String :=
  -- Shared IDs must stay readable through their other owner.
  removed.filter fun id => !(live.contains id)

-- A replacement never loses any of its collection, field or version blocks.
theorem shared_blocks_survive (removed live : List String) (id : String) (held : id ∈ live) :
    id ∉ retired removed live := by
  -- A held block fails the removal test, even if a deleted version owned it.
  simp [retired, held]

-- End the collection-row rules.
end CollectionRowLifetime
