/-!
# ParkedHeadHints: the bounded table of relayed head hints waiting for their origin

The story, in plain words. When a node hears a head hint relayed through a
hub, the hint names the peer that signed it: its origin. If the node has no
direct transport route to that origin yet, it cannot ask the origin for the
linked blocks, and it must not create a durable fetch obligation pointing at
an unreachable peer. Instead it keeps the hint in a small table and tries
again when the origin connects.

The network chooses who relays hints and how large they are, so the table has
four limits:
* at most `perOrigin` hints for one origin,
* at most `total` hints for all origins together,
* at most `bytes` total resident bytes,
* a hint older than `ttl` is dropped instead of replayed.

When a limit would be exceeded, the table pops entries from the front, the
oldest first. A hint that duplicates another already parked hint for the same
origin and head is not parked twice. A single hint larger than the whole byte
bound is refused without evicting anything.

What must never happen:
* more than `perOrigin` hints for one origin, or more than `total` hints
  together (`per_origin_bounded`, `total_bounded`);
* more than `bytes` resident bytes (`bytes_bounded`);
* parking the same origin and head twice (`duplicate_not_parked`);
* evicting the newest instead of the oldest (`drop_oldest_removes_first`), or
  reordering the surviving hints (`fit_is_suffix`);
* replaying an expired hint (`expired_not_replayed`) or changing the table on
  a refused oversized hint (`oversized_refused`, whose outcome is explicitly
  `ParkOutcome.oversized` in `oversized_outcome`);
* removing hints of another origin when replaying one origin
  (`take_origin_only`).

The order of connect and gossip events, and the obligation this table hands to
the durable path, are modeled in `proofs/tla/SyncOwnership.tla` (`ParkHint`,
`ConnectOrigin`, `OriginConnect`, `INV_UnroutableHintOwned`); this file proves
the table's own bounds and queue laws for lists of any length.

Rust anchors: `crates/database/p2p/src/sync/coordinator/parked_hints.rs`
`ParkedHeadHints::park_inner` and `ParkedHeadHints::take_origin`.
-/

namespace ParkedHeadHints

-- One parked hint: its origin, its head identity (collection, document and
-- content id), its size in bytes and the time it was parked.
structure Entry where
  -- the authenticated origin peer that can serve the head;
  origin : Nat
  -- the collection the head belongs to;
  collection : Nat
  -- the document the head belongs to;
  doc : Nat
  -- the content id of the head;
  cid : Nat
  -- how many bytes this entry is charged against the byte bound;
  bytes : Nat
  -- the logical time the entry was parked at.
  inserted : Nat
deriving DecidableEq

-- The identity of a parked head: the four fields Rust compares to suppress a
-- duplicate (`park_inner` checks origin, collection, document and cid only,
-- ignoring bytes and insertion time).
def sameHead (a b : Entry) : Bool :=
  decide (a.origin = b.origin ∧ a.collection = b.collection ∧
          a.doc = b.doc ∧ a.cid = b.cid)

-- The table: entries oldest first, the per-origin bound, the total bound,
-- the byte bound and the age bound.
structure Table where
  -- the entries now held, oldest first;
  entries : List Entry
  -- the most entries for one origin;
  perOrigin : Nat
  -- the most entries for all origins together;
  total : Nat
  -- the most resident bytes together;
  bytes : Nat
  -- how long an entry stays live after it was parked;
  ttl : Nat

-- Total resident bytes of a list of entries.
def bytesOf : List Entry → Nat
  | [] => 0
  | e :: rest => e.bytes + bytesOf rest

-- Number of entries for one origin.
def originCount (origin : Nat) : List Entry → Nat
  | [] => 0
  | e :: rest => (if e.origin = origin then 1 else 0) + originCount origin rest

-- Drop the oldest entry of `origin`, if any: the first matching entry, not the
-- newest. This mirrors the Rust `position` + `remove` on the oldest-first
-- queue.
def dropOldestOf : List Entry → Nat → List Entry
  | [], _ => []
  | e :: rest, origin =>
    if e.origin = origin then rest else e :: dropOldestOf rest origin

-- Does `es` already fit the total count and byte bounds for an entry of
-- `extra` bytes?
def fits (total capBytes extra : Nat) (es : List Entry) : Bool :=
  decide (es.length < total ∧ bytesOf es + extra ≤ capBytes)

