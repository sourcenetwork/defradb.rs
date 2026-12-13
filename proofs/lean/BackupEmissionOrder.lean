/-!
# BackupEmissionOrder: sorting a document's blocks by key emits every named block first

The story, in plain words. A restore replays a document's blocks through the
merge handler, and a merge reads the blocks its block names: a composite reads
the field blocks it links, a block reads its own heads, and a signed block
reads its signature block. What a missing name costs is not a wait, and it
differs by kind: a composite whose linked field block is not stored answers
`MergeError::Storage` ("Linked block ... not found in blockstore"), which is
retryable, so the restore retries it forever and gets no further; a block whose
signature block is not stored is refused with `SignatureVerificationFailed`,
which is terminal, so the block is rejected for good and never retried; a
composite whose encryption block is missing merges anyway and drops that
field's delta (today, on a node with no KMS; the #4114 restore turns it into an
error); and a head that is not stored is skipped by the walk ("Parent block not
in blockstore, skipping") and the child merges, so a head never makes anything
wait. So an export must write blocks in an order where every named block comes
before the block naming it: a stall, a refusal and a lost delta are each a name
met too late.

The export orders a document's blocks by a key: the priority first, then the
kind of block (a signature or encryption leaf, then a field or immutable block,
then a composite), then the block's own number so that two different blocks
never share a place. A block's head has a strictly lower priority than the
block itself, a composite's field block has at most the composite's priority,
and a leaf has its block's priority. Under those three facts every edge goes
strictly down the key, so sorting by key writes every named block first,
whatever order the walk found the blocks in.

Who acts: the writer, which sorts; the merge handler, which merges in the order
it is handed. What can happen: a document's blocks are walked in any order, and
blocks share a priority. What must never happen: a block written before a block
it names, so the restore stalls on a linked field block, refuses a signed block
for good, or loses an encrypted field's delta.

What is promised:
- the key order is a strict order — transitive and irreflexive
  (`ltKey_trans`, `ltKey_irrefl`) — so sorting cannot loop or contradict itself;
- every edge kind goes strictly down the key (`names_lt`), with the priority
  facts as hypotheses on the edge: a head strictly below, a field block at most
  the composite's priority, a leaf at the same priority and a lower rank;
- in any ascending list a named block sits before the block naming it
  (`ascending_emits_named_first`): the merge-critical statement;
- the sort the export uses produces an ascending list (`sort_ascending`) holding
  every block (`sort_mem`), so sorting a document's blocks is a topological
  order of its naming edges (`sort_is_topological`);
- a document's encryption leaves are emitted before all its blocks
  (`encryption_first`): the contract's layout, which the key order alone does
  not give, since a lower priority sorts ahead of a leaf.

Assumed, not modelled: the priority facts, which
`crates/database/db/src/block/builder/write.rs` establishes when a block is
written — a composite's priority is the highest live head's plus one and a field
block's is its own heads' plus one, so a head is strictly lower and a linked
field block is at most the composite's. Only this node's writes pass through
there: a block merged from a peer is stored with whatever priority it carries,
and nothing in the merge checks the facts. So the export may sort by priority
only after checking each edge's fact as it walks; a document with an edge that
breaks one is emitted in a plain links-first walk instead (#4113), and this
proof covers the sorted case. The block number used as the last
tie-break stands in for the block's CID; the merge does not care which of two
unrelated blocks at one key goes first. The contract's "a signature leaf just
before its block" is proved as *before*, not adjacent: a field block at the same
priority ranks between a composite and its signature leaf, so the two are not
neighbours. The contract's key blocks
come ahead of the document's blocks, which sorting alone does not give — a lower
priority sorts ahead of a leaf whatever its rank — so `emitDocument` writes the
encryption leaves as a prefix. Pruned history, where a block
names a head that no longer exists, is the export's failure case, not an order
question.

Rust anchors: `crates/database/db/src/block/builder/write.rs` computes
`composite_priority` (the snapshot's maximum priority plus one) and
`field_priority` (the field's own maximum plus one), which are the two priority
facts above; `crates/foundation/defra-core/src/block.rs` is the `Block` whose
`delta`, `heads`, `links`, `encryption` and `signature` are the edges modelled
here. `crates/database/db/src/backup/car_export/document.rs` writes a
document's blocks by this key: `walk` meets them in its reverse, largest key
first, and `segment` walks a long history again a segment at a time
(`proofs/tla/BackupHistorySegments.tla`); and
`crates/database/db/src/backup/car_export/run.rs` writes the encryption leaves
first in `write_documents`.
-/

namespace BackupEmissionOrder

/-! ## 1. Blocks, their kind and their key -/

/-- The kind of a block, in the order the emission key ranks them: a signature
or encryption leaf, then a field (or immutable) block, then a composite. -/
inductive Kind where
  /-- A signature or an encryption block: it names no block, and blocks name it. -/
  | leaf
  /-- A field's delta block, or a document's immutable block. -/
  | field
  /-- A document's or a collection's composite block. -/
  | composite
deriving DecidableEq, Repr

/-- A kind's rank in the emission key: leaves first, then fields, then
composites. Blocks of equal priority are ordered by this rank. -/
def Kind.rank : Kind → Nat
  -- A leaf is emitted before the blocks at its priority.
  | .leaf => 0
  -- A field block is emitted before the composite at its priority.
  | .field => 1
  -- A composite is emitted last at its priority.
  | .composite => 2

/-- One block: a number naming it, its priority, and its kind. -/
structure Block where
  /-- A number standing in for the block's CID, which breaks the last tie. -/
  id : Nat
  /-- The block's priority: every head of it is strictly below. -/
  priority : Nat
  /-- The block's kind. -/
  kind : Kind
deriving DecidableEq, Repr

/-- Strictly earlier in the emission order: priority, then kind rank, then the
block's number, so two different blocks never share a place. -/
def ltKey (a b : Block) : Prop :=
  -- A lower priority; or the same priority and a lower rank; or the same
  -- priority and rank and a lower number.
  a.priority < b.priority
    ∨ (a.priority = b.priority
        ∧ (a.kind.rank < b.kind.rank
            ∨ (a.kind.rank = b.kind.rank ∧ a.id < b.id)))

/-- The key order is transitive: earlier than, then earlier than, is earlier. -/
theorem ltKey_trans {a b c : Block} (h1 : ltKey a b) (h2 : ltKey b c) : ltKey a c := by
  -- Every part of the key only ever falls, so three parts fall together.
  unfold ltKey at *
  rcases h1 with h | h <;> rcases h2 with g | g
  -- A lower priority at either step is enough.
  · exact Or.inl (Nat.lt_trans h g)
  · exact Or.inl (by omega)
  · exact Or.inl (by omega)
  · -- The same priority in both steps: the ranks and the numbers decide.
    rcases h with ⟨hp, hr⟩
    rcases g with ⟨gp, gr⟩
    refine Or.inr ⟨by omega, ?_⟩
    rcases hr with hr | hr <;> rcases gr with gr | gr
    · exact Or.inl (by omega)
    · exact Or.inl (by omega)
    · exact Or.inl (by omega)
    · exact Or.inr ⟨by omega, by omega⟩

/-- The key order is irreflexive: no block is earlier than itself. -/
theorem ltKey_irrefl (a : Block) : ¬ ltKey a a := by
  -- Every part would have to be below itself.
  unfold ltKey
  omega

/-- If one block is earlier than another, the other is not earlier than it. -/
theorem ltKey_asymm {a b : Block} (h : ltKey a b) : ¬ ltKey b a := by
  -- Two steps forward would be a step from a block to itself.
  intro g
  exact ltKey_irrefl a (ltKey_trans h g)

/-- Two kinds with the same rank are the same kind: the ranks separate them. -/
theorem rank_inj {a b : Kind} (h : a.rank = b.rank) : a = b := by
  -- Three kinds, so three cases each way.
  cases a <;> cases b <;> simp_all [Kind.rank]

/-- Of any two blocks, one is earlier, or they are the same block, or the other
is earlier: the comparison decides every pair. -/
theorem ltKey_total_or (a b : Block) : ltKey a b ∨ a = b ∨ ltKey b a := by
  -- Compare the priorities, then the ranks, then the numbers.
  unfold ltKey
  rcases Nat.lt_trichotomy a.priority b.priority with h | h | h
  · -- A lower priority: earlier.
    exact Or.inl (Or.inl h)
  · rcases Nat.lt_trichotomy a.kind.rank b.kind.rank with g | g | g
    · -- The same priority and a lower rank: earlier.
      exact Or.inl (Or.inr ⟨h, Or.inl g⟩)
    · rcases Nat.lt_trichotomy a.id b.id with e | e | e
      · -- The same priority and rank and a lower number: earlier.
        exact Or.inl (Or.inr ⟨h, Or.inr ⟨g, e⟩⟩)
      · -- Every part agrees, so the blocks do.
        right
        left
        have hk : a.kind = b.kind := by
          cases ha : a.kind <;> cases hb : b.kind <;> simp_all [Kind.rank]
        cases a
        cases b
        simp_all
      · -- The same priority and rank and a higher number: later.
        exact Or.inr (Or.inr (Or.inr ⟨by omega, Or.inr ⟨by omega, e⟩⟩))
    · -- The same priority and a higher rank: later.
      exact Or.inr (Or.inr (Or.inr ⟨by omega, Or.inl g⟩))
  · -- A higher priority: later.
    exact Or.inr (Or.inr (Or.inl h))

/-! ## 2. Which block names which -/

/-- A block names another: the edges the emission order must respect. -/
inductive Names : Block → Block → Prop where
  /-- A head is strictly lower in priority: a composite's previous composite, a
  field block's previous field block. -/
  | head {b c : Block} (h : c.priority < b.priority) : Names b c
  /-- A composite names its field blocks, whose priority is at most its own. -/
  | field {b c : Block} (h : c.priority ≤ b.priority)
      (hb : b.kind = Kind.composite) (hc : c.kind = Kind.field) : Names b c
  /-- A block names its signature or encryption leaf, at its own priority. -/
  | leaf {b c : Block} (h : c.priority = b.priority) (hc : c.kind = Kind.leaf)
      (hb : b.kind ≠ Kind.leaf) : Names b c

/-- A field block's rank is below the composite's: at one priority the field
block is emitted first. -/
theorem rank_field_lt_composite (b c : Block) (hb : b.kind = Kind.composite)
    (hc : c.kind = Kind.field) : c.kind.rank < b.kind.rank := by
  -- Rewrite both kinds, then the two ranks are numbers.
  rw [hb, hc]
  decide

/-- A leaf's rank is below any other block's: at one priority the leaf is
emitted first. -/
theorem rank_leaf_lt (b c : Block) (hb : b.kind ≠ Kind.leaf)
    (hc : c.kind = Kind.leaf) : c.kind.rank < b.kind.rank := by
  -- The leaf's rank is zero; the block is a field or a composite.
  rw [hc]
  cases h : b.kind with
  | leaf => exact absurd h hb
  | field => decide
  | composite => decide

/-- Every edge goes strictly down the emission key: the named block is earlier
than the block naming it. -/
theorem names_lt {b c : Block} (h : Names b c) : ltKey c b := by
  -- One case per edge kind.
  cases h with
  | head h =>
    -- A head is strictly lower in priority, so earlier.
    exact Or.inl h
  | field h hb hc =>
    -- At most the composite's priority, and a lower rank at equal priority.
    rcases Nat.lt_or_eq_of_le h with g | g
    · exact Or.inl g
    · exact Or.inr ⟨g, Or.inl (rank_field_lt_composite b c hb hc)⟩
  | leaf h hc hb =>
    -- The same priority, and a leaf's rank is the lowest.
    exact Or.inr ⟨h, Or.inl (rank_leaf_lt b c hb hc)⟩

/-- A block never names itself: the emission order would be a cycle. -/
theorem names_irrefl (b : Block) : ¬ Names b b := by
  -- Its key would be earlier than itself.
  intro h
  exact ltKey_irrefl b (names_lt h)

/-! ## 3. An ascending list emits every named block first -/

-- The key order is decided by comparing the two numbers.
instance : DecidableRel ltKey := fun _ _ => by unfold ltKey; infer_instance

/-- The sort's comparison: the first block is not later than the second. -/
def leKeyBool (a b : Block) : Bool :=
  -- True unless the second is strictly earlier than the first.
  !decide (ltKey b a)

/-- The comparison is "no earlier": true exactly when the second block is not
earlier than the first. -/
theorem leKeyBool_iff (a b : Block) : leKeyBool a b = true ↔ ¬ ltKey b a := by
  -- A negated `decide` is the negation of what it decided.
  unfold leKeyBool
  simp

/-- A list of blocks is ascending when no block in it is earlier than one that
comes before it: a list the export may write. -/
def Ascending (l : List Block) : Prop :=
  -- Each block is not earlier than any block before it.
  List.Pairwise (fun a b => leKeyBool a b = true) l

/-- In an ascending list a block that names another sits after it, so the merge
never meets a block before the blocks it names. -/
theorem ascending_emits_named_first {l : List Block} (hsorted : Ascending l)
    {b c : Block} {i j : Nat} (hi : i < l.length) (hj : j < l.length)
    (hb : l[i] = b) (hc : l[j] = c) (h : Names b c) : j < i := by
  -- The key order puts c strictly before b.
  have hlt : ltKey c b := names_lt h
  rcases Nat.lt_trichotomy i j with hij | hij | hij
  · -- i < j: the ascending list says c is not earlier than b, contradicting it.
    exfalso
    have hle := (List.pairwise_iff_getElem.mp hsorted) i j hi hj hij
    rw [leKeyBool_iff] at hle
    rw [hb, hc] at hle
    exact hle hlt
  · -- i = j: the block would name itself.
    exfalso
    subst hij
    rw [hb] at hc
    exact names_irrefl b (hc ▸ h)
  · -- j < i: what was to be shown.
    exact hij

/-! ## 4. The sort the export uses -/

/-- The comparison is transitive: if no key falls from a to b nor from b to c,
none falls from a to c. -/
theorem leKeyBool_trans (a b c : Block) (h1 : leKeyBool a b = true)
    (h2 : leKeyBool b c = true) : leKeyBool a c = true := by
  -- A fall from c to a would have to pass through b, and one of the two
  -- comparisons denies it.
  rw [leKeyBool_iff] at h1 h2 ⊢
  intro hca
  rcases ltKey_total_or b a with g | g | g
  · -- b is before a, which the first comparison denies.
    exact h1 g
  · -- b is a, so c before a is c before b, which the second denies.
    rw [← g] at hca
    exact h2 hca
  · -- a is before b, so c before a puts c before b, which the second denies.
    exact h2 (ltKey_trans hca g)

/-- The comparison decides every pair: one of the two orders holds. -/
theorem leKeyBool_total (a b : Block) : (leKeyBool a b || leKeyBool b a) = true := by
  -- Of the three cases, one comparison is true in each.
  rw [Bool.or_eq_true]
  rcases ltKey_total_or a b with h | h | h
  · -- a earlier: b is not earlier than a, so the first comparison is true.
    left
    rw [leKeyBool_iff]
    exact ltKey_asymm h
  · -- the same block: neither is earlier.
    left
    rw [leKeyBool_iff, h]
    exact ltKey_irrefl b
  · -- b earlier: a is not earlier than b.
    right
    rw [leKeyBool_iff]
    exact ltKey_asymm h

/-- The export's sort: the blocks by key, keeping the walk's order among equals.
-/
def sort (xs : List Block) : List Block :=
  -- A merge sort under the key's comparison.
  xs.mergeSort fun a b => leKeyBool a b

/-- Sorting produces an ascending list: the export's output is one it may write.
-/
theorem sort_ascending (xs : List Block) : Ascending (sort xs) := by
  -- The sort promises each earlier element is not later than a later one, and
  -- the comparison's true is exactly "not earlier".
  unfold sort Ascending
  exact List.sorted_mergeSort (fun a b c => leKeyBool_trans a b c)
    (fun a b => leKeyBool_total a b) xs

/-- Sorting keeps every block: nothing is dropped and nothing is invented. -/
theorem sort_mem (x : Block) (xs : List Block) : x ∈ sort xs ↔ x ∈ xs := by
  -- The sort is a permutation of the blocks.
  unfold sort
  exact (List.mergeSort_perm xs (fun a b => leKeyBool a b)).mem_iff

/-- Sorting a document's blocks is a topological order of its naming edges:
every block that is named sits before the block naming it. -/
theorem sort_is_topological (xs : List Block) {b c : Block}
    (hb : b ∈ xs) (hc : c ∈ xs) (h : Names b c) :
    ∃ (i j : Nat), i < j ∧ (sort xs)[i]? = some c ∧ (sort xs)[j]? = some b := by
  -- Both blocks are in the sorted list, so each sits at a position there.
  obtain ⟨j, hjlt, hjc⟩ := List.mem_iff_getElem.mp ((sort_mem c xs).mpr hc)
  obtain ⟨i, hilt, hib⟩ := List.mem_iff_getElem.mp ((sort_mem b xs).mpr hb)
  -- The sorted list is ascending, so the named block comes first.
  have hji : j < i := ascending_emits_named_first (sort_ascending xs) hilt hjlt
    (by rw [hib]) (by rw [hjc]) h
  refine ⟨j, i, hji, ?_, ?_⟩
  · -- The named block reads back at its position.
    rw [List.getElem?_eq_getElem hjlt, hjc]
  · -- The naming block reads back at its position.
    rw [List.getElem?_eq_getElem hilt, hib]

/-! ## 5. A document's encryption leaves come before its blocks -/

/-- A document segment as the export writes it: its encryption leaves, then its
blocks sorted by key. -/
def emitDocument (encryptions blocks : List Block) : List Block :=
  -- The leaves first, then the sorted blocks.
  encryptions ++ sort blocks

/-- Every encryption leaf of a document is emitted before every one of its
blocks, as the contract writes a document's key blocks ahead of its blocks.
Sorting alone gives less: priority comes first in the key, so a leaf only sorts
before the block naming it, at the leaf's own priority, and a block of a lower
priority still sorts ahead of it. The prefix makes the rule unconditional. -/
theorem encryption_first (encryptions blocks : List Block) {e b : Block}
    (he : e ∈ encryptions) (hb : b ∈ blocks) :
    ∃ (i j : Nat), i < j ∧ (emitDocument encryptions blocks)[i]? = some e
      ∧ (emitDocument encryptions blocks)[j]? = some b := by
  -- A leaf's position is inside the leaves' prefix.
  obtain ⟨i, hilt, hie⟩ := List.mem_iff_getElem.mp he
  -- A block's position is after the whole prefix.
  obtain ⟨j, hjlt, hjb⟩ := List.mem_iff_getElem.mp ((sort_mem b blocks).mpr hb)
  refine ⟨i, encryptions.length + j, by omega, ?_, ?_⟩
  · -- The leaf reads where it was in the prefix.
    unfold emitDocument
    rw [List.getElem?_append_left hilt, List.getElem?_eq_getElem hilt]
    exact congrArg some hie
  · -- The block reads where it was after the prefix, which is inside the list.
    have hlen : encryptions.length + j < (encryptions ++ sort blocks).length := by
      rw [List.length_append]
      omega
    unfold emitDocument
    rw [List.getElem?_append_right (by omega), Nat.add_sub_self_left,
      List.getElem?_eq_getElem hjlt]
    exact congrArg some hjb

end BackupEmissionOrder
