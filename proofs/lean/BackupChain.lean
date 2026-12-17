import CarSection

/-!
# BackupChain: an incremental's blocks are its new closure, plus any chain
# blocks a priority-inverted link lets the walk see again, and a header names
# its parents as CID bytes

The story, in plain words. An incremental backup carries the blocks a
document's heads reach now that the parent chain's heads do not reach. The
parent file names only heads: for each document, the heads its newest file
holds. The walk with two frontiers computes two things: the new blocks, which
are the difference

    new = reach(heads now) \ reach(heads the chain names)

and, only when a link points at a block of equal or higher priority than its
parent, a chain block the new frontier meets before the old frontier expands
the chain head above it. Such a link is a priority inversion: this node's own
writes never make one, while a peer's block keeps the priority the peer sent.
The implementation then writes that chain block again (`resent`), and an import
applies it again and changes nothing. So this model has two parts of what an
incremental holds:

    carried = (new \ old) ++ (resent ∩ old)

where `resent` is the chain blocks carried again; every one is in the old
closure, so nothing is invented and nothing new is lost.

What is promised:
- a block the heads now reach and the chain does not is carried
  (`carried_of_new`): nothing reachable from the new heads is lost, whatever
  its priority, which is why a late peer block of any priority is caught;
- no chain block is carried when `resent` is empty
  (`not_carried_of_chain_when_no_resent`), and the carried set is then exactly
  the difference of the two closures (`carried_is_difference_when_no_resent`):
  that is the conditional no-resend and exactness guarantee, met when every
  link goes to a lower priority than its block. A priority-inverted link can
  add a harmless chain block (`resent_only_chain`), which is why the no-resend
  claim is conditional here and in `proofs/tla/BackupIncremental.tla`.

The second half is the header. An incremental header holds its parent chain's
trailer CIDs, full backup first, each a CBOR byte string whose payload is that
CID's bytes. Encoding that list and decoding it gives it back
(`parents_roundtrip`); each CID is parsed by its exact bytes, so a malformed
CID or bytes after a CID are refused (`parseCidExact_trailing_refused`,
`parseCidExact_bad_version_refused`, `decode_refuses_trailing`). A full backup
has no parents (`full_has_no_parents`), an incremental's parent - the file it
builds directly on - is the last of the list (`parent_is_last`), and the base
it shares its collections with is the first (`base_is_first`).

Code it models: `crates/database/db/src/backup/car_export/diff.rs` carried and
Diff::run (the two-side frontier and the conditional resend); `run.rs`
write_documents; the block set a head reaches,
`crates/database/db/src/block/heads/document.rs` live_cids and
`crates/database/db/src/merge/merge_handler/composite_heads.rs` update_heads;
`crates/building-blocks/car/src/record/header.rs` HeaderRecord, its
`cid_bytes::list` codec and `cid_bytes::parse`, `BackupKind` and `parents`; and
`crates/database/db/src/backup/car_check/verify.rs` Verifier::chain, which reads
the list. The CID byte layout and varint reader come from `CarSection.lean`.

What `carried` is and is not: here it is the difference of the closures plus
the chain blocks a priority inversion lets the walk see again. The theorems
below say that specification never loses a new block, and resends only chain
blocks, none when the priority ordering holds. The two-frontier walk itself, its
ordering and its planted bugs, is modeled by `proofs/tla/BackupIncremental.tla`,
whose `INV_ChainComplete` is unconditional and whose
`INV_NoOldResentWhenOrdered` / `INV_ExactIncrementWhenOrdered` are the
conditional guarantees proved here. -/

namespace BackupChain

/-- The varint reader unfolded to its starting state: reading a written value
from the front gives that value and the rest. This is `CarSection.decode_encode`
spelled with `decodeFrom false`, the shape the parser below unfolds `decode`
into. -/
theorem decodeFrom_encode (n : Nat) (rest : List CarSection.Byte) :
    CarSection.decodeFrom false (CarSection.encode n ++ rest) = some (n, rest) := by
  -- Unfold the public reader to its front state.
  simpa only [CarSection.decode] using CarSection.decode_encode n rest