-- Pop from the front until the total count and byte bounds leave room for an
-- entry of `extra` bytes.
def fit (total capBytes extra : Nat) : List Entry → List Entry
  | [] => []
  | front :: rest =>
    if fits total capBytes extra (front :: rest) then
      front :: rest
    else
      fit total capBytes extra rest

-- Is an entry live at time `now`? Exactly as Rust prunes entries whose age
-- reached the ttl.
def live (ttl now : Nat) (e : Entry) : Bool :=
  decide (now - e.inserted < ttl)

-- Drop entries that are not live at `now`.
def prune (ttl now : Nat) (entries : List Entry) : List Entry :=
  entries.filter (fun e => live ttl now e)

-- Filtering entries never increases total bytes.
theorem bytesOf_filter (p : Entry → Bool) :
    ∀ es : List Entry, bytesOf (es.filter p) ≤ bytesOf es
  | [] => by simp [bytesOf]
  | e :: rest => by
    cases hp : p e
    · simp only [List.filter, hp, Bool.false_eq_true, if_false, bytesOf]
      have ih := bytesOf_filter p rest
      omega
    · simp only [List.filter, hp, if_true, bytesOf]
      have ih := bytesOf_filter p rest
      omega

-- Filtering entries never increases the count for an origin.
theorem originCount_filter (origin : Nat) (p : Entry → Bool) :
    ∀ es : List Entry,
      originCount origin (es.filter p) ≤ originCount origin es
  | [] => by simp [originCount]
  | e :: rest => by
    cases hp : p e
    · simp only [List.filter, hp, Bool.false_eq_true, if_false, originCount]
      have ih := originCount_filter origin p rest
      by_cases ho : e.origin = origin <;> simp [ho] <;> omega
    · simp only [List.filter, hp, if_true, originCount]
      have ih := originCount_filter origin p rest
      by_cases ho : e.origin = origin <;> simp [ho] <;> omega

-- Dropping the oldest entry never increases total bytes.
theorem bytesOf_dropOldestOf_le (originDrop : Nat) :
    ∀ es : List Entry,
      bytesOf (dropOldestOf es originDrop) ≤ bytesOf es
  | [] => by simp [dropOldestOf, bytesOf]
  | e :: rest => by
    unfold dropOldestOf
    by_cases he : e.origin = originDrop
    · simp only [he, if_true]
      simp only [bytesOf]
      omega
    · simp only [he, if_false]
      have ih := bytesOf_dropOldestOf_le originDrop rest
      simp only [bytesOf]
      omega

-- Dropping the oldest entry never increases any origin's count.
theorem originCount_dropOldestOf_le (origin : Nat) (originDrop : Nat) :
    ∀ es : List Entry,
      originCount origin (dropOldestOf es originDrop) ≤ originCount origin es
  | [] => by simp [dropOldestOf, originCount]
  | e :: rest => by
    unfold dropOldestOf
    by_cases he : e.origin = originDrop
    · simp only [he, if_true]
      have ih := originCount_dropOldestOf_le origin originDrop rest
      simp only [originCount]
      by_cases ho : e.origin = origin <;> simp [ho] <;> omega
    · simp only [he, if_false]
      have ih := originCount_dropOldestOf_le origin originDrop rest
      simp only [originCount]
      by_cases ho : e.origin = origin <;> simp [ho] <;> omega

-- If an origin has an entry, dropping its oldest removes exactly one.
theorem originCount_dropOldestOf_eq (originDrop : Nat) :
    ∀ es : List Entry,
      originCount originDrop es ≥ 1 →
        originCount originDrop (dropOldestOf es originDrop) =
          originCount originDrop es - 1
  | [], h => by simp [originCount] at h
  | e :: rest, h => by
    unfold dropOldestOf
    by_cases he : e.origin = originDrop
    · simp only [he, if_true]
      simp only [originCount, he, if_true] at h ⊢
      omega
    · simp only [he, if_false]
      simp only [originCount, he, if_false] at h ⊢
      have hrest : originCount originDrop rest ≥ 1 := by omega
      have ih := originCount_dropOldestOf_eq originDrop rest hrest
      simp only [originCount, he, if_false, ih]
      omega

