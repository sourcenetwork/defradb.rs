/-!
A collection may reuse a root with retained rows. A bitmap that was not rebuilt
cannot answer its count. Disabling a root clears the built marker, so rows
created while disabled remain visible after enabling it again. A flag update
also reaches every version, including a whole-version replacement and a
collection added again on the same root.
Rust: collection/ops/create.rs create_collection_with_txn;
definition/patch/docid_bitmap.rs apply_docid_bitmap_to_every_version;
docid/bitmap.rs restart_root, disable and count_in_txn, under crates/database/db/src.
-/
namespace DocIDBitmapLifecycle
-- A count trusts the bitmap only when its root opts in and a complete build exists.
def count (enabled built : Bool) (rows bitmap : Nat) : Nat :=
  if enabled && built then bitmap else rows
-- A reused root whose bitmap is unbuilt always answers from its retained rows.
theorem reused_root_scans (rows bitmap : Nat) :
    count true false rows bitmap = rows := rfl
-- Clearing the marker before re-enabling prevents an obsolete bitmap count.
theorem reenabled_root_scans_new_rows (rows added bitmap : Nat) :
    count true false (rows + added) bitmap = rows + added := rfl
-- Propagating one flag to every version makes all their settings agree.
theorem root_flags_agree (versions : List Nat) (flag : Bool) :
    ∀ value ∈ versions.map (fun _ => flag), value = flag := by
  -- Any value produced by this map is the one root-wide flag.
  intro value member
  -- Membership supplies a source version and the equality its mapping produced.
  obtain ⟨_, _, equal⟩ := List.mem_map.mp member
  -- Reverse that equality to state that the produced value is the root flag.
  exact equal.symm
-- Publishing an empty built bitmap over retained rows loses the count.
theorem empty_rebuild_loses_rows : count true true 2 0 ≠ 2 := by decide
-- Keeping a marker while disabled loses rows created before re-enabling.
theorem stale_marker_loses_disabled_writes : count true true 2 1 ≠ 2 := by decide
end DocIDBitmapLifecycle
