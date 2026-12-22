import ProllyTree

/-
# ViewMemberLeaf: what a member tree's leaf holds, and why an unread edit changes nothing

The story, in plain words. Every input group of a view keeps a member tree: one entry per
member document, keyed by the document's ID. The entry's value is the leaf hash: SHA-256 over
the canonical DAG-CBOR map from each field the view reads to the CIDs of that field's heads,
sorted, with the document's delete block beside them. The leaf names the writes behind the
values the view reads, not the values themselves and not the document's version: an edit to a
field the view never reads writes no block for a read field, so the leaf stays as it was. As
the write path does, an update that leaves a field's value as it is writes no block for it.

Who acts: a node that maintains the view, writing leaves as source documents change, and
any other node that builds the same group from the same members. What can happen: writes
arrive in any order, edits touch fields the view reads or fields it does not, a document is
deleted. What must never happen:
- two nodes holding the same writes build different leaves or a different member root;
- an edit to a field the view does not read changes the leaf or the root;
- equal leaves stand for different read values, or for different writes (the value leaf
  #3647 had before let two nodes that never shared a write agree on a leaf, and hid a split);
- the read-field skip (compare the old and new leaf hash, skip the group when equal) skips a
  change to a read field or to the deleted status;
- the root depends on the order members were written in.

The proofs:
- `leaf_of_readHeads`, `unread_edit_same_leaf`: the leaf is a function of the docID and the
  read fields' heads alone;
- `leafHash_eq_iff`, `distinct_heads_distinct_leaf`, `skip_iff`: given a codec that reads back
  what it writes and a hash with no collisions (a hypothesis of each theorem, never an axiom),
  equal hashes mean the very same read heads and delete block;
- `same_leaf_same_values`: a block's value is fixed by its CID (content addressing), so equal
  leaves also mean equal read values: the skip never skips a change the view would see;
- `memberRoot_same_set`, `memberRoot_perm`, `root_same_heads`: the member root depends only
  on the set of (docID, leaf) pairs, reusing `ProllyTree.build_same_entries`;
- RED witnesses: `red_value_leaf_hides_writes` (a leaf over read values gives equal leaves for
  different writes), `red_without_delete_misses_delete` (a leaf that leaves the delete block
  out cannot tell a deletion from no change) and `red_head_leaf_changes_on_unread_edit` (a leaf
  that stores the document's head CID changes on an edit to an unread field).

What this model trusts. The DAG-CBOR writer `enc` comes with a reader `dec`; that `dec`
reads back what `enc` wrote is the DAG-CBOR library's contract. SHA-256 is the parameter
`sha`; that it has no collisions is a hypothesis where it is needed. A CID is a number here,
and a field's heads are one CID (a field with several concurrent heads is the same argument
with a sorted list). A docID is a number: its 16 UUID bytes read big-endian, which sorts as
the bytes do.

Rust this stands for:
- `crates/foundation/prolly/src/tree.rs` `Tree` and `crates/foundation/prolly/src/build.rs`
  `Builder`: the member tree, built and edited (`ProllyTree.lean`);
- `crates/database/db/src/block/builder/mod.rs` `field_heads`: the per-field heads the leaf
  hashes;
- `crates/foundation/defra-core/src/view_block/leaf.rs` `ReadHeads::encode` (`enc`, each
  read field's heads sorted by their binary bytes) and `ReadHeads::leaf_hash` (`leafHash`),
  `member_entry` (`leaf`); `crates/database/views/src/single/member.rs` `MemberTree::build`:
  the member tree a build writes (`memberRoot`); `crates/database/db/src/view/member_heads.rs`
  `StoreHeads`: the read heads, from the document's head set;
- planned: the delete block in the leaf map, and the drain's read-field skip (planned
  `read_field_skip`), which compares leaf hashes.
-/
namespace ViewMemberLeaf

open ProllyTree

-- A row of bytes, each byte a number.
abbrev Bytes := List Nat

-- One version of a source document, as the view sees it.
structure Version (Field Val : Type) where
  -- The value of every field, read or not.
  value : Field → Val
  -- The CID of each field's head block at this version.
  fieldHead : Field → Nat
  -- The CID of the block that deletes the document, if this version deletes it.
  deleteBlock : Option Nat
  -- The version's head CID, as a number; the leaf must not depend on it.
  head : Nat

-- What the leaf hashes: each read field with its head CID, in the view's read order, and the
-- delete block.
abbrev ReadHeads (Field : Type) := List (Field × Nat) × Option Nat

-- Any type of field names, any type of values.
variable {Field Val : Type}

-- The read heads of a version: each read field paired with its head CID, then the delete block.
def readHeads (reads : List Field) (v : Version Field Val) : ReadHeads Field :=
  -- The read fields' heads, then the block that deletes the document, if any.
  (reads.map (fun f => (f, v.fieldHead f)), v.deleteBlock)

-- Two versions have the same read heads exactly when they agree on every read field's head
-- and on the delete block.
theorem readHeads_eq_iff (reads : List Field) (v w : Version Field Val) :
    readHeads reads v = readHeads reads w ↔
      (∀ f ∈ reads, v.fieldHead f = w.fieldHead f) ∧ v.deleteBlock = w.deleteBlock := by
  -- A pair is equal when both halves are.
  simp only [readHeads, Prod.mk.injEq]
  -- Show each direction.
  constructor
  -- Equal read heads: agree on each read field's head and on the delete block.
  · rintro ⟨hm, hd⟩
    -- The delete block is the second half; each field comes from the first.
    refine ⟨fun f hf => ?_, hd⟩
    -- Two maps over the same list are equal exactly when they agree at each element.
    have h := List.map_inj_left.1 hm f hf
    -- At `f`, the pairs `(f, v f)` and `(f, w f)` are equal, so the heads are.
    simpa using h
  -- Agreeing on each read field's head and on the delete block: equal read heads.
  · rintro ⟨hm, hd⟩
    -- The maps agree at each read field, and the delete blocks are equal.
    exact ⟨List.map_inj_left.2 (fun f hf => by simp [hm f hf]), hd⟩

section Leaf

-- The canonical DAG-CBOR writer of read heads, the hash, and the view's read fields.
variable (enc : ReadHeads Field → Bytes) (sha : Bytes → Nat) (reads : List Field)

-- The leaf hash of a version: SHA-256 over the canonical map of its read heads.
def leafHash (v : Version Field Val) : Nat :=
  -- Hash the bytes of the read heads' map.
  sha (enc (readHeads reads v))

-- A member tree entry: the docID, then the leaf hash.
def leaf (doc : Nat) (v : Version Field Val) : Entry :=
  -- The key is the docID; the value is the leaf hash.
  (doc, leafHash enc sha reads v)

-- The leaf is fixed by the docID and the read heads: equal read heads, equal leaf.
theorem leaf_of_readHeads {v w : Version Field Val}
    (h : readHeads reads v = readHeads reads w) (doc : Nat) :
    leaf enc sha reads doc v = leaf enc sha reads doc w := by
  -- The leaf reads the version only through its read heads.
  simp [leaf, leafHash, h]

-- An edit that moves no read field's head and not the delete block leaves the leaf as it
-- was, whatever else changed, the document's head CID included. An edit to unread fields
-- writes no block for a read field, so it is such an edit.
theorem unread_edit_same_leaf {v w : Version Field Val}
    (hr : ∀ f ∈ reads, v.fieldHead f = w.fieldHead f) (hd : v.deleteBlock = w.deleteBlock)
    (doc : Nat) :
    leaf enc sha reads doc v = leaf enc sha reads doc w :=
  -- The read heads are equal, so the leaves are.
  leaf_of_readHeads enc sha reads ((readHeads_eq_iff reads v w).2 ⟨hr, hd⟩) doc

-- The codec's reader: it reads back what `enc` wrote.
variable (dec : Bytes → Option (ReadHeads Field))

-- With a reader for the writer and a hash without collisions, equal leaf hashes mean equal
-- read heads, and equal read heads mean equal hashes.
theorem leafHash_eq_iff (hdec : ∀ m, dec (enc m) = some m) (hsha : ∀ a b, sha a = sha b → a = b)
    (v w : Version Field Val) :
    leafHash enc sha reads v = leafHash enc sha reads w ↔ readHeads reads v = readHeads reads w := by
  -- Show each direction.
  constructor
  -- Equal hashes: the hashed bytes are equal, so the read heads written are.
  · intro h
    -- No collisions: the two maps' bytes are the same bytes.
    have hb := hsha _ _ h
    -- Read both back with the codec's reader.
    have hv := hdec (readHeads reads v)
    -- The second reads back to its own read heads.
    rw [hb, hdec (readHeads reads w)] at hv
    -- One reading, one answer.
    exact (Option.some.inj hv).symm
  -- Equal read heads: the same bytes are hashed.
  · intro h
    -- Unfold the hash and use the equality.
    simp [leafHash, h]

-- Under the same hypotheses, different read heads give different leaves.
theorem distinct_heads_distinct_leaf (hdec : ∀ m, dec (enc m) = some m)
    (hsha : ∀ a b, sha a = sha b → a = b) {v w : Version Field Val}
    (hne : readHeads reads v ≠ readHeads reads w) (doc : Nat) :
    leaf enc sha reads doc v ≠ leaf enc sha reads doc w := by
  -- Suppose the leaves were equal.
  intro h
  -- Then their second halves, the leaf hashes, are equal.
  have hh : leafHash enc sha reads v = leafHash enc sha reads w := congrArg Prod.snd h
  -- And equal hashes mean equal read heads, which they are not.
  exact hne ((leafHash_eq_iff enc sha reads dec hdec hsha v w).1 hh)

-- The read-field skip compares the old and new leaf hashes. Its test is exactly "no read
-- field's head moved and the delete block did not change".
theorem skip_iff (hdec : ∀ m, dec (enc m) = some m) (hsha : ∀ a b, sha a = sha b → a = b)
    (v w : Version Field Val) :
    leafHash enc sha reads v = leafHash enc sha reads w ↔
      (∀ f ∈ reads, v.fieldHead f = w.fieldHead f) ∧ v.deleteBlock = w.deleteBlock := by
  -- Equal hashes are equal read heads, which are agreement on read heads and the delete block.
  rw [leafHash_eq_iff enc sha reads dec hdec hsha, readHeads_eq_iff]

-- Equal leaves mean equal read values too: a block's value is fixed by its CID (`val`, content
-- addressing), so two versions with the same read heads read the same values. The skip never
-- skips a change the view would see.
theorem same_leaf_same_values (hdec : ∀ m, dec (enc m) = some m)
    (hsha : ∀ a b, sha a = sha b → a = b) (val : Field → Nat → Val) {v w : Version Field Val}
    (hv : ∀ f, v.value f = val f (v.fieldHead f)) (hw : ∀ f, w.value f = val f (w.fieldHead f))
    (h : leafHash enc sha reads v = leafHash enc sha reads w) :
    (∀ f ∈ reads, v.value f = w.value f) ∧ v.deleteBlock = w.deleteBlock := by
  -- Equal leaves: the read heads agree, and so does the delete block.
  obtain ⟨hr, hd⟩ := (skip_iff enc sha reads dec hdec hsha v w).1 h
  -- Each read value is the value of its head block, and the heads agree.
  exact ⟨fun f hf => by rw [hv f, hw f, hr f hf], hd⟩

