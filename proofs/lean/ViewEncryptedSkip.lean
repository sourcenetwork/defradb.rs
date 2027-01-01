/-
# ViewEncryptedSkip: a view that syncs skips encrypted source documents, so keys never change its output

The story, in plain words. A source document may be encrypted: its composite block, or the
block of one of its fields. A `Materialized` view, the only kind that syncs, skips any source
document whose composite block, or a block of any of its fields, is encrypted, even a field
the view does not read. The skip looks only at whether those blocks are encrypted, which is
written in the blocks themselves, never at which keys the node holds.

Every block the node ever took counts, not only the newest ones. A newer block takes an older
one's place, and a peer without the key can write one in plaintext that leaves the value as it
was: it adds 0 to a counter, or is too old to win. The newest blocks are then all plaintext
while the value is still the decrypted one. So the node marks a document when it takes an
encrypted block of it, and the mark is never taken off.

Why a field the view does not read counts too: a migration of the source collection can copy
an encrypted field into another one. The copy has no block of its own, so nothing about the
field the view reads says its value came from an encrypted block. And a migration belongs to
one node: it is not sent with the collection. So a skip that asked "is there a migration
here?" would leave a document out on one node and keep it on another.

Who acts: two nodes that hold the same source documents (the same blocks) but different
encryption keys, and perhaps different migrations, each computing the view. What can happen:
one node can decrypt a field the other cannot. What must never happen: a value that came from
an encrypted block reaches the output, where peers would read it, or the two nodes disagree on
which documents the view holds.

A `Dagless` or `OnDemand` view never leaves its node, so it skips nothing: it returns what an
ordinary query returns there, the values the node can decrypt included.

The proofs:
- `members_same_docs`: the member set is a function of the documents alone;
- `skip_migration_free`: whether a document is skipped does not depend on the node's migration;
- `member_reads_plain`: every value read from a member came from plaintext blocks only, so
  every node with the same migration reads it the same, whatever keys it holds;
- `output_key_free`: two nodes with the same documents and different keys compute the same
  view input, and so the same output;
- `materialized_key_free`: so a `Materialized` view's output is the same under any keys;
- `local_reads_all`: a view stored any other way reads every document;
- RED witness `red_read_fields_only_leaks`: a skip that looks only at the fields the view
  reads lets a migrated copy of an encrypted value into the output;
- RED witness `red_only_if_migrated_splits_members`: a skip that looks at every field only
  where there is a migration gives two nodes different member sets;
- RED witness `red_materialized_without_skip`: a `Materialized` view that skips nothing gives
  two nodes with different keys different outputs;
- `marked_iff`: the mark says exactly whether an encrypted block was ever taken;
- `mark_stays`: no later block takes the mark off;
- `mark_any_order`: two nodes that took the same blocks in different orders mark alike;
- RED witness `red_newest_blocks_only_leaks`: a skip that looks only at the newest blocks
  lets a document back in after a plaintext block took its encrypted one's place;
- RED witness `red_skip_by_key_splits_members`: skipping only what a node cannot decrypt
  gives two nodes with different keys different member sets.

Rust this stands for:
- `crates/foundation/defra-core/src/block.rs` `Block::is_encrypted`: whether a block is
  encrypted, the only thing the skip reads;
- `crates/database/db/src/block/heads/document.rs` `mark_encrypted`, `is_marked_encrypted`: the
  mark (`mark`), a name in the document's head set that is only ever superseded ahead, so no
  head set operation removes it. `crates/database/db/src/block/builder` sets it with a local
  encrypted block, `crates/database/db/src/merge/merge_handler/composite_heads.rs`
  `update_heads` with a received one, and `merge_field_in_txn_merge`'s callers with one that
  merges before its composite;
- `crates/database/db/src/view/member_heads.rs` `StoreHeads::read`: a Single view's build
  answers `Encrypted` when the document is marked, and reads none of its blocks;
  `crates/database/views/src/single/sources.rs` `source_groups` then leaves the document
  out, before membership and before the leaf hash (`ViewMemberLeaf.lean`);
- `crates/database/db/src/view/output.rs` `DB::build_output`: only a build that writes view
  blocks takes that path; one that writes plain rows runs the query as it is;
