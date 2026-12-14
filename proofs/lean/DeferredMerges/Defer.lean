import DeferredMerges.Release

/-! What deferring a composite does.

The story: governance defers a composite under the keys it awaits. The
index files it where there is room.

What must never happen: filing past a bound; filing one composite dropping
another one, or another one's place under a key.
Rust owner: crates/database/db/src/merge/governance/deferred.rs DeferredMerges::defer. -/
namespace DeferredMerges

/-- Taking the entry of a composite that has none changes nothing. -/
theorem takeEntry_of_not_mem {s : State} {c : Cid} (h : c ∉ cids s) :
    takeEntry c s = (none, s) := by
  -- `lookup` finds nothing.
  unfold takeEntry; rw [lookup_of_not_mem h]

/-- In a consistent index, a composite without an entry is under no key. -/
theorem not_waiting_of_not_mem {L : Limits} {s : State} (h : Inv L s) {c : Cid}
    (hc : c ∉ cids s) (k : Key) : c ∉ s.waiters k := fun hm => by
  -- Under a key means an entry.
  obtain ⟨e, he, rfl, _⟩ := (h.cons k c).mp hm
  exact hc (List.mem_map.mpr ⟨e, he, rfl⟩)

/-- With the index full, a new composite is not indexed and nothing changes. -/
theorem defer_when_full_changes_nothing (L : Limits) {s : State} {c : Cid} (ks : List Key)
    (hc : c ∉ cids s) (hfull : L.capacity ≤ s.entries.length) : defer L c ks s = s := by
  -- Nothing to take, and the index is full.
  unfold defer; dsimp only; rw [takeEntry_of_not_mem hc]; dsimp only
  split
  · rfl
  · first | rfl | rw [if_pos hfull]

/-- A key with no room does not take a new composite, and keeps everything
it held. -/
theorem defer_full_key_unchanged {L : Limits} {s : State} {c : Cid}
    (ks : List Key) (hc : c ∉ cids s) {k : Key} (hfull : L.perKey ≤ (s.waiters k).length) :
    (defer L c ks s).waiters k = s.waiters k := by
  -- Nothing to take; follow the branches of `defer`.
  unfold defer; dsimp only; rw [takeEntry_of_not_mem hc]; dsimp only
  split; · rfl
  split; · rfl
  -- What filing did: `k` had no room, so it was not filed under.
  obtain ⟨hw, hroom, _⟩ := file_spec L c (ks.take L.perComposite) s.waiters
  split; · rfl
  dsimp only
  rw [hw k, if_neg (fun hm => absurd (hroom k hm).2 (Nat.not_lt.mpr hfull))]

/-- Deferring a composite never drops another composite's entry. -/
theorem defer_keeps_others {L : Limits} {s : State} (c : Cid) (ks : List Key) {e : Entry}
    (he : e ∈ s.entries) (hne : e.cid ≠ c) : e ∈ (defer L c ks s).entries := by
  -- Taking `c`'s old entry keeps every other entry.
  have h1 : e ∈ (takeEntry c s).2.entries := by
    rw [takeEntry_entries, List.mem_filter]; exact ⟨he, by simpa using hne⟩
  -- Every branch keeps that state's entries.
  unfold defer; dsimp only
  generalize (takeEntry c s).2 = t at h1
  split; · exact h1
  split; · exact h1
  split; · exact h1
  exact List.mem_append_left _ h1

/-- Deferring a composite never changes where another composite is filed. -/
theorem defer_keeps_other_waiters {L : Limits} {s : State} (h : Inv L s) (c : Cid)
    (ks : List Key) {d : Cid} (hne : d ≠ c) (k : Key) :
    d ∈ s.waiters k ↔ d ∈ (defer L c ks s).waiters k := by
  -- Taking `c`'s old entry only takes `c` out of keys.
  have h1 : d ∈ s.waiters k ↔ d ∈ (takeEntry c s).2.waiters k := by
    rw [takeEntry_waiters h.nodup (h.cons k), List.mem_filter]
    simp [hne]
  rw [h1]
  -- Filing only adds `c` to keys.
  unfold defer; dsimp only
  generalize (takeEntry c s).2 = t
  split; · rfl
  split; · rfl
  obtain ⟨hw, _, _⟩ := file_spec L c (ks.take L.perComposite) t.waiters
  split; · rfl
  dsimp only
  rw [hw k]; split
  · simp [hne]
  · rfl

/-- The bounds the model is checked with are the production ones; the
conformance test checks them against the Rust constants. -/
theorem production_bounds :
    production.capacity = 16384 ∧ production.perKey = 1024 ∧ production.perComposite = 64 :=
  -- They are written that way.
  ⟨rfl, rfl, rfl⟩

end DeferredMerges