end Leaf

/-! ## RED: three leaves the design rules out -/

section Red

-- The writer, the hash and the read fields, as before.
variable (enc : ReadHeads Field → Bytes) (sha : Bytes → Nat) (reads : List Field)

-- A leaf hash over the read values and the deleted status, as #3647 had before.
def leafHashByValues (encV : List (Field × Val) × Bool → Bytes) (v : Version Field Val) : Nat :=
  -- The read fields' values, then whether the version deletes the document.
  sha (encV (reads.map (fun f => (f, v.value f)), v.deleteBlock.isSome))

-- RED: two versions that read the same values from different writes (a field written back to
-- a value, or two counters each incremented once) get the same value leaf, though their read
-- heads differ: a node holding one would list a head computed from the other, claiming writes
-- it never saw, and the split hides.
theorem red_value_leaf_hides_writes (encV : List (Field × Val) × Bool → Bytes)
    {v w : Version Field Val} (hr : ∀ f ∈ reads, v.value f = w.value f)
    (hd : v.deleteBlock = w.deleteBlock) (f : Field) (hf : f ∈ reads)
    (hh : v.fieldHead f ≠ w.fieldHead f) :
    leafHashByValues sha reads encV v = leafHashByValues sha reads encV w ∧
      readHeads reads v ≠ readHeads reads w := by
  -- The first half: the same values and status are hashed.
  refine ⟨?_, ?_⟩
  · -- The maps agree at each read field, and the deleted statuses are equal.
    have hm : reads.map (fun g => (g, v.value g)) = reads.map (fun g => (g, w.value g)) :=
      List.map_inj_left.2 (fun g hg => by simp [hr g hg])
    -- Rewrite the read values and the delete block of `v` into `w`'s.
    simp only [leafHashByValues, hd, hm]
  -- The second half: the heads differ at `f`.
  · -- Suppose the read heads were equal.
    intro h
    -- Then `f`'s heads would be equal, and they are not.
    exact hh (((readHeads_eq_iff reads v w).1 h).1 f hf)