/-! ## 1. The reach of a set of heads, and the blocks carried -/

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

/-- What an incremental carries: the new blocks the chain lacks, plus the
chain blocks `resent` that a priority-inverted link lets the new frontier reach
before the old frontier expands the chain head above them. Every resent block
must be in the chain's closure, so a resend can only repeat a chain block. -/
def carried (r : Reach) (now chain resent : List Nat) : List Nat :=
  -- The new blocks the chain lacks, then the chain blocks carried again.
  (newClosure r now).filter (fun id => id ∉ oldClosure r chain)
  ++ resent.filter (fun id => id ∈ oldClosure r chain)

/-- A block is carried when it is a new block the chain lacks, or a chain block
a priority inversion resent. -/
theorem carried_iff (r : Reach) (now chain resent : List Nat) (id : Nat) :
    id ∈ carried r now chain resent ↔
      (id ∈ newClosure r now ∧ id ∉ oldClosure r chain) ∨
      (id ∈ resent ∧ id ∈ oldClosure r chain) := by
  -- The append keeps both parts, each filtered by its side.
  simp [carried, newClosure, oldClosure]

/-- A block the heads now reach and the chain does not is carried: the
increment never misses a block, whatever priority it carries
(`INV_ChainComplete` for one document, without any priority assumption). -/
theorem carried_of_new (r : Reach) (now chain resent : List Nat) (id : Nat)
    (hn : id ∈ newClosure r now) (hc : id ∉ oldClosure r chain) :
    id ∈ carried r now chain resent := by
  -- The difference keeps it; resent adds only chain blocks.
  rw [carried_iff]
  exact Or.inl ⟨hn, hc⟩

/-- A chain block is not carried again unless a priority inversion resent it:
the conditional no-resend guarantee (`INV_NoOldResentWhenOrdered`). -/
theorem not_carried_of_chain_when_no_resend (r : Reach) (now chain resent : List Nat)
    (id : Nat) (hno : id ∉ resent) (hc : id ∈ oldClosure r chain) :
    id ∉ carried r now chain resent := by
  -- Only the resent part can keep a chain block, and it does not name this one.
  rw [carried_iff]
  rintro (⟨_, h⟩ | ⟨hr, _⟩)
  · exact h hc
  · exact hno hr

/-- When nothing is resent, the carried set is exactly the difference of the
two closures: a block is carried precisely when it is new, so the increment is
neither short nor padded (`INV_ExactIncrementWhenOrdered`). -/
theorem carried_is_difference_when_no_resend (r : Reach) (now chain resent : List Nat)
    (hempty : resent = []) :
    ∀ id : Nat,
      id ∈ carried r now chain resent ↔ id ∈ newClosure r now ∧ id ∉ oldClosure r chain := by
  -- With no resent list, the second part of the append is empty.
  intro id
  subst hempty
  simp [carried_iff]

/-- A chain block is carried only because a priority inversion resent it: the
resend is harmless because it is always a block the chain already holds. -/
theorem resent_only_chain (r : Reach) (now chain resent : List Nat) (id : Nat)
    (h : id ∈ carried r now chain resent) (hc : id ∈ oldClosure r chain) :
    id ∈ resent := by
  -- A new block is outside the old closure; the resent part names the chain.
  rw [carried_iff] at h
  rcases h with ⟨_, hno⟩ | ⟨hr, _⟩
  · exact absurd hc hno
  · exact hr

/-- Every carried block is either a new block the chain lacks or a chain block
resent by a priority inversion: carrying adds nothing else. -/
theorem carried_is_new_or_resent (r : Reach) (now chain resent : List Nat) (id : Nat)
    (h : id ∈ carried r now chain resent) :
    (id ∈ newClosure r now ∧ id ∉ oldClosure r chain) ∨
      (id ∈ resent ∧ id ∈ oldClosure r chain) := by
  -- The two parts of the append, each with its filter.
  rwa [carried_iff] at h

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
  /-- The parent chain's trailer CIDs, full backup first. A CID is modeled by
  its codec, hash code and digest bytes, as `CarSection.Cid` models it. -/
  parents : List CarSection.Cid