-- FIFO eviction removes the first matching entry, not the newest.
theorem drop_oldest_removes_first (pre post : List Entry) (old : Entry)
    (origin : Nat)
    (hpre : ∀ x ∈ pre, x.origin ≠ origin)
    (hold : old.origin = origin) :
    dropOldestOf (pre ++ old :: post) origin = pre ++ post := by
  induction pre with
  | nil => simp [dropOldestOf, hold]
  | cons x rest ih =>
    have hx : x.origin ≠ origin := hpre x (by simp)
    have hrest : ∀ y ∈ rest, y.origin ≠ origin := by
      intro y hy
      exact hpre y (by simp [hy])
    simp only [List.cons_append, dropOldestOf, hx, if_false]
    rw [ih hrest]

-- Fitting never increases total bytes.
theorem fit_bytes_le_input (total capBytes extra : Nat) :
    ∀ es : List Entry, bytesOf (fit total capBytes extra es) ≤ bytesOf es
  | [] => by simp [fit, bytesOf]
  | front :: rest => by
    unfold fit
    by_cases h : fits total capBytes extra (front :: rest) = true
    · simp only [h, if_true]
      exact Nat.le_refl _
    · simp only [Bool.not_eq_true] at h
      simp only [h, Bool.false_eq_true, if_false]
      have ih := fit_bytes_le_input total capBytes extra rest
      simp only [bytesOf]
      omega

-- Fitting never increases the count for any origin.
theorem fit_originCount_le (origin : Nat) (total capBytes extra : Nat) :
    ∀ es : List Entry,
      originCount origin (fit total capBytes extra es) ≤ originCount origin es
  | [] => by simp [fit, originCount]
  | front :: rest => by
    unfold fit
    by_cases h : fits total capBytes extra (front :: rest) = true
    · simp only [h, if_true]
      exact Nat.le_refl _
    · simp only [Bool.not_eq_true] at h
      simp only [h, Bool.false_eq_true, if_false]
      have ih := fit_originCount_le origin total capBytes extra rest
      simp only [originCount]
      by_cases ho : front.origin = origin <;> simp [ho] <;> omega

-- Fitting leaves fewer entries than the total bound, for a positive bound.
theorem fit_length_lt_total (total capBytes extra : Nat) :
    ∀ es : List Entry, 1 ≤ total →
      (fit total capBytes extra es).length < total
  | [], htotal => by simp [fit]; omega
  | front :: rest, htotal => by
    unfold fit
    by_cases h : fits total capBytes extra (front :: rest) = true
    · simp only [h, if_true]
      have hf : fits total capBytes extra (front :: rest) = true := h
      unfold fits at hf
      have := of_decide_eq_true hf
      exact this.1
    · simp only [Bool.not_eq_true] at h
      simp only [h, Bool.false_eq_true, if_false]
      exact fit_length_lt_total total capBytes extra rest htotal

-- Fitting leaves room for the entry's bytes when the entry fits the cap.
theorem fit_bytes_ok (total capBytes extra : Nat) :
    ∀ es : List Entry, extra ≤ capBytes →
      bytesOf (fit total capBytes extra es) + extra ≤ capBytes
  | [], hextra => by simp [fit, bytesOf]; exact hextra
  | front :: rest, hextra => by
    unfold fit
    by_cases h : fits total capBytes extra (front :: rest) = true
    · simp only [h, if_true]
      unfold fits at h
      have := of_decide_eq_true h
      exact this.2
    · simp only [Bool.not_eq_true] at h
      simp only [h, Bool.false_eq_true, if_false]
      exact fit_bytes_ok total capBytes extra rest hextra

-- Fitting pops zero or more entries from the front: the input is a prefix
-- followed by the result, so the surviving entries keep their order.
theorem fit_is_suffix (total capBytes extra : Nat) :
    ∀ es : List Entry,
      ∃ pre : List Entry, es = pre ++ fit total capBytes extra es
  | [] => ⟨[], by simp [fit]⟩
  | front :: rest => by
    unfold fit
    by_cases h : fits total capBytes extra (front :: rest) = true
    · simp only [h, if_true]
      exact ⟨[], by simp⟩
    · simp only [Bool.not_eq_true] at h
      simp only [h, Bool.false_eq_true, if_false]
      obtain ⟨pre, hpre⟩ := fit_is_suffix total capBytes extra rest
      exists front :: pre
      simp only [List.cons_append]
      exact congrArg (List.cons front) hpre

-- Insert one entry as `park_inner` does when there is room: first enforce the
-- per-origin bound, then the total and byte bounds, then append.
def insertBounded (t : Table) (e : Entry) : List Entry :=
  let entries :=
    if originCount e.origin t.entries ≥ t.perOrigin then
      dropOldestOf t.entries e.origin
    else t.entries
  fit t.total t.bytes e.bytes entries ++ [e]

