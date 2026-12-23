import ViewBytes
import ViewStateKeys

/-
# ViewRetryMarker: the sender's retry marker for a view push, and the scans that find it

The story, in plain words. When a direct view push to a replicator fails for a transient
reason, the sender keeps a marker in its peerstore, one per peer, view and group:
`/rep/retry/view/[peer ID]/[view collection ID]/[grouping ID]`. The retry sweep scans a
peer's markers (and a view's, within a peer) and replays each group's current heads; a final
refusal clears the group's marker. The peer ID and the view collection ID are text that never
holds the separator byte `/`. The grouping ID is 32 raw bytes, and any of them may be `/`.

Who acts: the push path that writes a marker, the sweep that scans and replays, the
refusal handler that deletes one. What can happen: any peers, views and groups; grouping IDs
full of separator bytes; peer IDs where one is the start of another. What must never happen:
- a marker that reads back as another peer, view or group;
- two markers of different (peer, view, group) that are the same key, or where one key is the
  start of the other (a range scan or a prefix delete would then catch both);
- a scan by peer, or by peer and view, that misses one of that peer's or view's markers or
  picks up another's;
- a view marker that a scan of the per-document, per-collection or per-replicator markers
  picks up, or the other way round.

The proofs:
- `readMarker_markerKey`: every marker reads back to its peer, view and group;
- `marker_no_prefix`, `markerKey_inj`: no marker followed by anything is another marker, so
  markers never collide and never prefix one another;
- `peer_scan_exact`, `view_scan_exact`: a key starts with a peer's (or a peer and view's)
  scan prefix exactly when it is that peer's (or view's) marker;
- `view_family_apart`: the view markers' start diverges from every sibling under
  `/rep/retry/`, so no scan of one family meets the other.
- RED witnesses: `red_peer_prefix_without_separator` (a peer scan prefix without its
  trailing `/` picks up the markers of a peer whose ID starts with it) and
  `red_gid_split_by_separator` (reading the grouping ID up to the next `/` reads nothing from
  a grouping ID that starts with `/`).

Rust this stands for:
- `crates/engine/storage/src/keys/peerstore.rs` `ReplicatorRetryDocIDKey`, `peer_prefix`: the
  per-document marker this one sits beside, and its scan prefix;
- `crates/engine/storage/src/stores/peerstore/scope_batch.rs` `ScopeRecord`: the record the
  sweep keeps per marker, with its `marker_generation` compare-delete;
- `crates/surfaces/p2p-adapter/src/retry.rs` `spawn_retry_loop`: the sweep that scans markers;
- planned: `ReplicatorRetryViewKey` (planned) in `crates/engine/storage/src/keys/peerstore.rs`,
  with `peer_prefix` and `view_prefix`, and a `ScopeRecord` variant for a view group (planned).
-/
namespace ViewRetryMarker

open ViewBytes ViewStateKeys

-- "/rep/retry/view/": the view markers' start.
def viewStart : Bytes := [47, 114, 101, 112, 47, 114, 101, 116, 114, 121, 47, 118, 105, 101, 119, 47]
-- "/rep/retry/doc/": the per-document markers' start.
def docStart : Bytes := [47, 114, 101, 112, 47, 114, 101, 116, 114, 121, 47, 100, 111, 99, 47]
-- "/rep/retry/col/": the per-collection markers' start.
def colStart : Bytes := [47, 114, 101, 112, 47, 114, 101, 116, 114, 121, 47, 99, 111, 108, 47]
-- "/rep/retry/id/": the per-replicator markers' start.
def idStart : Bytes := [47, 114, 101, 112, 47, 114, 101, 116, 114, 121, 47, 105, 100, 47]
-- "/rep/retry/marker-generation": the marker generation allocator's key.
def genKey : Bytes :=
  [47, 114, 101, 112, 47, 114, 101, 116, 114, 121, 47, 109, 97, 114, 107, 101, 114, 45, 103, 101,
    110, 101, 114, 97, 116, 105, 111, 110]