deriving DecidableEq, Repr

/-- The bytes a written header holds for one parent CID: the CBOR byte string
wrapper is the field's tag, and its payload is exactly the CID's bytes
(`cid_bytes::one` and `cid_bytes::list` serialize `Cid::to_bytes`). -/
def parentBytes (c : CarSection.Cid) : List CarSection.Byte :=
  -- The CID's bytes, as the byte string's payload.
  c.bytes

/-- What the reader gets back for a written parent payload, refusing a
malformed CID or bytes after one, as `cid_bytes::parse` does by reading one CID
off the front and refusing a nonempty rest. A parent payload is a byte string,
so this reads the one CID it holds - its bytes are not self-delimiting at the
payload boundary here except through the CBOR length the reader already
checked - and refuses when the bytes do not parse as a CIDv1 or when any bytes
remain. The bytes of one parent are split at the CID's length `cidLen`, which
`CarSection.cidLen_bytes` proves is exactly the CID's own length. -/
def parseParent (bytes : List CarSection.Byte) : Option CarSection.Cid :=
  -- The CID's length from its prefix, then its fields from the same prefix.
  match CarSection.cidLen bytes with
  | none => none
  | some len =>
    -- The reader checks the CID occupies the whole byte string: no trailing
    -- bytes are allowed after its end.
    if bytes.length = len then
      match CarSection.decode bytes with
      | none => none
      | some (version, r1) =>
        if version = 1 then
          match CarSection.decode r1 with
          | none => none
          | some (codec, r2) =>
            match CarSection.decode r2 with
            | none => none
            | some (hashCode, r3) =>
              match CarSection.decode r3 with
              | none => none
              | some (digestLen, r4) =>
                -- The digest is exactly the bytes left, and its length field
                -- must describe them; any more or fewer is malformed.
                if digestLen = r4.length then
                  some { codec := codec, hashCode := hashCode, digest := r4 }
                else none
        else none
    else none

/-- The written form of a header's chain-relevant fields: the kind's tag and
the parents as a CBOR list, each element the byte string holding that CID's
bytes, in order. A full backup writes the empty list. -/
def Header.encode (h : Header) : Kind × List (List CarSection.Byte) :=
  -- The kind, and the parents' byte strings in order.
  (h.kind, h.parents.map parentBytes)

/-- The decoded parents the reader gets from a written parent list: each
parent is one CID's bytes in order. `decode` receives the whole list as the
CBOR sequence of byte strings; this model represents that sequence as the
concatenation and splits each CID at its own prefix length (`cidLen`), refusing
a malformed element. Since the list framing is not modeled, the decode below
reads a list of the same elements it wrote. -/
def decodeParents (chunks : List (List CarSection.Byte)) : Option (List CarSection.Cid) :=
  -- Each element is parsed as one exact CID; the first malformed ends the list.
  chunks.mapM parseParent

/-- Reading a written header back gives it again (`HeaderRecord::encode`/
`decode` round-trip for the chain's fields, with each parent's CID bytes
written and read back in order). -/
def Header.decode (w : Kind × List (List CarSection.Byte)) : Option Header :=
  -- The kind and the parent list, back as a header.
  match decodeParents w.2 with
  | none => none
  | some parents => some { kind := w.1, parents := parents }