-- What one parking step did, mirroring Rust `ParkOutcome`. A freshly parked
-- hint is never `expired`; an expired hint is a prepared entry whose original
-- lifetime elapsed before it was put back after a replay retry.
inductive ParkOutcome where
  | inserted
  | duplicate
  | oversized
  | expired

-- The pure parking step: refuse oversized hints, ignore duplicates, otherwise
-- insert with eviction. Returns the new table.
def park (t : Table) (now : Nat) (e : Entry) : Table :=
  -- A single hint above the whole byte cap is refused.
  if e.bytes > t.bytes then t
  -- Expired hints are pruned first.
  else
    let liveEntries := prune t.ttl now t.entries
    -- A duplicate for the same origin and head identity is ignored, even
    -- when it was parked at a different time or charged different bytes.
    if liveEntries.any (fun old => sameHead old e) then { t with entries := liveEntries }
    -- Otherwise evict and append.
    else { t with entries := insertBounded { t with entries := liveEntries } e }

-- The pure parking step with its outcome, mirroring Rust `ParkOutcome`.
def parkWithOutcome (t : Table) (now : Nat) (e : Entry) : Table × ParkOutcome :=
  -- A single hint above the whole byte cap is refused.
  if e.bytes > t.bytes then (t, .oversized)
  -- Expired hints are pruned first.
  else
    let liveEntries := prune t.ttl now t.entries
    -- A duplicate for the same origin and head identity is ignored, even
    -- when it was parked at a different time or charged different bytes.
    if liveEntries.any (fun old => sameHead old e) then
      ({ t with entries := liveEntries }, .duplicate)
    -- Otherwise evict and append.
    else
      ({ t with entries := insertBounded { t with entries := liveEntries } e },
        .inserted)

-- The table side of the outcome-returning park is the original table function.
theorem parkWithOutcome_table (t : Table) (now : Nat) (e : Entry) :
    (parkWithOutcome t now e).1 = park t now e := by
  unfold park parkWithOutcome
  by_cases hb : e.bytes > t.bytes
  · simp [hb]
  · simp only [hb, if_false]
    by_cases hd : (prune t.ttl now t.entries).any (fun old => sameHead old e) = true
    · simp [hd]
    · simp [hd]

-- An oversized hint reports the oversized outcome and changes nothing.
theorem oversized_outcome (t : Table) (now : Nat) (e : Entry)
    (hb : e.bytes > t.bytes) :
    (parkWithOutcome t now e).1 = t ∧
      (parkWithOutcome t now e).2 = ParkOutcome.oversized := by
  unfold parkWithOutcome
  simp [hb]

-- A duplicate reports the duplicate outcome and is not added again.
theorem duplicate_outcome (t : Table) (now : Nat) (e : Entry)
    (hb : ¬ e.bytes > t.bytes)
    (hd : (prune t.ttl now t.entries).any (fun old => sameHead old e) = true) :
    (parkWithOutcome t now e).1 = { t with entries := prune t.ttl now t.entries } ∧
      (parkWithOutcome t now e).2 = ParkOutcome.duplicate := by
  unfold parkWithOutcome
  simp only [hb, if_false]
  simp [hd]

-- A fresh, in-bounds, non-duplicate hint reports the inserted outcome.
theorem inserted_outcome (t : Table) (now : Nat) (e : Entry)
    (hb : ¬ e.bytes > t.bytes)
    (hd : (prune t.ttl now t.entries).any (fun old => sameHead old e) = false) :
    (parkWithOutcome t now e).2 = ParkOutcome.inserted := by
  unfold parkWithOutcome
  simp only [hb, if_false]
  simp [hd]

-- Replay takes every live hint for `origin` and keeps the other origins.
def takeOrigin (t : Table) (now : Nat) (origin : Nat) :
    List Entry × Table :=
  let liveEntries := prune t.ttl now t.entries
  let taken := liveEntries.filter (fun e => decide (e.origin = origin))
  let kept := liveEntries.filter (fun e => decide (e.origin ≠ origin))
  (taken, { t with entries := kept })