-- A leaf hash that leaves the delete block out of the map (always writes `none`).
def leafHashNoDelete (v : Version Field Val) : Nat :=
  -- Only the read fields' heads, the delete block replaced by a constant.
  sha (enc (reads.map (fun f => (f, v.fieldHead f)), none))

-- RED: with the delete block left out, deleting a document gives the same hash as not
-- deleting it, though the read heads differ: the skip would skip a deletion.
theorem red_without_delete_misses_delete (v : Version Field Val) (c : Nat)
    (h0 : v.deleteBlock = none) :
    leafHashNoDelete enc sha reads v = leafHashNoDelete enc sha reads { v with deleteBlock := some c } ∧
      readHeads reads v ≠ readHeads reads { v with deleteBlock := some c } := by
  -- The first half: the hashed map is the same; the second: the delete block differs.
  refine ⟨rfl, ?_⟩
  -- Suppose the read heads were equal.
  intro h
  -- Then the delete blocks would be equal, but one is none and the other is not.
  have hd := congrArg Prod.snd h
  -- `none` is not `some c`.
  simp [readHeads, h0] at hd

-- A leaf that stores the member's head CID instead of the read heads' hash.
def leafByHead (doc : Nat) (v : Version Field Val) : Entry :=
  -- The key is the docID; the value is the head CID.
  (doc, v.head)