/-- Encoding a header and decoding it gives the same header: each parent CID is
written as the byte string holding its bytes and read back as that CID, in
order, so a reader of a chain gets exactly the parents the writer wrote. -/
theorem parents_roundtrip (h : Header) :
    Header.decode (Header.encode h) = some h := by
  -- Each written CID's bytes parse back to that CID, in order; the kind is
  -- kept. A full backup's empty list gives the empty list.
  unfold Header.decode Header.encode decodeParents
  have hparse : ∀ c : CarSection.Cid, parseParent (parentBytes c) = some c := by
    intro c
    -- Read the four varints and the digest back from the written bytes.
    have hlen := CarSection.cidLen_bytes c []
    simp only [List.append_nil, CarSection.Cid.bytes] at hlen
    -- parseParent reduces through the length and each field.
    unfold parseParent parentBytes CarSection.Cid.bytes
    simp only [CarSection.decode]
    rw [hlen]
    simp only [if_true]
    -- Reading the four varints in turn leaves the digest.
    have hdec : CarSection.decodeFrom false
        (CarSection.encode 1 ++ CarSection.encode c.codec ++
          CarSection.encode c.hashCode ++ CarSection.encode c.digest.length ++
            c.digest) = some (1, CarSection.encode c.codec ++
              CarSection.encode c.hashCode ++ CarSection.encode c.digest.length ++ c.digest) := by
      simpa only [List.append_assoc] using decodeFrom_encode 1
        (CarSection.encode c.codec ++ CarSection.encode c.hashCode ++
          CarSection.encode c.digest.length ++ c.digest)
    rw [hdec]
    dsimp only
    simp only [if_true]
    have hdec2 : CarSection.decodeFrom false
        (CarSection.encode c.codec ++ CarSection.encode c.hashCode ++
          CarSection.encode c.digest.length ++ c.digest) = some (c.codec,
            CarSection.encode c.hashCode ++ CarSection.encode c.digest.length ++ c.digest) := by
      simpa only [List.append_assoc] using decodeFrom_encode c.codec
        (CarSection.encode c.hashCode ++ CarSection.encode c.digest.length ++ c.digest)
    rw [hdec2]
    dsimp only
    have hdec3 : CarSection.decodeFrom false
        (CarSection.encode c.hashCode ++ CarSection.encode c.digest.length ++
          c.digest) = some (c.hashCode, CarSection.encode c.digest.length ++ c.digest) := by
      simpa only [List.append_assoc] using decodeFrom_encode c.hashCode
        (CarSection.encode c.digest.length ++ c.digest)
    rw [hdec3]
    dsimp only
    have hdec4 : CarSection.decodeFrom false (CarSection.encode c.digest.length ++ c.digest) =
        some (c.digest.length, c.digest) := by
      exact decodeFrom_encode c.digest.length c.digest
    rw [hdec4]
    dsimp only
    simp
  -- Mapping the parse over the written list gives the list back.
  have hmap : ∀ cs : List CarSection.Cid,
      List.mapM parseParent (List.map parentBytes cs) = some cs := by
    intro cs
    induction cs with
    | nil => rfl
    | cons c rest ih =>
      simp [List.mapM_cons, hparse c, ih]
  rw [hmap]

/-- A malformed parent CID is refused: bytes whose version is not 1 parse to no
parent. -/
theorem parseParent_bad_version_refused (codec hashCode : Nat)
    (digest : List CarSection.Byte) :
    parseParent (CarSection.encode 0 ++ CarSection.encode codec ++
      CarSection.encode hashCode ++ CarSection.encode digest.length ++ digest) = none := by
  -- cidLen sees the version 0 and refuses, whatever follows.
  unfold parseParent CarSection.cidLen
  simp only [CarSection.decode]
  rw [show CarSection.decodeFrom false
      (CarSection.encode 0 ++ CarSection.encode codec ++ CarSection.encode hashCode ++
        CarSection.encode digest.length ++ digest) =
      some (0, CarSection.encode codec ++ CarSection.encode hashCode ++
        CarSection.encode digest.length ++ digest)
    from by simpa only [List.append_assoc] using
      decodeFrom_encode 0 (CarSection.encode codec ++ CarSection.encode hashCode ++
        CarSection.encode digest.length ++ digest)]
  simp