-- A duplicate head identity (same origin, collection, document and cid) of
-- a live parked hint is not added again, whatever its insertion time or
-- byte charge.
theorem duplicate_not_parked (t : Table) (now : Nat) (e : Entry)
    (hd : (prune t.ttl now t.entries).any (fun old => sameHead old e) = true)
    (hb : ¬ e.bytes > t.bytes) :
    (park t now e).entries = prune t.ttl now t.entries := by
  unfold park
  simp only [hb, if_false]
  simp [hd]

-- A hint larger than the whole byte bound is refused and changes nothing.
theorem oversized_refused (t : Table) (now : Nat) (e : Entry)
    (hb : e.bytes > t.bytes) :
    park t now e = t := by
  unfold park
  simp [hb]

-- An expired hint is never returned for replay.
theorem expired_not_replayed (t : Table) (now origin : Nat) (e : Entry)
    (hexp : t.ttl ≤ now - e.inserted) :
    e ∉ (takeOrigin t now origin).1 ∧ e ∉ (takeOrigin t now origin).2.entries := by
  have hnot : live t.ttl now e = false := by
    unfold live
    simp [Nat.not_lt.mpr hexp]
  unfold takeOrigin prune
  dsimp only
  constructor
  · intro hmem
    simp only [List.mem_filter, hnot, Bool.false_and] at hmem
    simp at hmem
  · intro hmem
    simp only [List.mem_filter, hnot, Bool.false_and] at hmem
    simp at hmem

-- Replaying one origin leaves every entry of another origin untouched.
theorem take_origin_only (t : Table) (now origin : Nat) :
    (takeOrigin t now origin).2.entries =
      (prune t.ttl now t.entries).filter (fun e => decide (e.origin ≠ origin)) := by
  unfold takeOrigin
  rfl

-- Every hint taken for replay belongs to that origin and was live.
theorem take_origin_entries (t : Table) (now origin : Nat) (e : Entry)
    (htake : e ∈ (takeOrigin t now origin).1) :
    e.origin = origin ∧ live t.ttl now e = true := by
  simp only [takeOrigin, prune, List.mem_filter, Bool.and_eq_true,
    decide_eq_true_eq] at htake
  exact ⟨htake.2, htake.1.2⟩

-- Appending one entry adds its bytes to the total.
theorem bytesOf_append_singleton (es : List Entry) (e : Entry) :
    bytesOf (es ++ [e]) = bytesOf es + e.bytes := by
  induction es with
  | nil => simp [bytesOf]
  | cons x rest ih =>
    simp only [List.cons_append, bytesOf, ih]
    omega

-- Appending one entry adds one to its origin's count.
theorem originCount_append_singleton (origin : Nat) (es : List Entry) (e : Entry) :
    originCount origin (es ++ [e]) =
      originCount origin es + (if e.origin = origin then 1 else 0) := by
  induction es with
  | nil => simp [originCount]
  | cons x rest ih =>
    simp only [List.cons_append, originCount, ih]
    omega

-- Inserting keeps an origin's count within its per-origin bound.
theorem insertBounded_originCount (t : Table) (e : Entry)
    (hpos : 1 ≤ t.perOrigin)
    (hbound : originCount e.origin t.entries ≤ t.perOrigin) :
    originCount e.origin (insertBounded t e) ≤ t.perOrigin := by
  unfold insertBounded
  by_cases hfull : originCount e.origin t.entries ≥ t.perOrigin
  · simp only [hfull, if_true]
    have hdrop_eq := originCount_dropOldestOf_eq e.origin t.entries (by omega)
    have hfit := fit_originCount_le e.origin t.total t.bytes e.bytes
      (dropOldestOf t.entries e.origin)
    rw [originCount_append_singleton]
    simp only [if_pos rfl]
    have hfit' : originCount e.origin (fit t.total t.bytes e.bytes
        (dropOldestOf t.entries e.origin)) + 1 ≤ t.perOrigin := by omega
    simpa using hfit'
  · simp only [hfull, if_false]
    have hfit := fit_originCount_le e.origin t.total t.bytes e.bytes t.entries
    rw [originCount_append_singleton]
    simp
    omega

-- Inserting keeps a table within its total entry bound.
theorem insertBounded_length (t : Table) (e : Entry)
    (hpos : 1 ≤ t.total) :
    (insertBounded t e).length ≤ t.total := by
  unfold insertBounded
  by_cases hfull : originCount e.origin t.entries ≥ t.perOrigin
  · simp only [hfull, if_true]
    have hfit := fit_length_lt_total t.total t.bytes e.bytes
      (dropOldestOf t.entries e.origin) hpos
    simp only [List.length_append, List.length_singleton]
    omega
  · simp only [hfull, if_false]
    have hfit := fit_length_lt_total t.total t.bytes e.bytes t.entries hpos
    simp only [List.length_append, List.length_singleton]
    omega