-- A text piece: a peer ID or a view collection ID, which never holds the separator byte.
abbrev Seg := { b : Bytes // sep ∉ b }

-- The marker of peer `p`, view `v`, group `g`.
def markerKey (p v : Seg) (g : Gid) : Bytes :=
  -- The start, the peer, `/`, the view, `/`, the grouping ID's 32 raw bytes.
  viewStart ++ (p.val ++ (sep :: (v.val ++ (sep :: g.val))))

-- The scan prefix of one peer's view markers.
def peerPrefix (p : Seg) : Bytes := viewStart ++ (p.val ++ [sep])

-- The scan prefix of one peer's markers for one view.
def viewPrefix (p v : Seg) : Bytes := viewStart ++ (p.val ++ (sep :: (v.val ++ [sep])))

-- Read a text piece up to the first separator: the piece, and what follows the separator.
def splitSep : Bytes → Option (Bytes × Bytes)
  -- No separator anywhere: no piece.
  | [] => none
  -- The separator ends the piece; any other byte belongs to it.
  | b :: bs => if b = sep then some ([], bs) else (splitSep bs).map (fun r => (b :: r.1, r.2))

-- A piece without separators, then a separator, then anything: read as the piece and the rest.
theorem splitSep_append : ∀ (s : Bytes), sep ∉ s → ∀ r, splitSep (s ++ sep :: r) = some (s, r)
  -- An empty piece: the separator comes first.
  | [], _, r => by simp [splitSep]
  -- A first byte, then the rest of the piece.
  | b :: s, h, r => by
    -- The first byte is not the separator.
    have hb : b ≠ sep := fun e => h (by simp [e])
    -- Nor is any later byte of the piece.
    have hs : sep ∉ s := fun e => h (List.mem_cons_of_mem _ e)
    -- Keep the first byte, then read the rest of the piece.
    simp [splitSep, hb, splitSep_append s hs r]

-- Read a marker key back to its peer, view and group.
def readMarker (k : Bytes) : Option (Bytes × Bytes × Gid) :=
  -- Take the start off.
  match dropPrefix viewStart k with
  | none => none
  | some r1 =>
    -- The peer, up to its separator.
    match splitSep r1 with
    | none => none
    | some (p, r2) =>
      -- The view, up to its separator.
      match splitSep r2 with
      | none => none
      | some (v, r3) =>
        -- Exactly 32 bytes of grouping ID, and nothing after them.
        match readFixed 32 r3 with
        | some (g, []) => some (p, v, g)
        | _ => none

-- Every marker reads back to its own peer, view and group.
theorem readMarker_markerKey (p v : Seg) (g : Gid) :
    readMarker (markerKey p v g) = some (p.val, v.val, g) := by
  -- Take off the start, split at the two separators, read the 32 bytes.
  simp [readMarker, markerKey, dropPrefix_append, splitSep_append _ p.2, splitSep_append _ v.2,
    readFixed_self]

-- If `p` comes off `t` leaving `u`, then `t` is `p` followed by `u`.
theorem dropPrefix_eq : ∀ (p t u : Bytes), dropPrefix p t = some u → t = p ++ u
  -- Nothing taken off: `u` is all of `t`.
  | [], t, u, h => by simp [dropPrefix] at h; simp [h]
  -- `t` ended first: there was no reading.
  | _ :: _, [], _, h => by simp [dropPrefix] at h
  -- Compare first bytes as the reader does.
  | a :: p, b :: t, u, h => by
    -- Whether the first bytes agree.
    by_cases hab : a = b
    -- They agree: the rest of `t` is the rest of `p` followed by `u`.
    · simp only [dropPrefix, if_pos hab] at h
      -- Put the first byte back in front.
      rw [hab, dropPrefix_eq p t u h]; rfl
    -- They differ: there was no reading.
    · simp [dropPrefix, hab] at h

-- Two pieces without separators, each followed by a separator: equal rows mean equal pieces
-- and equal rests.
theorem seg_cancel {s s' : Bytes} (hs : sep ∉ s) (hs' : sep ∉ s') {r r' : Bytes}
    (h : s ++ sep :: r = s' ++ sep :: r') : s = s' ∧ r = r' := by
  -- Read the left row as the first piece.
  have h1 := splitSep_append s hs r
  -- It is the right row, which reads as the second piece.
  rw [h, splitSep_append s' hs' r'] at h1
  -- One reading, one answer.
  simp only [Option.some.injEq, Prod.mk.injEq] at h1
  -- Both halves are equal, the other way round.
  exact ⟨h1.1.symm, h1.2.symm⟩

-- No marker followed by anything is another marker, unless it is the same marker with
-- nothing after it: markers never collide and never prefix one another.
theorem marker_no_prefix {p v p' v' : Seg} {g g' : Gid} {r : Bytes}
    (h : markerKey p v g ++ r = markerKey p' v' g') : p = p' ∧ v = v' ∧ g = g' ∧ r = [] := by
  -- Regroup the left side so the tail sits after the grouping ID.
  simp only [markerKey, List.append_assoc, List.cons_append] at h
  -- Both start with the same start; drop it.
  have h0 := append_left_cancel _ _ _ h
  -- Split at the peer's separator: the peers are equal, and so are the rests.
  obtain ⟨hp, h1⟩ := seg_cancel p.2 p'.2 h0
  -- Split at the view's separator: the views are equal, and so are the rests.
  obtain ⟨hv, h2⟩ := seg_cancel v.2 v'.2 h1
  -- The grouping IDs are 32 bytes each: equal, and nothing follows on the left.
  have hg := (readFixed_reads 32).cancel (a := g) (b := g') (s := r) (t := []) (by simpa using h2)
  -- Gather the four facts.
  exact ⟨Subtype.ext hp, Subtype.ext hv, hg.1, hg.2⟩

-- Markers of different (peer, view, group) are different keys.
theorem markerKey_inj {p v p' v' : Seg} {g g' : Gid} (h : markerKey p v g = markerKey p' v' g') :
    p = p' ∧ v = v' ∧ g = g' := by
  -- It is the case of an empty tail.
  have := marker_no_prefix (r := []) (by simpa using h)
  -- Keep the first three facts.
  exact ⟨this.1, this.2.1, this.2.2.1⟩

-- A scan of peer `p`'s prefix picks up a marker exactly when it is `p`'s.
theorem peer_scan_exact (p p' v : Seg) (g : Gid) :
    startsWith (markerKey p' v g) (peerPrefix p) = true ↔ p = p' := by
  -- Show each direction.
  constructor
  -- Picked up: the marker is the prefix followed by something.
  · intro h
    -- Name what is left after the prefix.
    unfold startsWith at h
    -- There is a reading.
    cases hd : dropPrefix (peerPrefix p) (markerKey p' v g) with
    -- No reading contradicts the assumption.
    | none => simp [hd] at h
    -- A reading `u`: the marker is the prefix followed by `u`.
    | some u =>
      -- Write the marker as the prefix and `u`.
      have e := dropPrefix_eq _ _ _ hd
      -- Line both sides up as start, piece, separator, rest.
      simp only [markerKey, peerPrefix, List.append_assoc, List.cons_append, List.nil_append] at e
      -- Drop the shared start.
      have e0 := append_left_cancel _ _ _ e
      -- The pieces before the first separator are equal.
      exact Subtype.ext (seg_cancel p'.2 p.2 e0).1.symm
  -- The same peer: the marker is the prefix followed by the view and group.
  · rintro rfl
    -- Write the marker as the prefix and the rest.
    have e : markerKey p v g = peerPrefix p ++ (v.val ++ (sep :: g.val)) := by
      -- Regroup.
      simp [markerKey, peerPrefix]
    -- A row starts with what it was built from.
    rw [e]; exact startsWith_append _ _

-- A scan of peer `p` and view `v`'s prefix picks up a marker exactly when it is that view's.
theorem view_scan_exact (p p' v v' : Seg) (g : Gid) :
    startsWith (markerKey p' v' g) (viewPrefix p v) = true ↔ p = p' ∧ v = v' := by
  -- Show each direction.
  constructor
  -- Picked up: the marker is the prefix followed by something.
  · intro h
    -- Name what is left after the prefix.
    unfold startsWith at h
    -- There is a reading.
    cases hd : dropPrefix (viewPrefix p v) (markerKey p' v' g) with
    -- No reading contradicts the assumption.
    | none => simp [hd] at h
    -- A reading `u`: the marker is the prefix followed by `u`.
    | some u =>
      -- Write the marker as the prefix and `u`.
      have e := dropPrefix_eq _ _ _ hd
      -- Line both sides up as start, piece, separator, piece, separator, rest.
      simp only [markerKey, viewPrefix, List.append_assoc, List.cons_append, List.nil_append] at e
      -- Drop the shared start.
      have e0 := append_left_cancel _ _ _ e
      -- The peers are equal, and so are the rests.
      obtain ⟨hp, e1⟩ := seg_cancel p'.2 p.2 e0
      -- The views are equal.
      exact ⟨Subtype.ext hp.symm, Subtype.ext (seg_cancel v'.2 v.2 e1).1.symm⟩
  -- The same peer and view: the marker is the prefix followed by the group.
  · rintro ⟨rfl, rfl⟩
    -- Write the marker as the prefix and the grouping ID.
    have e : markerKey p v g = viewPrefix p v ++ g.val := by
      -- Regroup.
      simp [markerKey, viewPrefix]
    -- A row starts with what it was built from.
    rw [e]; exact startsWith_append _ _

-- The view markers' start diverges from every sibling under `/rep/retry/`, both ways.
theorem view_family_apart :
    diverges docStart viewStart = true ∧ diverges colStart viewStart = true ∧
      diverges idStart viewStart = true ∧ diverges genKey viewStart = true ∧
      diverges viewStart docStart = true ∧ diverges viewStart colStart = true ∧
      diverges viewStart idStart = true ∧ diverges viewStart genKey = true := by
  -- Byte 12 is `v` against `d`, `c`, `i` or `m`.
  decide

-- So no per-document scan ever picks up a view marker.
theorem doc_scan_misses_view (p v : Seg) (g : Gid) : startsWith (markerKey p v g) docStart = false := by
  -- The marker is the view start followed by the rest, and the starts diverge.
  exact not_startsWith_of_diverges docStart viewStart _ view_family_apart.1

-- And no view scan ever picks up a per-document marker.
theorem view_scan_misses_doc (r : Bytes) : startsWith (docStart ++ r) viewStart = false :=
  -- The starts diverge.
  not_startsWith_of_diverges viewStart docStart r view_family_apart.2.2.2.2.1

/-! ## RED witnesses -/

-- Peer "a".
def peerA : Seg := ⟨[97], by decide⟩
-- Peer "ab", whose ID starts with "a".
def peerAB : Seg := ⟨[97, 98], by decide⟩

-- RED: a peer scan prefix without its trailing separator picks up another peer's markers:
-- peer "a"'s scan finds peer "ab"'s, and a refusal's prefix delete would clear them.
theorem red_peer_prefix_without_separator (v : Seg) (g : Gid) :
    startsWith (markerKey peerAB v g) (viewStart ++ peerA.val) = true ∧ peerA ≠ peerAB := by
  -- The first half: the marker is "…/a" followed by "b/…".
  refine ⟨?_, ?_⟩
  -- Regroup the marker as the short prefix and the rest.
  · have e : markerKey peerAB v g = (viewStart ++ peerA.val) ++ (98 :: (sep :: (v.val ++ (sep :: g.val)))) := by
      -- Regroup.
      simp [markerKey, peerAB, peerA]
    -- A row starts with what it was built from.
    rw [e]; exact startsWith_append _ _
  -- The second half: the peers differ.
  · intro h
    -- Their IDs would be equal, and they have different lengths.
    have := congrArg (fun s : Seg => s.val.length) h
    -- One byte is not two.
    simp [peerA, peerAB] at this

-- RED: reading the grouping ID up to the next separator, as text pieces are read, reads an
-- empty ID from a grouping ID whose first byte is `/`.
theorem red_gid_split_by_separator : (splitSep allSep.val).map Prod.fst = some [] := by
  -- The first byte is the separator.
  rfl

end ViewRetryMarker