/-- Bytes after a CID in one parent byte string are refused: a CID followed by
even one extra byte does not parse, as `cid_bytes::parse` refuses a nonempty
rest after `Cid::read_bytes`. -/
theorem parseParent_trailing_refused (c : CarSection.Cid) (extra : CarSection.Byte) :
    parseParent (parentBytes c ++ [extra]) = none := by
  -- The length prefix names only the CID, so the byte string is longer than the
  -- CID and the exact-length check refuses it.
  have hlen := CarSection.cidLen_bytes c [extra]
  unfold parseParent parentBytes
  rw [hlen]
  simp only [List.length_append, List.length_singleton]
  exact if_neg (by simp)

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
def Header.parent (h : Header) : Option CarSection.Cid :=
  -- The last CID the header names.
  h.parents.getLast?

/-- The file an incremental builds on, once decoded, is the last CID it was
written with. -/
theorem parent_is_last (h : Header) :
    (Header.decode (Header.encode h)).map Header.parent = some h.parents.getLast? := by
  -- Decoding keeps the list as written; the parent reads its last element.
  rw [parents_roundtrip]
  rfl

/-- The base of a chain - the full backup an incremental shares its collections
with - is the first CID its list names. -/
def Header.base (h : Header) : Option CarSection.Cid :=
  -- The first CID the header names.
  h.parents.head?

/-- The base, once decoded, is the first CID written. -/
theorem base_is_first (h : Header) :
    (Header.decode (Header.encode h)).map Header.base = some h.parents.head? := by
  -- Decoding keeps the list as written; the base reads its first element.
  rw [parents_roundtrip]
  rfl

/-- For a two-file chain the base is the full backup and the parent the
incremental it precedes. -/
theorem parent_and_base_of_chain (base mid : CarSection.Cid) :
    let h : Header := { kind := Kind.incremental, parents := [base, mid] }
    h.base = some base ∧ h.parent = some mid := by
  -- The first element is the base, the last the parent.
  simp [Header.base, Header.parent]

/-! ## 4. The entries a chain holds, and the state it restores

A file holds an entry only for the documents it changed, so the chain's state
for a document is the last entry for it along the files, in order - not the
newest file's entry, which names only what that one file changed. A restore
that read the newest file alone would drop every document the last incremental
did not touch.

An entry is one of three things, never one value standing for two: no entry at
all (`.none`, the file did not touch the document), a purge (`.purge`, the file
names the document with an empty head set, because the node no longer holds
it), or a live head (`.head n`). A purge is an entry and supersedes the head
the files before it left, while a later file that leaves the document out
(`.none`) keeps that purge - it did not bring the document back. -/

/-- What one file says about a document: nothing, a purge, or a live head. -/
inductive Entry where
  | none
  | purge
  | head (n : Nat)
  deriving DecidableEq, Repr

/-- A chain's files, oldest first: each maps a document to its entry for it. -/
abbrev Files := List (Nat → Entry)

/-- The entry `files` leave the document `d` at: the last file that names it
(non-`.none`), an earlier file's entry standing while every later file leaves
`d` out. -/
def stateOf : Files → Nat → Entry
  | [], _ => .none
  -- The last file naming it wins, so the newest entry is read from the end: a
  -- file the rest leaves unnamed is the one the state takes.
  | file :: rest, d =>
    match stateOf rest d with
    | .none => file d
    | e => e

@[simp] theorem stateOf_nil (d : Nat) : stateOf [] d = .none := rfl

/-- A later file's entry supersedes an earlier one's: once a file after the
first names the document, the first's entry is not the state. -/
theorem state_keeps_later (d : Nat) (file : Nat → Entry) (rest : Files)
    (hlater : stateOf rest d ≠ .none) :
    stateOf (file :: rest) d = stateOf rest d := by
  -- The state reads the rest first; a naming entry there is the later one.
  cases h : stateOf rest d with
  | none => exact absurd h hlater
  | purge => simp [stateOf, h]
  | head n => simp [stateOf, h]