-- RED: a leaf that stores the document's head changes on an edit to a field the view does not
-- read, since every edit makes a new head; the root then moves with no change to the output.
theorem red_head_leaf_changes_on_unread_edit {v w : Version Field Val}
    (_hr : ∀ f ∈ reads, v.fieldHead f = w.fieldHead f) (_hd : v.deleteBlock = w.deleteBlock)
    (hh : v.head ≠ w.head) (doc : Nat) :
    leafByHead doc v ≠ leafByHead doc w := by
  -- Suppose the leaves were equal.
  intro h
  -- Then the heads would be equal, and they are not.
  exact hh (congrArg Prod.snd h)

end Red

/-! ## The member tree: its root depends only on the set of (docID, leaf) pairs -/

-- The member tree's entry list, written one entry at a time in the order given: each write is
-- `ProllyTree.insert`, which keeps the list sorted by docID.
def fromList (l : List Entry) : List Entry :=
  -- Insert each entry, the last one first, into an empty list.
  l.foldr (fun e acc => ProllyTree.insert e.1 e.2 acc) []

-- The entry list built by writes is always sorted by docID.
theorem fromList_sorted : ∀ l : List Entry, Sorted (fromList l)
  -- No writes: the empty list is sorted.
  | [] => List.Pairwise.nil
  -- One more write: inserting into a sorted list keeps it sorted.
  | _ :: l => sorted_insert _ _ _ (fromList_sorted l)