- planned (#5100): the same skip in the source read of a `Materialized` view of any other scope.
-/
namespace ViewEncryptedSkip

-- A source document, as its blocks and this node's migration show it. `F` names fields, `V` is
-- a value.
structure Doc (F V : Type) where
  -- The document's ID.
  id : Nat
  -- Whether a composite block of it is, or ever was, encrypted.
  composite : Bool
  -- The fields that have blocks.
  fields : List F
  -- Whether a block of a field is, or ever was, encrypted.
  enc : F → Bool
  -- The fields whose blocks a field's value came from: itself, or what a migration copied.
  origins : F → List F
  -- A value only ever comes from fields that have blocks.
  known : ∀ f, ∀ g ∈ origins f, g ∈ fields
  -- A field's value, as a node that can read it reads it.
  value : F → V

-- A node's keys: whether it holds the key for a document's field.
abbrev Keys (F : Type) := Nat → F → Bool

-- Any field names, any values.
variable {F V : Type}

-- What a node reads from a field: the value when every block it came from is plaintext or the
-- node holds its key, nothing otherwise.
def readAt (k : Keys F) (d : Doc F V) (f : F) : Option V :=
  -- One origin encrypted and no key for it: nothing.
  if (d.origins f).any (fun g => d.enc g && !k d.id g) then none else some (d.value f)

-- The skip: the composite block is encrypted, or a block of any field is.
def skipped (d : Doc F V) : Bool :=
  -- Either one is enough. What the view reads does not enter into it.
  d.composite || d.fields.any (fun f => d.enc f)

-- The view's members: the documents not skipped.
def members (docs : List (Doc F V)) : List (Doc F V) :=
  -- Keep every document the skip lets through.
  docs.filter (fun d => !skipped d)

-- What a node feeds the view for one member: each read field as it reads it.
def inputAt (k : Keys F) (reads : List F) (d : Doc F V) : List (F × Option V) :=
  -- Each read field, paired with what the node reads.
  reads.map (fun f => (f, readAt k d f))

-- A node's view output: any function of its members' IDs and what it reads from them.
def outputAt {Out : Type} (q : List (Nat × List (F × Option V)) → Out) (k : Keys F) (reads : List F)
    (docs : List (Doc F V)) : Out :=
  -- The query and lens, over the members.
  q ((members docs).map (fun d => (d.id, inputAt k reads d)))

-- Two nodes holding the same documents compute the same member set: it reads no key.
theorem members_same_docs (docs docs' : List (Doc F V)) (h : docs = docs') :
    members docs = members docs' := by
  -- The same documents, the same filter.
  rw [h]

-- Two nodes with the same blocks of a document skip it alike, whatever their migrations make of
-- its values.
theorem skip_migration_free (d d' : Doc F V) (hc : d.composite = d'.composite)
    (hf : d.fields = d'.fields) (he : d.enc = d'.enc) : skipped d = skipped d' := by
  -- The skip reads those three things and nothing else.
  simp [skipped, hc, hf, he]

-- Every value read from a member came from plaintext blocks, so every node reads it, keys or not.
theorem member_reads_plain (k : Keys F) (docs : List (Doc F V)) (d : Doc F V)
    (hd : d ∈ members docs) (f : F) : readAt k d f = some (d.value f) := by
  -- A member passed the skip.
  have hs := (List.mem_filter.1 hd).2
  -- So no field that has a block is encrypted.
  have plain : ∀ g ∈ d.fields, d.enc g = false := by
    -- Take one.
    intro g hg
    -- Whether it is.
    cases he : d.enc g
    -- It is not.
    · rfl
    -- It is: then the skip would have caught the document.
    · simp [skipped] at hs; exact absurd he (by simp [hs.2 g hg])
  -- So no origin of this value is encrypted either.
  have none_enc : (d.origins f).any (fun g => d.enc g && !k d.id g) = false := by
    -- Look at each origin.
    rw [List.any_eq_false]
    -- Take one.
    intro g hg
    -- It has a block, and that block is plaintext.
    simp [plain g (d.known f g hg)]
  -- A value from plaintext blocks reads as itself.
  simp [readAt, none_enc]

-- Two nodes with the same documents and different keys compute the same output.
theorem output_key_free {Out : Type} (q : List (Nat × List (F × Option V)) → Out) (k k' : Keys F)
    (reads : List F) (docs : List (Doc F V)) : outputAt q k reads docs = outputAt q k' reads docs := by
  -- The same members, each fed the same read values.
  unfold outputAt
  -- Member by member.
  congr 1
  -- The two maps agree on every member.
  apply List.map_congr_left
  -- Take a member.
  intro d hd
  -- Its read fields read the same on both nodes.
  simp only [inputAt, Prod.mk.injEq, true_and]
  -- Field by field.
  apply List.map_congr_left
  -- Both read the plaintext value.
  intro f _
  -- On each node.
  rw [member_reads_plain k docs d hd f, member_reads_plain k' docs d hd f]

/-! ## Once encrypted, always skipped -/

-- One block of a document as a node takes it.
structure Taken where
  -- Its name.
  block : Nat
  -- Whether it is encrypted.
  encrypted : Bool
  -- The blocks whose place it takes.
  over : List Nat

-- The document's mark after a node took `blocks`: set by an encrypted one, never cleared.
def mark (blocks : List Taken) : Bool :=
  -- Block by block: what the mark was, or this block is encrypted.
  blocks.foldl (fun marked b => marked || b.encrypted) false

-- Folding from either start: the start, or any encrypted block.
theorem mark_from (start : Bool) (blocks : List Taken) :
    blocks.foldl (fun marked b => marked || b.encrypted) start
      = (start || blocks.any (·.encrypted)) := by
  -- Block by block.
  induction blocks generalizing start with
  -- No block: the start.
  | nil => simp
  -- One more block: it is folded into the start.
  | cons b rest ih => simp [ih, Bool.or_assoc]

-- The mark says exactly whether an encrypted block was ever taken.
theorem marked_iff (blocks : List Taken) : mark blocks = blocks.any (·.encrypted) := by
  -- The fold, from an unmarked document.
  simp [mark, mark_from]

-- Once a document is marked, no later block takes the mark off.
theorem mark_stays (before after : List Taken) (h : mark before = true) :
    mark (before ++ after) = true := by
  -- An encrypted block among the first is among all.
  rw [marked_iff] at h ⊢
  -- So the longer list has one too.
  simp [List.any_append, h]

-- Two nodes that took the same blocks in different orders mark the document alike.
theorem mark_any_order (here there : List Taken) (h : here.Perm there) :
    mark here = mark there := by
  -- Both marks are "any of them is encrypted".
  rw [marked_iff, marked_iff]
  -- True on one side exactly when true on the other.
  rw [Bool.eq_iff_iff, List.any_eq_true, List.any_eq_true]
  -- The same blocks are in both lists, whatever the order.
  simp [h.mem_iff]

-- RED: the newest blocks: those no other block took the place of.
def newest (blocks : List Taken) : List Taken :=
  -- Keep a block when no block names it.
  blocks.filter (fun b => !blocks.any (fun c => c.over.contains b.block))

-- An encrypted block, and a plaintext one a peer without the key put in its place.
def overwritten : List Taken :=
  -- The second names the first.
  [⟨1, true, []⟩, ⟨2, false, [1]⟩]

-- RED: a skip that looks only at the newest blocks sees plaintext and lets the document back
-- into the view, whose value the node decrypted from the first block. The mark is still set.
theorem red_newest_blocks_only_leaks :
    (newest overwritten).any (·.encrypted) = false ∧ mark overwritten = true := by
  -- Compute both.
  decide

/-! ## Which views skip -/

-- How a node stores a view.
inductive Storage where
  -- Plain rows, for this node only.
  | dagless
  -- Nothing: each query runs live, on this node only.
  | onDemand
  -- View blocks, which sync.
  | materialized

-- The documents a view reads, by its storage: only the one that syncs skips any.
def evaluated (s : Storage) (docs : List (Doc F V)) : List (Doc F V) :=
  -- Look at the storage.
  match s with
  -- It syncs: the members only.
  | .materialized => members docs
  -- It stays on this node: every document.
  | _ => docs

-- What a view stored as `s` outputs on a node with the keys `k`.
def viewOutput {Out : Type} (q : List (Nat × List (F × Option V)) → Out) (s : Storage)
    (k : Keys F) (reads : List F) (docs : List (Doc F V)) : Out :=
  -- The query and lens, over the documents it reads.
  q ((evaluated s docs).map (fun d => (d.id, inputAt k reads d)))

-- A `Materialized` view outputs the same on two nodes with the same documents, whatever their keys.
theorem materialized_key_free {Out : Type} (q : List (Nat × List (F × Option V)) → Out)
    (k k' : Keys F) (reads : List F) (docs : List (Doc F V)) :
    viewOutput q .materialized k reads docs = viewOutput q .materialized k' reads docs :=
  -- It reads the members only, and their output is free of keys.
  output_key_free q k k' reads docs

-- A view that never leaves its node leaves no document out.
theorem local_reads_all (s : Storage) (h : s ≠ .materialized) (docs : List (Doc F V)) :
    evaluated s docs = docs := by
  -- Case by case: the two local storages read every document, the third is ruled out.
  cases s <;> simp_all [evaluated]

/-! ## RED: looking only at the fields the view reads -/

-- A document whose field 0 is encrypted, and whose field 1 a migration copied from field 0, so
-- field 1 has no block of its own.
def migrated : Doc Nat Nat :=
  -- One block, field 0's, encrypted; every value comes from it.
  ⟨1, false, [0], fun f => f == 0, fun _ => [0], fun _ _ h => h, fun _ => 7⟩

-- RED: the skip that looks at the composite and the read fields only.
def skippedByReads (reads : List Nat) (d : Doc Nat Nat) : Bool :=
  -- A read field with no block of its own looks plaintext.
  d.composite || reads.any (fun f => d.enc f)

-- RED: a view over field 1 keeps the document, and a node with the key puts the decrypted value
-- in its output, which peers without the key would receive. The real skip leaves it out.
theorem red_read_fields_only_leaks :
    skippedByReads [1] migrated = false ∧ readAt (fun _ _ => true) migrated 1 = some 7 ∧
      readAt (fun _ _ => false) migrated 1 = none ∧ skipped migrated = true := by
  -- Compute all four.
  decide

/-! ## RED: looking at every field only where there is a migration -/

-- RED: the skip that looks at every field on a node with a migration, and at the read fields on
-- one without.
def skippedIfMigrated (here : Bool) (reads : List Nat) (d : Doc Nat Nat) : Bool :=
  -- The node's own migration decides which fields count.
  if here then skipped d else skippedByReads reads d

-- RED: a view over field 1 leaves the same document out on the node with a migration and keeps
-- it on the node without one, so the two disagree on which documents the view holds.
theorem red_only_if_migrated_splits_members :
    skippedIfMigrated true [1] migrated = true ∧ skippedIfMigrated false [1] migrated = false := by
  -- Compute both.
  decide

/-! ## RED: skipping only what the node cannot decrypt -/

-- RED: a skip that keeps every document whose read fields this node can decrypt.
def membersByKey (k : Keys F) (reads : List F) (docs : List (Doc F V)) : List (Doc F V) :=
  -- Keep a document when every read field reads as something.
  docs.filter (fun d => reads.all (fun f => (readAt k d f).isSome))

-- One document whose field 0 is encrypted.
def encDoc : Doc Nat Nat :=
  -- Every value comes from field 0's block.
  ⟨1, false, [0], fun _ => true, fun _ => [0], fun _ _ h => h, fun _ => 7⟩

-- RED: a node holding the key keeps the document and a node without it drops it, so the two
-- compute different member sets from the same documents.
theorem red_skip_by_key_splits_members :
    (membersByKey (fun _ _ => true) [0] [encDoc]).length = 1 ∧
      (membersByKey (fun _ _ => false) [0] [encDoc]).length = 0 := by
  -- Compute both.
  decide

/-! ## RED: a view that syncs and skips nothing -/

-- RED: a `Materialized` view that read every document would output the decrypted value on a node
-- with the key and nothing on one without it, so the two would write different blocks and the
-- first would send the value to peers.
theorem red_materialized_without_skip :
    ([encDoc].map (fun d => inputAt (fun _ _ => true) [0] d)) ≠
      ([encDoc].map (fun d => inputAt (fun _ _ => false) [0] d)) := by
  -- Compute both.
  simp [encDoc, inputAt, readAt]

end ViewEncryptedSkip
