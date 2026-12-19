/-!
# CompositeIndexLookup: a lookup through a composite foreign-key index finds its docs

The story, in plain words. A collection's secondary index keeps one entry per
document. An entry is keyed by the values of the fields the index lists, in
order, and then by the short ID of the document it points at. A relation join
reads the children whose foreign key equals a parent's document ID. What read
the join asks for decides whether it finds them:

- an exact match (`IndexScanType::ExactMatch`) tells the reader "the fields I
  named are the whole key, the document's short ID comes right after", so the
  reader only accepts an entry whose values are exactly those named values;
- a prefix scan (`IndexScanType::PrefixScan`) tells the reader "the fields I
  named start the key", so it accepts every entry whose values begin with them,
  whatever the index's later fields hold.

What used to go wrong (issue #4059): a chunk collection indexes its source's ID
together with two more fields, `[_sourceID, hash, sourceCID]`. A join read the
children with an exact match on the source ID alone, so the reader looked for a
document's short ID where the second field's bytes are, and failed with "index
key missing doc short ID suffix".

What must hold now (`IndexScanType::equality` in
`crates/engine/query/src/planner/index_selection/types.rs` picks the read):
- a prefix scan finds every document whose entry starts with the value
  (`prefix_read_finds_every_doc_under`);
- a prefix scan returns only documents of entries that start with the value
  (`prefix_read_keeps_only_that_value`);
- on a one-field index, an exact match and a prefix scan return the same
  documents (`exact_read_agrees_with_prefix_read_on_one_field`);
- the read the planner picks for a lookup finds every document whose first
  indexed field equals the value, whatever the index's field count
  (`equality_read_finds_every_matching_doc`).

The bug the RED case shows (`exact_read_misses_a_composite_entry`): on an
index whose entries are all keyed by two values, an exact match on the first
value alone returns nothing, so the join finds no child at all.

The model's `Entry` is one index entry's field values and document ID; it does
not model the byte encoding or the reader's decode error, only which entries a
read keeps.

Rust anchors: `IndexScanType::equality` in
`crates/engine/query/src/planner/index_selection/types.rs`;
`ExactMatchIterator::extract_doc_short_id` in
`crates/engine/storage/src/index/eq_iterator.rs`;
`TypeJoinOne` in `crates/engine/query/src/plan/type_join/type_join_one.rs`.
-/

namespace CompositeIndexLookup

-- One index entry: the values of the fields the index lists, in index order,
-- and the short ID of the document it points at.
structure Entry where
  -- The indexed field values of the document, in the index's field order.
  values : List Nat
  -- The document's short ID, which ends the entry's key.
  doc : Nat
  deriving DecidableEq

-- Does `wanted` start `values`? This is what a prefix scan reads: the entry is
-- taken when its values begin with the named fields, whatever follows.
def startsWith : List Nat → List Nat → Bool
  -- No fields named: every entry starts with nothing.
  | [], _ => true
  -- A named field, but no entry values left: it does not start there.
  | _ :: _, [] => false
  -- A named value first: the entry's first value must be equal, and the rest
  -- must start the entry's remaining values.
  | a :: as, b :: bs => (a == b) && startsWith as bs

-- A value list starts itself.
theorem startsWith_self (l : List Nat) : startsWith l l = true := by
  -- Look at the value list one value at a time.
  induction l with
  -- The empty list starts nothing, which is always true.
  | nil => rfl
  -- Equal heads compare equal, and the tails start each other by induction.
  | cons a as ih => simp [startsWith, ih]

-- An exact match on `wanted`: the reader accepts only an entry whose values
-- are exactly `wanted`, then decodes the document's short ID that follows. It
-- returns the short IDs of the documents it read.
def exactRead (wanted : List Nat) (entries : List Entry) : List Nat :=
  -- Keep the entries keyed by exactly these values, then take their documents.
  (entries.filter (fun e => e.values == wanted)).map Entry.doc

-- A prefix scan on `wanted`: the reader accepts every entry whose values begin
-- with `wanted`, then decodes each one's document short ID.
def prefixRead (wanted : List Nat) (entries : List Entry) : List Nat :=
  -- Keep the entries whose values start with the named fields, then their docs.
  (entries.filter (fun e => startsWith wanted e.values)).map Entry.doc

-- The read the planner picks for a lookup on an equality over a field, and the
-- number of fields the index keys an entry by: a prefix scan when the index has
-- later fields, an exact match when the value is the whole key.
def equalityRead (fieldCount v : Nat) (entries : List Entry) : List Nat :=
  -- A composite index needs the prefix scan; a one-field index needs the match.
  if fieldCount > 1 then prefixRead [v] entries else exactRead [v] entries

-- What a read returns comes from an entry it kept.
theorem mem_of_read {f : Entry → Bool} {entries : List Entry} {doc : Nat}
    (h : doc ∈ (entries.filter f).map Entry.doc) :
    ∃ e ∈ entries, f e = true ∧ e.doc = doc := by
  -- `doc` comes from a kept entry.
  obtain ⟨e, he, rfl⟩ := List.mem_map.mp h
  obtain ⟨hem, hkept⟩ := List.mem_filter.mp he
  exact ⟨e, hem, hkept, rfl⟩

-- Promise: a prefix scan on a value finds every document whose entry starts
-- with that value.
theorem prefix_read_finds_every_doc_under (v : Nat) (entries : List Entry) (e : Entry)
    (he : e ∈ entries) (rest : List Nat) (hvals : e.values = v :: rest) :
    e.doc ∈ prefixRead [v] entries := by
  -- The scan keeps `e`, whose values start with `v`, and then takes its doc.
  apply List.mem_map.mpr
  refine ⟨e, ?_, rfl⟩
  exact List.mem_filter.mpr ⟨he, by simp [startsWith, hvals]⟩

-- Promise: a prefix scan on a value returns only documents of entries that
-- start with that value.
theorem prefix_read_keeps_only_that_value (v : Nat) (entries : List Entry) (doc : Nat)
    (hdoc : doc ∈ prefixRead [v] entries) :
    ∃ e ∈ entries, e.doc = doc ∧ ∃ rest, e.values = v :: rest := by
  -- `doc` comes from an entry the scan kept, so its values start with `v`.
  obtain ⟨e, hem, hkept, rfl⟩ := mem_of_read hdoc
  -- Values that start with one value are that value followed by the rest.
  cases hv : e.values with
  -- An empty value list does not start with `v`.
  | nil => simp [startsWith, hv] at hkept
  -- A non-empty list starts with `v` exactly when its first value is `v`.
  | cons w ws =>
    simp [startsWith, hv] at hkept
    exact ⟨e, hem, rfl, ws, by simp [hv, hkept]⟩
-- A one-value key equals another exactly when it starts with it.
theorem beq_single_eq_startsWith (v w : Nat) :
    ((([w] : List Nat) == [v])) = (startsWith [v] [w]) := by
  -- The key's one head is compared against the named value.
  simp only [startsWith, Bool.and_true]
  -- Compare the list `[v]` against `[w]` the other way around.
  have h1 : ((([v] : List Nat) == [w])) = (v == w) := by simp [Bool.and_true]
  rw [← h1]
  exact Bool.beq_comm

-- Promise: on a one-field index, an exact match and a prefix scan on the same
-- value return the same documents.
theorem exact_read_agrees_with_prefix_read_on_one_field (v : Nat) (entries : List Entry)
    (oneField : ∀ e ∈ entries, e.values.length = 1) :
    exactRead [v] entries = prefixRead [v] entries := by
  -- Both reads keep the entries whose one value is `v`, so they agree.
  unfold exactRead prefixRead
  congr 1
  apply List.filter_congr
  intro e he
  -- The entry has exactly one value, so it is `[w]` for some `w`.
  cases hw : e.values with
  | nil =>
    -- No entry of a one-field index has no value.
    have := oneField e he
    simp [hw] at this
  | cons w ws =>
    -- A one-field index has nothing after that value.
    have hlen := oneField e he
    simp [hw] at hlen
    subst hlen
    -- `[w]` equals `[v]` exactly when it starts with `v`.
    exact beq_single_eq_startsWith v w

-- Promise, the RED case: on an index every entry of which is keyed by two
-- values, an exact match on the first value alone returns nothing, so the join
-- finds no child at all.
theorem exact_read_misses_a_composite_entry (v : Nat) (entries : List Entry)
    (twoField : ∀ e ∈ entries, e.values.length = 2) :
    exactRead [v] entries = [] := by
  -- The read keeps no document at all.
  have hnone : ∀ doc, doc ∉ exactRead [v] entries := by
    intro doc hdoc
    obtain ⟨e, hem, hkept, rfl⟩ := mem_of_read hdoc
    -- A kept entry's values equal `[v]`, so it has one value, not two.
    have hsame : e.values = [v] := by simpa using hkept
    have hlen := twoField e hem
    simp [hsame] at hlen
  -- A list with no member is empty.
  cases h : exactRead [v] entries with
  | nil => rfl
  | cons d ds => exact (hnone d (by rw [h]; simp)).elim

-- Promise: the read the planner picks for an equality on the first indexed
-- field finds every document whose entry starts with that value, whatever the
-- index's field count.
theorem equality_read_finds_every_matching_doc (fieldCount v : Nat) (entries : List Entry)
    (shape : ∀ e ∈ entries, e.values.length = fieldCount) (e : Entry) (he : e ∈ entries)
    (hfirst : e.values.head? = some v) :
    e.doc ∈ equalityRead fieldCount v entries := by
  -- The entry starts with `v`, so it is `v` followed by the rest of its values.
  obtain ⟨rest, hvals⟩ : ∃ rest, e.values = v :: rest := by
    cases hv : e.values with
    | nil => simp [hv] at hfirst
    | cons w ws => simp [hv] at hfirst; exact ⟨ws, by simp [hv, hfirst]⟩
  -- Which read ran depends on the index's field count.
  unfold equalityRead
  by_cases hcomp : fieldCount > 1
  -- A composite index reads a prefix scan, which keeps the entry.
  · simp only [hcomp, if_true]
    exact prefix_read_finds_every_doc_under v entries e he rest hvals
  -- A one-field index has one value per entry, so the entry is exactly `[v]`
  -- and the exact match keeps it.
  · simp only [hcomp, if_false]
    have hlen := shape e he
    rw [hvals] at hlen
    have hl : rest.length + 1 = fieldCount := by simpa using hlen
    have hzero : rest.length = 0 := by omega
    have hrest : rest = [] := List.length_eq_zero_iff.mp hzero
    subst hrest
    apply List.mem_map.mpr
    refine ⟨e, ?_, rfl⟩
    exact List.mem_filter.mpr ⟨he, by simp [hvals]⟩

end CompositeIndexLookup