-- Inserting keeps a table within its resident byte bound.
theorem insertBounded_bytes (t : Table) (e : Entry)
    (hextra : e.bytes ≤ t.bytes) :
    bytesOf (insertBounded t e) ≤ t.bytes := by
  unfold insertBounded
  by_cases hfull : originCount e.origin t.entries ≥ t.perOrigin
  · simp only [hfull, if_true]
    have hfit := fit_bytes_ok t.total t.bytes e.bytes
      (dropOldestOf t.entries e.origin) hextra
    have hbytes := bytesOf_append_singleton
      (fit t.total t.bytes e.bytes (dropOldestOf t.entries e.origin)) e
    omega
  · simp only [hfull, if_false]
    have hfit := fit_bytes_ok t.total t.bytes e.bytes t.entries hextra
    have hbytes := bytesOf_append_singleton
      (fit t.total t.bytes e.bytes t.entries) e
    omega

-- Parking keeps a bounded table within its per-origin count bound.
theorem per_origin_bounded (t : Table) (now : Nat) (e : Entry)
    (hpos : 1 ≤ t.perOrigin)
    (hbound : originCount e.origin t.entries ≤ t.perOrigin) :
    originCount e.origin (park t now e).entries ≤ t.perOrigin := by
  unfold park
  by_cases hb : e.bytes > t.bytes
  · simp only [hb, if_true]
    exact hbound
  · simp only [hb, if_false]
    have hlive_bound : originCount e.origin (prune t.ttl now t.entries) ≤ t.perOrigin := by
      have hsub : originCount e.origin (prune t.ttl now t.entries) ≤
          originCount e.origin t.entries :=
        originCount_filter e.origin (fun x => live t.ttl now x) t.entries
      omega
    by_cases hd : (prune t.ttl now t.entries).any (fun old => sameHead old e) = true
    · simp only [hd, if_true]
      exact hlive_bound
    · simp only [hd, if_false]
      exact insertBounded_originCount { t with entries := prune t.ttl now t.entries } e
        hpos hlive_bound

-- Parking keeps a bounded table within its total entry bound.
theorem total_bounded (t : Table) (now : Nat) (e : Entry)
    (hpos : 1 ≤ t.total)
    (hbound : t.entries.length ≤ t.total) :
    (park t now e).entries.length ≤ t.total := by
  unfold park
  by_cases hb : e.bytes > t.bytes
  · simp only [hb, if_true]
    exact hbound
  · simp only [hb, if_false]
    have hlive_bound : (prune t.ttl now t.entries).length ≤ t.total := by
      have hsub : (prune t.ttl now t.entries).length ≤ t.entries.length :=
        List.length_filter_le (fun x : Entry => live t.ttl now x) t.entries
      omega
    by_cases hd : (prune t.ttl now t.entries).any (fun old => sameHead old e) = true
    · simp only [hd, if_true]
      exact hlive_bound
    · simp only [hd, if_false]
      exact insertBounded_length { t with entries := prune t.ttl now t.entries } e hpos

-- Parking keeps a bounded table within its resident byte bound.
theorem bytes_bounded (t : Table) (now : Nat) (e : Entry)
    (hbound : bytesOf t.entries ≤ t.bytes) :
    bytesOf (park t now e).entries ≤ t.bytes := by
  unfold park
  by_cases hb : e.bytes > t.bytes
  · simp only [hb, if_true]
    exact hbound
  · simp only [hb, if_false]
    have hextra : e.bytes ≤ t.bytes := by omega
    have hlive_bound : bytesOf (prune t.ttl now t.entries) ≤ t.bytes := by
      have hsub : bytesOf (prune t.ttl now t.entries) ≤ bytesOf t.entries :=
        bytesOf_filter (fun x : Entry => live t.ttl now x) t.entries
      omega
    by_cases hd : (prune t.ttl now t.entries).any (fun old => sameHead old e) = true
    · simp only [hd, if_true]
      exact hlive_bound
    · simp only [hd, if_false]
      exact insertBounded_bytes { t with entries := prune t.ttl now t.entries } e hextra

end ParkedHeadHints
