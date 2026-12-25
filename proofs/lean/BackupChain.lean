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

/-! ## 4. The entries a chain holds, and the add-only state it restores

A file holds an entry only for the documents it changed, so the chain's live
state for a document is the last live head (`.head n`) along the files, in
order - not the newest file's entry, which names only what that one file
changed. A restore is add-only (#4493): it folds the files in order, setting
the document's state to a live `.head n` and leaving the state as it is for
`.none` (the file did not touch the document) and `.purge` (the file names
the document with an empty head set, because the source node no longer holds
it). A purge entry is skipped, not applied: the document survives on the
target, with any local update, and a target that did not hold it stays
without it. So the last live entry supersedes earlier live entries, while a
later purge or omission leaves it standing.

An entry is one of three things, never one value standing for two: no entry
at all (`.none`), a purge (`.purge`), or a live head (`.head n`). -/

/-- What one file says about a document: nothing, a purge, or a live head. -/
inductive Entry where
  | none
  | purge
  | head (n : Nat)
  deriving DecidableEq, Repr

/-- A chain's files, oldest first: each maps a document to its entry for it. -/
abbrev Files := List (Nat → Entry)

/-- The live head an entry names, `none` for an omitted or headless (purge)
entry: both are skipped by an add-only restore, leaving the state as it was. -/
def liveOf : Entry → Option Nat
  | .head n => some n
  | .purge => none
  | .none => none

/-- The last live head for the document `d` along `files`, in order: a live
head wins over everything before it, while a purge or omitted entry is
skipped and leaves an earlier live head standing. -/
def lastLive : Files → Nat → Option Nat
  | [], _ => none
  | file :: rest, d =>
    match lastLive rest d with
    | some n => some n
    | none => liveOf (file d)

/-- The live state `files` leave the document `d` at, as an entry: its last
live head, or `.none` when no file names a live head. It is never `.purge`. -/
def liveStateOf (files : Files) (d : Nat) : Entry :=
  match lastLive files d with
  | some n => .head n
  | none => .none

@[simp] theorem liveStateOf_nil (d : Nat) : liveStateOf [] d = .none := rfl

theorem liveStateOf_not_purge (files : Files) (d : Nat) :
    liveStateOf files d ≠ .purge := by
  -- The live state is built from `lastLive`, which only yields a head or none.
  unfold liveStateOf
  cases lastLive files d <;> simp

/-- A later file's live head supersedes an earlier one's: once a file after the
first names the document with a live head, the first's entry is not the state. -/
theorem live_state_keeps_later (d : Nat) (file : Nat → Entry) (rest : Files)
    (hlater : liveStateOf rest d ≠ .none) :
    liveStateOf (file :: rest) d = liveStateOf rest d := by
  -- The rest's live head is the later one and wins in `lastLive`.
  unfold liveStateOf at hlater ⊢
  cases h : lastLive rest d with
  | none => exact absurd (by simp [h]) hlater
  | some n => simp [lastLive, h]

/-- A document no file after the first names with a live head is the first's
live head: an incremental carries an unchanged document by leaving it out. -/
theorem live_state_of_unnamed (head : Nat) (rest : Files)
    (passes : ∀ file ∈ rest, liveOf (file 0) = none) :
    liveStateOf ((fun d => if d = 0 then .head head else .none) :: rest) 0 = .head head := by
  -- Every later file has no live head for the document, so `lastLive` over the
  -- rest is none and the first file's live head stands.
  have hrest : lastLive rest 0 = none := by
    induction rest with
    | nil => rfl
    | cons file tail ih =>
        have hfile : liveOf (file 0) = none := passes file (by simp)
        have htail : ∀ f ∈ tail, liveOf (f 0) = none := fun f hf => passes f (by simp [hf])
        simp [lastLive, ih htail, hfile]
  unfold liveStateOf
  simp [lastLive, hrest, liveOf]

/-- A purge entry is skipped by an add-only restore: a later file naming the
document with no heads leaves the live head before it standing, so the source's
purge deletes nothing on the target (#4493). -/
theorem purge_does_not_supersede (d head : Nat) (newer : Nat → Entry)
    (hnewer : newer d = .purge) :
    liveStateOf [(fun x => if x = d then .head head else .none), newer] d = .head head := by
  -- The later file has no live head (`liveOf .purge = none`); `lastLive`
  -- reads the rest (none) and then keeps the earlier file's live head.
  unfold liveStateOf
  simp [lastLive, liveOf, hnewer]

/-- A later file that leaves the document out keeps the live head before it. -/
theorem omission_keeps_head (d head : Nat) (third : Nat → Entry)
    (hthird : third d = .none) :
    liveStateOf [(fun x => if x = d then .head head else .none),
                 (fun _ => .purge), third] d = .head head := by
  -- Both later files have no live head; the first file's live head stands.
  unfold liveStateOf
  simp [lastLive, liveOf, hthird]

/-- What applying one file's entry to the target's current state does, as the
import does: a live head sets the state, a purge or omitted entry leaves it as
it is. A local head `.head n` is the target's own update and survives a purge. -/
def applyEntry (current : Entry) (e : Entry) : Entry :=
  match e with
  | .head n => .head n
  | .purge => current
  | .none => current

/-- Fold the chain's files into a target state, add-only, oldest first. -/
def restoreAt (current : Entry) : Files → Nat → Entry
  | [], _ => current
  | file :: rest, d => restoreAt (applyEntry current (file d)) rest d

/-- The add-only restore from an empty target: the same fold starting at
`.none`. -/
def restore (files : Files) (d : Nat) : Entry := restoreAt .none files d

/-- A purge entry applied to a target holding a local update leaves that update
standing: restore never deletes. -/
theorem restore_keeps_local_update (localHead : Nat) (d : Nat) (file : Nat → Entry)
    (hfile : file d = .purge) :
    applyEntry (.head localHead) (file d) = .head localHead := by
  -- The purge case of applyEntry returns the current state unchanged.
  simp [applyEntry, hfile]

/-- A later purge or omitted entry leaves the fold's state as it was: a target
that updated a document locally keeps that update when a later file names the
document with no heads. -/
theorem restore_keeps_local_update_after (localHead : Nat) (d : Nat)
    (file : Nat → Entry) (rest : Files) (hfile : file d = .purge) :
    restoreAt (.head localHead) (file :: rest) d = restoreAt (.head localHead) rest d := by
  -- Applying the purge leaves the state unchanged, so the fold continues from it.
  simp [restoreAt, applyEntry, hfile]

/-- The add-only restore from an empty target equals the last live entry along
the chain: applying live heads in order and skipping purges and omissions is
exactly `lastLive`. -/
theorem restore_eq_live_state_of (files : Files) (d : Nat) :
    restore files d = liveStateOf files d := by
  -- Induction over the files: the fold's target tracks `lastLive` over the
  -- rest, since a live head in the rest replaces whatever came before and a
  -- purge or omission keeps the current state.
  have hfold : ∀ (init : Entry) (fs : Files),
      restoreAt init fs d =
        (match lastLive fs d with
         | some n => .head n
         | none => init) := by
    intro init fs
    induction fs generalizing init with
    | nil => simp [restoreAt, lastLive]
    | cons file rest ih =>
        -- Read the fold's first step, then the induction on the rest.
        have hstep : restoreAt init (file :: rest) d =
            restoreAt (applyEntry init (file d)) rest d := by
          simp [restoreAt]
        rw [hstep, ih (applyEntry init (file d))]
        -- Cases on the rest's last live head and this file's entry.
        cases hrest : lastLive rest d with
        | some n => simp [lastLive, hrest]
        | none =>
            cases hent : file d with
            | head n => simp [lastLive, hrest, hent, liveOf, applyEntry]
            | purge => simp [lastLive, hrest, hent, liveOf, applyEntry]
            | none => simp [lastLive, hrest, hent, liveOf, applyEntry]
  -- With `.none` as the initial state, `lastLive`'s none branch is `.none`.
  have h := hfold .none files
  cases hl : lastLive files d with
  | none => simpa [restore, liveStateOf, hl] using h
  | some n => simpa [restore, liveStateOf, hl] using h

/-- The entry the newest file alone names: what a restore that applied only it
would take. -/
def lastFileOnly (files : Files) (d : Nat) : Entry :=
  match files.getLast? with
  | none => .none
  | some file => file d

/-- Reading only the newest file loses an unchanged document: over a two-file
chain whose second file names no document, the chain's live state for it is
the first file's head while the newest file alone gives none. This is a RED
that `MC_BackupEntries_Red_LastFileOnly.cfg` models. -/
theorem last_file_only_loses (head : Nat) (newest : Nat → Entry)
    (hnone : newest 0 = .none) :
    liveStateOf [(fun d => if d = 0 then .head head else .none), newest] 0 ≠
      lastFileOnly [(fun d => if d = 0 then .head head else .none), newest] 0 := by
  -- The chain reads the first file's head; the newest names none.
  have kept := live_state_of_unnamed head [newest] (by simp [liveOf, hnone])
  have only : lastFileOnly [(fun d => if d = 0 then .head head else .none), newest] 0 = .none := by
    simp [lastFileOnly, hnone]
  rw [kept, only]
  simp

/-- The entry the first file alone names: what a restore that applied the base
only would take. -/
def firstFileOnly (files : Files) (d : Nat) : Entry :=
  match files.head? with
  | none => .none
  | some file => file d

/-- Reading only the base loses a change: over a two-file chain whose second
file renames the document, the chain's live state is the second file's head
while the base alone gives the first's. This is the RED
`MC_BackupEntries_Red_FirstFileOnly.cfg` models, and it is why the model gives
a document a distinct head per file. -/
theorem first_file_only_loses (older newer : Nat) (h : older ≠ newer) :
    liveStateOf [(fun d => if d = 0 then .head older else .none),
                 (fun d => if d = 0 then .head newer else .none)] 0 ≠
      firstFileOnly [(fun d => if d = 0 then .head older else .none),
                     (fun d => if d = 0 then .head newer else .none)] 0 := by
  -- The chain reads the later live head, the base alone the older.
  have kept : liveStateOf [(fun d => if d = 0 then .head older else .none),
                       (fun d => if d = 0 then .head newer else .none)] 0 = .head newer := by
    unfold liveStateOf
    simp [lastLive, liveOf]
  have only : firstFileOnly [(fun d => if d = 0 then .head older else .none),
                             (fun d => if d = 0 then .head newer else .none)] 0 = .head older := by
    simp [firstFileOnly]
  rw [kept, only]
  intro same
  injection same with same'
  exact h same'.symm

end BackupChain