-- When no docID is written twice, the built list holds exactly the entries written.
theorem mem_fromList : ∀ (l : List Entry), (l.map Prod.fst).Nodup → ∀ e, e ∈ fromList l ↔ e ∈ l
  -- No writes: nothing in either.
  | [], _, e => by simp [fromList]
  -- A first write `x`, then the rest.
  | x :: l, hn, e => by
    -- `x`'s docID is not among the rest's, and the rest's docIDs are distinct.
    rw [List.map_cons, List.nodup_cons] at hn
    -- The built list is `x` inserted into the rest's built list.
    show e ∈ ProllyTree.insert x.1 x.2 (fromList l) ↔ e ∈ x :: l
    -- An entry is in it when it is `x`, or in the rest's list with another docID.
    rw [mem_insert _ _ _ (fromList_sorted l), mem_fromList l hn.2 e, List.mem_cons]
    -- Show each direction.
    constructor
    -- In the built list: it is `x`, or one of the rest.
    · rintro (h | ⟨h, _⟩)
      -- It is `x`, written as its two halves.
      · exact Or.inl (by rw [h])
      -- It is one of the rest.
      · exact Or.inr h
    -- Written: it is in the built list.
    · rintro (h | h)
      -- It is `x`.
      · exact Or.inl (by rw [h])
      -- It is one of the rest, whose docID is not `x`'s.
      · refine Or.inr ⟨h, ?_⟩
        -- Suppose its docID were `x`'s.
        intro hk
        -- Then `x`'s docID would be among the rest's, and it is not.
        exact hn.1 (List.mem_map.2 ⟨e, h, hk⟩)

-- The member root: the prolly tree root built over the written entries.
def memberRoot (b : List Entry → Entry → Bool) (H : List Entry → Nat) (l : List Entry) : List Entry :=
  -- `ProllyTree.build` over the sorted entry list.
  build b H (fromList l)

-- Two nodes that wrote the same (docID, leaf) pairs, each docID once, get the same root,
-- whatever order they wrote them in.
theorem memberRoot_same_set (b : List Entry → Entry → Bool) (H : List Entry → Nat)
    (l l' : List Entry) (hn : (l.map Prod.fst).Nodup) (hn' : (l'.map Prod.fst).Nodup)
    (h : ∀ e, e ∈ l ↔ e ∈ l') : memberRoot b H l = memberRoot b H l' :=
  -- Both built lists are sorted and hold the same entries: ProllyTree's history independence.
  build_same_entries b H _ _ (fromList_sorted l) (fromList_sorted l')
    (fun e => by rw [mem_fromList l hn, mem_fromList l' hn', h])

-- Writing the same members in another order gives the same root.
theorem memberRoot_perm (b : List Entry → Entry → Bool) (H : List Entry → Nat)
    {l l' : List Entry} (hp : l.Perm l') (hn : (l.map Prod.fst).Nodup) :
    memberRoot b H l = memberRoot b H l' :=
  -- A reordering keeps the docIDs distinct and the entries the same.
  memberRoot_same_set b H l l' hn ((hp.map Prod.fst).nodup_iff.1 hn) (fun _ => hp.mem_iff)

-- Two member lists whose documents have the same read heads, docID by docID, give the same
-- root: an edit to unread fields leaves the member root unchanged.
theorem root_same_heads (enc : ReadHeads Field → Bytes) (sha : Bytes → Nat)
    (reads : List Field) (b : List Entry → Entry → Bool) (H : List Entry → Nat)
    (ms ms' : List (Nat × Version Field Val))
    (h : ms.map (fun p => (p.1, readHeads reads p.2)) = ms'.map (fun p => (p.1, readHeads reads p.2))) :
    memberRoot b H (ms.map (fun p => leaf enc sha reads p.1 p.2)) =
      memberRoot b H (ms'.map (fun p => leaf enc sha reads p.1 p.2)) := by
  -- Each leaf list is the read heads list with each entry hashed.
  have e : ∀ xs : List (Nat × Version Field Val),
      xs.map (fun p => leaf enc sha reads p.1 p.2) =
        (xs.map (fun p => (p.1, readHeads reads p.2))).map (fun q => (q.1, sha (enc q.2))) := by
    -- Mapping twice is mapping once with the two steps together.
    intro xs
    -- Fuse the two maps.
    rw [List.map_map]
    -- The fused step is the leaf.
    rfl
  -- Rewrite both sides through the read heads, which are equal.
  rw [e ms, e ms', h]

end ViewMemberLeaf