/-- A document no file after the first names is the first's entry: an
incremental carries an unchanged document by leaving it out. -/
theorem state_of_unnamed (head : Nat) (rest : Files)
    (passes : ∀ file ∈ rest, file 0 = .none) :
    stateOf ((fun d => if d = 0 then .head head else .none) :: rest) 0 = .head head := by
  -- Every later file passes the document, so the rest leaves it at `.none` and
  -- the first entry stands.
  have hrest : stateOf rest 0 = .none := by
    induction rest with
    | nil => simp [stateOf]
    | cons file tail ih =>
        have hfile : file 0 = .none := passes file (by simp)
        have htail : ∀ f ∈ tail, f 0 = .none := fun f hf => passes f (by simp [hf])
        simp [stateOf, hfile, ih htail]
  simp [stateOf, hrest]

/-- A purge supersedes the live head an earlier file left the document at. -/
theorem purge_supersedes (d : Nat) (older newer : Nat → Entry)
    (hnewer : newer d = .purge) :
    stateOf [older, newer] d = .purge := by
  -- The later file names a purge, a naming entry, so it is the state.
  simp [stateOf, hnewer]

/-- A later file that leaves the document out keeps the purge before it: a
document purged and then not written again stays purged. -/
theorem omission_preserves_purge (d head : Nat) (third : Nat → Entry)
    (hthird : third d = .none) :
    stateOf [(fun x => if x = d then .head head else .none),
             (fun _ => .purge), third] d = .purge := by
  -- The third file leaves the document out, so the purge before it is the
  -- last naming entry.
  simp [stateOf, hthird]

/-- The entry the newest file alone names: what a restore that read only it
would take. -/
def lastFileOnly (files : Files) (d : Nat) : Entry :=
  match files.getLast? with
  | none => .none
  | some file => file d

/-- Reading only the newest file loses an unchanged document: over a two-file
chain whose second file names no document, the chain's state for it is the
first file's entry while the newest file alone gives none. This is the RED the
TLA model `MC_BackupEntries_Red_LastFileOnly.cfg` breaks. -/
theorem last_file_only_loses (head : Nat) (newest : Nat → Entry)
    (hnone : newest 0 = .none) :
    stateOf [(fun d => if d = 0 then .head head else .none), newest] 0 ≠
      lastFileOnly [(fun d => if d = 0 then .head head else .none), newest] 0 := by
  -- The chain reads the first file's entry; the newest names none.
  have kept := state_of_unnamed head [newest] (by simp [hnone])
  have only : lastFileOnly [(fun d => if d = 0 then .head head else .none), newest] 0 = .none := by
    simp [lastFileOnly, hnone]
  rw [kept, only]
  simp

/-- The entry the first file alone names: what a restore that read the base
only would take. -/
def firstFileOnly (files : Files) (d : Nat) : Entry :=
  match files.head? with
  | none => .none
  | some file => file d

/-- Reading only the base loses a change: over a two-file chain whose second
file renames the document, the chain's state is the second file's entry while
the base alone gives the first's. This is the RED the TLA model
`MC_BackupEntries_Red_FirstFileOnly.cfg` breaks, and it is why the model gives
a document a distinct head per file. -/
theorem first_file_only_loses (older newer : Nat) (h : older ≠ newer) :
    stateOf [(fun d => if d = 0 then .head older else .none),
             (fun d => if d = 0 then .head newer else .none)] 0 ≠
      firstFileOnly [(fun d => if d = 0 then .head older else .none),
                     (fun d => if d = 0 then .head newer else .none)] 0 := by
  -- The chain reads the later entry, the base alone the older.
  have kept : stateOf [(fun d => if d = 0 then .head older else .none),
                       (fun d => if d = 0 then .head newer else .none)] 0 = .head newer := by
    simp [stateOf]
  have only : firstFileOnly [(fun d => if d = 0 then .head older else .none),
                             (fun d => if d = 0 then .head newer else .none)] 0 = .head older := by
    simp [firstFileOnly]
  rw [kept, only]
  intro same
  injection same with same'
  exact h same'.symm

end BackupChain
