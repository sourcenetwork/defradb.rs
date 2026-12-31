/-
# ViewEncryptedSkip: a view that syncs skips encrypted source documents, so keys never change its output

The story, in plain words. A source document may be encrypted: its composite block, or the
block of one of its fields. A `Materialized` view, the only kind that syncs, skips any source
document whose composite block, or a block of a field the view reads, is encrypted. The skip looks only at whether those blocks are
encrypted, which is written in the blocks themselves, never at which keys the node holds.

Who acts: two nodes that hold the same source documents (the same blocks) but different
encryption keys, each computing the view. What can happen: one node can decrypt a field the
other cannot. What must never happen: the two nodes compute different member sets or
different outputs, because one fed the view a decrypted value and the other did not. That
would give two heads with the same inputs and different items, and a view over encrypted
values could leak plaintext into a synced view item.

A `Dagless` or `OnDemand` view never leaves its node, so it skips nothing: it returns what an
ordinary query returns there, the values the node can decrypt included.

The proofs:
- `members_same_docs`: the member set is a function of the documents alone;
- `member_reads_plain`: every read field of a member is plaintext, so every node reads it the
  same, whatever keys it holds;
- `output_key_free`: two nodes with the same documents and different keys compute the same
  view input, and so the same output;
- `materialized_key_free`: so a `Materialized` view's output is the same under any keys;
- `local_reads_all`: a view stored any other way reads every document;
- RED witness `red_materialized_without_skip`: a `Materialized` view that skips nothing gives
  two nodes with different keys different outputs;
- RED witness `red_skip_by_key_splits_members`: skipping only what a node cannot decrypt
  gives two nodes with different keys different member sets.

Rust this stands for:
- `crates/foundation/defra-core/src/block.rs` `Block::is_encrypted`: whether a block is
  encrypted, the only thing the skip reads;
- `crates/database/db/src/view/member_heads.rs` `StoreHeads::read`: a Single view's build
  reads the composite's and each read field's head blocks and answers `Encrypted` when any
  is; `crates/database/views/src/single/sources.rs` `source_groups` then leaves the document
  out, before membership and before the leaf hash (`ViewMemberLeaf.lean`);
- `crates/database/db/src/view/output.rs` `DB::build_output`: only a build that writes view
  blocks takes that path; one that writes plain rows runs the query as it is;
- planned (#5100): the same skip in the source read of a `Materialized` view of any other scope.
-/
namespace ViewEncryptedSkip

-- A source document, as its blocks show it. `F` names fields, `V` is a value.
structure Doc (F V : Type) where
  -- The document's ID.
  id : Nat
  -- Whether its composite block is encrypted.
  composite : Bool
  -- Whether a field's block is encrypted.
  enc : F → Bool
  -- A field's value, as a node that can read it reads it.
  value : F → V

-- A node's keys: whether it holds the key for a document's field.
abbrev Keys (F : Type) := Nat → F → Bool

-- Any field names, any values.
variable {F V : Type}

-- What a node reads from a field: the value when the field is plaintext or the node holds the
-- key, nothing otherwise.
def readAt (k : Keys F) (d : Doc F V) (f : F) : Option V :=
  -- Encrypted and no key: nothing.
  if d.enc f && !k d.id f then none else some (d.value f)

-- The skip: the composite block is encrypted, or a block of a field the view reads is.
def skipped (reads : List F) (d : Doc F V) : Bool :=
  -- Either one is enough.
  d.composite || reads.any (fun f => d.enc f)

-- The view's members: the documents not skipped.
def members (reads : List F) (docs : List (Doc F V)) : List (Doc F V) :=
  -- Keep every document the skip lets through.
  docs.filter (fun d => !skipped reads d)

-- What a node feeds the view for one member: each read field as it reads it.
def inputAt (k : Keys F) (reads : List F) (d : Doc F V) : List (F × Option V) :=
  -- Each read field, paired with what the node reads.
  reads.map (fun f => (f, readAt k d f))

-- A node's view output: any function of its members' IDs and what it reads from them.
def outputAt {Out : Type} (q : List (Nat × List (F × Option V)) → Out) (k : Keys F) (reads : List F)
    (docs : List (Doc F V)) : Out :=
  -- The query and lens, over the members.
  q ((members reads docs).map (fun d => (d.id, inputAt k reads d)))

-- Two nodes holding the same documents compute the same member set: it reads no key.
theorem members_same_docs (reads : List F) (docs docs' : List (Doc F V)) (h : docs = docs') :
    members reads docs = members reads docs' := by
  -- The same documents, the same filter.
  rw [h]

-- Every read field of a member is plaintext, so every node reads its value, keys or not.
theorem member_reads_plain (k : Keys F) (reads : List F) (docs : List (Doc F V)) (d : Doc F V)
    (hd : d ∈ members reads docs) : ∀ f ∈ reads, readAt k d f = some (d.value f) := by
  -- A member passed the skip.
  have hs := (List.mem_filter.1 hd).2
  -- So no read field is encrypted.
  intro f hf
  -- This one is not.
  have hf' : d.enc f = false := by
    -- Whether it is.
    cases he : d.enc f
    -- It is not.
    · rfl
    -- It is: then the skip would have caught the document.
    · simp [skipped, List.any_eq_true] at hs; exact absurd he (by simp [hs.2 f hf])
  -- A plaintext field reads as its value.
  simp [readAt, hf']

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
  intro f hf
  -- On each node.
  rw [member_reads_plain k reads docs d hd f hf, member_reads_plain k' reads docs d hd f hf]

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
def evaluated (s : Storage) (reads : List F) (docs : List (Doc F V)) : List (Doc F V) :=
  -- Look at the storage.
  match s with
  -- It syncs: the members only.
  | .materialized => members reads docs
  -- It stays on this node: every document.
  | _ => docs

-- What a view stored as `s` outputs on a node with the keys `k`.
def viewOutput {Out : Type} (q : List (Nat × List (F × Option V)) → Out) (s : Storage)
    (k : Keys F) (reads : List F) (docs : List (Doc F V)) : Out :=
  -- The query and lens, over the documents it reads.
  q ((evaluated s reads docs).map (fun d => (d.id, inputAt k reads d)))

-- A `Materialized` view outputs the same on two nodes with the same documents, whatever their keys.
theorem materialized_key_free {Out : Type} (q : List (Nat × List (F × Option V)) → Out)
    (k k' : Keys F) (reads : List F) (docs : List (Doc F V)) :
    viewOutput q .materialized k reads docs = viewOutput q .materialized k' reads docs :=
  -- It reads the members only, and their output is free of keys.
  output_key_free q k k' reads docs

-- A view that never leaves its node leaves no document out.
theorem local_reads_all (s : Storage) (h : s ≠ .materialized) (reads : List F)
    (docs : List (Doc F V)) : evaluated s reads docs = docs := by
  -- Case by case: the two local storages read every document, the third is ruled out.
  cases s <;> simp_all [evaluated]

/-! ## RED: skipping only what the node cannot decrypt -/

-- RED: a skip that keeps every document whose read fields this node can decrypt.
def membersByKey (k : Keys F) (reads : List F) (docs : List (Doc F V)) : List (Doc F V) :=
  -- Keep a document when every read field reads as something.
  docs.filter (fun d => reads.all (fun f => (readAt k d f).isSome))

-- One document whose field 0 is encrypted.
def encDoc : Doc Nat Nat := ⟨1, false, fun _ => true, fun _ => 7⟩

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
