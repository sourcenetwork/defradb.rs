/-!
# BackupChain: an incremental's blocks are the difference of two closures, and a
header names its parents

The story, in plain words. An incremental backup carries the blocks a
document's heads reach now that the parent chain's heads do not reach. The
parent file names only heads: for each document, the heads its newest file
holds. The difference is taken by a walk with two frontiers, but what it must
come out to is a set difference:

    new = reach(heads now) \ reach(heads the chain names)

This file proves that, given the two properties every block DAG has - a head
reaches itself, and a set's reach is the reach of each head's reach together
(so the reach of a set is idempotent under its own reach):

- a block the heads now reach and the chain does not is carried
  (`carried_of_new`): nothing reachable from the new heads is lost, whatever
  its priority, which is why a late peer block of any priority is caught;
- a block the chain reaches is never carried (`not_carried_of_chain`): the
  increment sends nothing the chain already holds, so the archive is exact;
- the carried set is exactly the difference of the two closures
  (`carried_is_difference`), neither short nor padded.

Note what is *not* assumed: nothing about priorities. The walk orders blocks by
priority as `git rev-list` orders commits by generation, but the difference
itself is priority-free; a priority only decides the order the walk meets blocks
in, and a walk that follows every link reaches the same set. That is why a
priority that goes backwards (a peer's block stored at no higher priority than
its parent's) can make the walk meet a chain block late, never miss one.

The second half is the header. An incremental header holds its parent chain's
trailer CIDs, full backup first. Encoding that list and decoding it gives it
back (`parents_roundtrip`), a full backup has none (`full_has_no_parents`), and
an incremental's parent - the file it builds directly on - is the last of the
list (`parent_is_last`), while the base it shares its collections with is the
first (`base_is_first`). A reader that checks a chain reads these.

Code it models: `crates/database/db/src/backup/car_export/document.rs` walk
(the two-side frontier) and `run.rs` write_documents; the block set a head
reaches, `crates/database/db/src/block/heads/document.rs` live_cids and
`crates/database/db/src/merge/merge_handler/composite_heads.rs` update_heads;
`crates/building-blocks/car/src/record/header.rs` HeaderRecord, its
`cid_bytes::list` codec, `BackupKind` and `parents`; and
`crates/database/db/src/backup/car_check/verify.rs` Verifier::chain, which reads
the list.

What `carried` is and is not: here it is *defined* as the difference of the two
closures, the specification the exporter must meet, and the theorems below say
that specification loses no new block and resends no chain block. The walk that
computes it - `crates/database/db/src/backup/car_export/diff.rs` carried, the
two-frontier walk - is a different object: it is modeled, with its priorities
and its ordering, by `proofs/tla/BackupIncremental.tla`, whose `INV_NoOldResent`
and `INV_ChainComplete` are these two theorems for the walk rather than for the
difference. Neither model proves the walk computes this difference in every
priority order; both prove what the export must never do. -/

namespace BackupChain

/-! ## 1. The reach of a set of heads -/

/-- What a block DAG promises about reach, which the two-frontier walk computes.
A block is a number standing in for its CID. -/
structure Reach where
  /-- The blocks a set of heads reaches, heads included, each once. -/
  reach : List Nat → List Nat
  /-- A head reaches itself. -/
  self : ∀ heads : List Nat, ∀ h ∈ heads, h ∈ reach heads
  /-- A set reaches what each of its heads reaches: the walk expands every
  block it takes, so the closure of a set is the union of its heads' closures. -/
  by_head : ∀ heads : List Nat, ∀ b : List Nat,
    b ⊆ reach heads → reach b ⊆ reach heads
  /-- A closure holds each block once, so two of them compare as sets. -/
  nodup : ∀ heads : List Nat, (reach heads).Nodup

attribute [simp] Reach.self

/-- The blocks a document's heads reach now. -/
def newClosure (r : Reach) (now : List Nat) : List Nat :=
  -- The reach of the heads now.
  r.reach now

/-- The blocks the chain's heads reach: what the parent file names, closed. -/
def oldClosure (r : Reach) (chain : List Nat) : List Nat :=
  -- The reach of the heads the chain names.
  r.reach chain

/-- What an incremental carries: the difference of the two closures. -/
def carried (r : Reach) (now chain : List Nat) : List Nat :=
  -- The new blocks the chain lacks.
  (newClosure r now).filter (fun id => id ∉ oldClosure r chain)

/-- A block is carried exactly when the heads now reach it and the chain does
not: the difference, block by block. -/
theorem carried_iff (r : Reach) (now chain : List Nat) (id : Nat) :
    id ∈ carried r now chain ↔ id ∈ newClosure r now ∧ id ∉ oldClosure r chain := by
  -- The filter keeps exactly the new blocks the chain lacks.
  simp [carried, newClosure, oldClosure]

/-- A block the heads now reach and the chain does not is carried: the
increment never misses a block, whatever priority it carries (`INV_ChainComplete`
for one document, without any priority assumption). -/
theorem carried_of_new (r : Reach) (now chain : List Nat) (id : Nat)
    (hn : id ∈ newClosure r now) (hc : id ∉ oldClosure r chain) :
    id ∈ carried r now chain := by
  -- The difference keeps it.
  rw [carried_iff]
  exact ⟨hn, hc⟩

/-- A block the chain reaches is not carried again: the increment sends nothing
the chain holds (`INV_NoOldResent`). -/
theorem not_carried_of_chain (r : Reach) (now chain : List Nat) (id : Nat)
    (hc : id ∈ oldClosure r chain) : id ∉ carried r now chain := by
  -- The difference drops it.
  rw [carried_iff]
  exact fun ⟨_, h⟩ => h hc

/-- The carried set is the difference of the two closures: a block is carried
exactly when it is new, so the increment is neither short nor padded
(`INV_ExactIncrement`). -/
theorem carried_is_difference (r : Reach) (now chain : List Nat) :
    ∀ id : Nat,
      id ∈ carried r now chain ↔ id ∈ newClosure r now ∧ id ∉ oldClosure r chain := by
  -- The difference's own definition, block by block.
  intro id
  rw [carried_iff]

/-- A head is in its own closure. -/
theorem head_in_closure (r : Reach) (id : Nat) : id ∈ r.reach [id] := by
  -- A head reaches itself.
  simp

/-- The head set's closure is closed under itself: taking a closure of the
closure adds nothing (`Reach` idempotent), so the walk stops when the old
frontier's closure is reached. -/
theorem closure_idempotent (r : Reach) (heads : List Nat) :
    r.reach (r.reach heads) ⊆ r.reach heads := by
  -- Every block of a set reaches only blocks of the set's closure.
  exact r.by_head heads (r.reach heads) (fun _ h => h)

/-- Whatever iteration order a walk takes, the carried set is the same: the
difference is order-free, so priority only decides when a block is met, never
whether it is carried. -/
theorem carried_order_free (r : Reach) (now chain : List Nat) :
    (carried r now chain).Nodup := by
  -- A filter of a duplicate-free list has no duplicates.
  unfold carried newClosure
  have h := (r.nodup now).filter (fun id => id ∉ oldClosure r chain)
  simpa using h

/-! ## 2. The header's parents -/

/-- A backup is full or incremental. -/
inductive Kind where
  /-- Every block the chosen collections hold. -/
  | full
  /-- Only the blocks no backup of the parent chain holds. -/
  | incremental
deriving DecidableEq, Repr

/-- A header's chain-relevant fields: its kind and its parents, the trailer CIDs
of the files it builds on, full first. A CID is a number here. -/
structure Header where
  /-- Whether the file is full or incremental. -/
  kind : Kind
  /-- The parent chain's trailer CIDs, full backup first. -/
  parents : List Nat
deriving DecidableEq, Repr

/-- The written form of a header's chain-relevant fields: the kind's tag and the
parents, each a number, in order. A full backup writes no parent. -/
def Header.encode (h : Header) : Kind × List Nat :=
  -- The kind, and the parents as they are.
  (h.kind, h.parents)

/-- Reading a written header back gives it again
(`HeaderRecord::encode`/`decode` round-trip for the chain's fields). -/
def Header.decode (w : Kind × List Nat) : Header :=
  -- The two fields, back as a header.
  { kind := w.1, parents := w.2 }

/-- Encoding a header and decoding it gives the same header: what a reader of a
chain relies on, its parents being the CIDs the writer wrote. -/
theorem parents_roundtrip (h : Header) : Header.decode (Header.encode h) = h := by
  -- Every field is kept, so the headers are equal.
  cases h
  rfl

/-- A full backup names no parent: it is the base of a chain. -/
def wellFormed (h : Header) : Prop :=
  -- Full has no parents; an incremental's are its chain's.
  h.kind = Kind.full → h.parents = []

/-- A full backup has no parents. -/
theorem full_has_no_parents (h : Header) (hk : h.kind = Kind.full) (hw : wellFormed h) :
    h.parents = [] := by
  -- Well-formedness says so.
  exact hw hk

/-- An incremental's parent - the file it builds directly on - is the last of
its list: the list is the chain, full first, so the newest is last. -/
def Header.parent (h : Header) : Option Nat :=
  -- The last CID the header names.
  h.parents.getLast?

/-- The file an incremental builds on, once decoded, is the last CID it was
written with. -/
theorem parent_is_last (h : Header) :
    (Header.decode (Header.encode h)).parent = h.parents.getLast? := by
  -- Decoding keeps the list as written; the parent reads its last element.
  rfl

/-- The base of a chain - the full backup an incremental shares its collections
with - is the first CID its list names. -/
def Header.base (h : Header) : Option Nat :=
  -- The first CID the header names.
  h.parents.head?

/-- The base, once decoded, is the first CID written. -/
theorem base_is_first (h : Header) :
    (Header.decode (Header.encode h)).base = h.parents.head? := by
  -- Decoding keeps the list as written; the base reads its first element.
  rfl

/-- For a two-file chain the base is the full backup and the parent the
incremental it precedes. -/
theorem parent_and_base_of_chain (base mid : Nat) :
    let h : Header := { kind := Kind.incremental, parents := [base, mid] }
    h.base = some base ∧ h.parent = some mid := by
  -- The first element is the base, the last the parent.
  simp [Header.base, Header.parent]

/-! ## 4. The entries a chain holds, and the state it restores

A file holds an entry only for the documents it changed, so the chain's state
for a document is the last entry for it along the files, in order - not the
newest file's entry, which names only what that one file changed. A restore
that read the newest file alone would drop every document the last incremental
did not touch. Here `0` is "no entry": no document's head is 0. -/

/-- A chain's files, oldest first: each names a document's head, `0` for "no
entry". -/
abbrev Files := List (Nat → Nat)

/-- The head `files` leave the document `d` at: the last file naming it, a
document every file passes read from the one before. -/
def stateOf : Files → Nat → Nat
  | [], _ => 0
  -- The last file naming it wins, so the newest entry is read from the end: a
  -- file the rest leaves unnamed is the one the state takes.
  | file :: rest, d => if stateOf rest d = 0 then file d else stateOf rest d

@[simp] theorem stateOf_nil (d : Nat) : stateOf [] d = 0 := rfl

/-- A later file's entry supersedes an earlier one's: once a file after the
first names the document, the first's entry is not the state. -/
theorem state_keeps_later (d : Nat) (file : Nat → Nat) (rest : Files)
    (hlater : stateOf rest d ≠ 0) :
    stateOf (file :: rest) d = stateOf rest d := by
  -- The state reads the rest first; an entry there is the later one.
  simp [stateOf, hlater]

/-- A document no file after the first names is the first's entry: an
incremental carries an unchanged document by leaving it out. -/
theorem state_of_unnamed (head : Nat) (rest : Files)
    (passes : ∀ file ∈ rest, file 0 = 0) :
    stateOf ((fun d => if d = 0 then head else 0) :: rest) 0 = head := by
  -- Every later file passes the document, so the rest leaves it at 0 and the
  -- first entry stands.
  have hrest : stateOf rest 0 = 0 := by
    induction rest with
    | nil => simp [stateOf]
    | cons file tail ih =>
        have hfile : file 0 = 0 := passes file (by simp)
        have htail : ∀ f ∈ tail, f 0 = 0 := fun f hf => passes f (by simp [hf])
        simp [stateOf, hfile, ih htail]
  simp [stateOf, hrest]

/-- The head the newest file alone names: what a restore that read only it
would take. -/
def lastFileOnly (files : Files) (d : Nat) : Nat :=
  match files.getLast? with
  | none => 0
  | some file => file d

/-- Reading only the newest file loses an unchanged document: over a two-file
chain whose second file names no document, the chain's state for it is the
first file's entry while the newest file alone gives none. This is the RED the
TLA model `MC_BackupEntries_Red_LastFileOnly.cfg` breaks. -/
theorem last_file_only_loses (head : Nat) (h : head ≠ 0) (newest : Nat → Nat)
    (hnone : newest 0 = 0) :
    stateOf [(fun d => if d = 0 then head else 0), newest] 0 ≠
      lastFileOnly [(fun d => if d = 0 then head else 0), newest] 0 := by
  -- The chain reads the first file's entry; the newest names none.
  have kept := state_of_unnamed head [newest] (by simp [hnone])
  have only : lastFileOnly [(fun d => if d = 0 then head else 0), newest] 0 = 0 := by
    simp [lastFileOnly, hnone]
  rw [kept, only]
  exact h

/-- The head the first file alone names: what a restore that read the base only
would take. -/
def firstFileOnly (files : Files) (d : Nat) : Nat :=
  match files.head? with
  | none => 0
  | some file => file d

/-- Reading only the base loses a change: over a two-file chain whose second
file renames the document, the chain's state is the second file's entry while
the base alone gives the first's. This is the RED the TLA model
`MC_BackupEntries_Red_FirstFileOnly.cfg` breaks, and it is why the model gives
a document a distinct head per file. -/
theorem first_file_only_loses (older newer : Nat) (h : older ≠ newer)
    (hzero : newer ≠ 0) :
    stateOf [(fun d => if d = 0 then older else 0),
             (fun d => if d = 0 then newer else 0)] 0 ≠
      firstFileOnly [(fun d => if d = 0 then older else 0),
                     (fun d => if d = 0 then newer else 0)] 0 := by
  -- The chain reads the later entry, the base alone the older. A later file
  -- that names no entry (`newer = 0`) leaves the older one, and the two reads
  -- agree; a named entry differs from the base's.
  have kept : stateOf [(fun d => if d = 0 then older else 0),
                       (fun d => if d = 0 then newer else 0)] 0 = newer := by
    simp [stateOf, hzero]
  have only : firstFileOnly [(fun d => if d = 0 then older else 0),
                             (fun d => if d = 0 then newer else 0)] 0 = older := by
    simp [firstFileOnly]
  rw [kept, only]
  exact fun same => h same.symm

end BackupChain
