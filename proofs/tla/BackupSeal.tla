---- MODULE BackupSeal ----
\* The story, in plain words.
\*
\* A backup is written as a run of sections (the blocks and records). When the
\* last one is written, the writer *freezes its claims*: the count of sections,
\* their bytes and a digest over their CIDs in file order. A node with an
\* identity signs those claims with its own key, and the trailer the file ends
\* with holds the claims and the seal together, published as one record: what a
\* seal signs is a record that is not written until the seal exists, so the
\* claims a seal covers can never change after it is made, and the trailer stays
\* the file's last section.
\*
\* Three things must never happen.
\*
\* 1. A seal is made before the claims are frozen, so sections written after it
\*    change what a reader reads but not what the seal covers
\*    (Red_SealBeforeClaims). A file whose seal describes claims its body no
\*    longer has is a file whose claims were never true; a reader that trusts
\*    the seal's counts then trusts nothing.
\*
\* 2. A reader trusts the seal before it recomputes the digest, or never
\*    recomputes it at all (Red_SealBeforeDigest), and it takes a file with no
\*    seal as checked without recomputing one either (Red_UnsealedBeforeDigest).
\*    A seal signs the trailer's *claimed* digest; a file without a seal makes
\*    no claim at all. A damaged file can carry a genuine trailer, with a
\*    genuine seal over it, and a body of reordered sections: only recomputing
\*    the digest from the sections actually read catches that, so the digest
\*    check comes first and acceptance needs both it and, where the file has
\*    one, the seal. A file with no seal is accepted when its digest checks,
\*    as `defra.backup.car.seal` accepts one: the seal is reported, never
\*    required, unless a caller names the signer it expects.
\*
\* 3. The key that opens an encrypted file is unwrapped after the first byte is
\*    read or written (Red_KeysLate), or a payload chunk is released before its
\*    tag verified (Red_ReleaseBeforeVerify). A key unwrapped inside the write
\*    or read path may be re-derived when that path re-runs, and a backup that
\*    holds plaintext for even one chunk before checking its tag is a backup
\*    that can be made to say what its ciphertext does not.
\*
\* Acceptance is what an import trusts: INV_AcceptedIsSound says an accepted
\* file's sections are exactly the writer's, in order, that its claims were
\* frozen before they were published, and that its seal (where it has one)
\* covers exactly those claims. The guards above are what make that true; each
\* has a RED configuration that drops it.
\*
\* Code it models:
\*   crates/building-blocks/car/src/writer.rs ArchiveWriter::claims,
\*     ArchiveWriter::finish_with (claims frozen, then one trailer record
\*     written with the seal in it);
\*   crates/building-blocks/car/src/record/trailer.rs TrailerRecord::seal;
\*   crates/building-blocks/car/src/trailer.rs TrailerDigest::verify, Seal;
\*   crates/building-blocks/car/src/reader.rs ArchiveReader (digest before seal);
\*   For EdDSA-MLDSA65, a valid seal means both halves verified, as in
\*   HybridSignature.lean's accepts productionChecks, local or remote.
\*   crates/database/db/src/backup/seal.rs verify (an unsealed trailer answers
\*     `None` and a reader without an expected signer accepts it);
\*   crates/database/db/src/backup/crypt.rs (keys before the first byte, chunks
\*     verified before plaintext is handed on);
\*   crates/database/db/src/backup/car_check/verify.rs Verifier.
\*
\* What is abstracted: a section is its number, so two files with the same
\* numbers in the same order are the same file. The digest and the claims are
\* therefore the section list itself; Lean's `BackupSeal.message_injective`
\* proves the real encoding is injective in exactly that way, and `BackupChain`
\* proves the trailer's parents are what a chain reads.

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  \* "none": the contract's checks | "sealBeforeClaims": the seal may be made
  \* before the claims are frozen | "sealBeforeDigest": the reader accepts a
  \* genuine seal without recomputing the digest | "unsealedBeforeDigest": the
  \* reader accepts a file with no seal without recomputing the digest |
  \* "keysLate": a section may be written or read before the key is unwrapped |
  \* "releaseBeforeVerify": a plaintext chunk may be released before its tag is
  \* checked.
  \* Which planted bug this run checks.
  SealBug

\* The most sections a file holds.
MAXSECTIONS == 2

\* Every section a writer can put in a file, in order: its number.
AllSections == 1..MAXSECTIONS

\* Any list of sections, repeats and gaps included: a damaged file's body.
SectionLists ==
  UNION { [1..k -> AllSections] : k \in 0..MAXSECTIONS }

\* No seal: a node with no identity writes one no more than a damaged file
\* keeps it. A seal is otherwise the section list whose claims it covers. Both
\* are records of one shape, so a state compares a seal with none at all
\* without meeting two different types.
NoSeal == [signed |-> FALSE, covered |-> <<>>]

\* The seal over `list`'s claims.
SealOver(list) == [signed |-> TRUE, covered |-> list]

VARIABLES
  phase,      \* "keys", "writing", "frozen", "written"
  keys,       \* the key that opens an encrypted file is unwrapped
  sections,   \* the sections the writer put in the file, in order
  frozen,     \* the claims (count, bytes, digest) are frozen over `sections`
  seal,       \* NoSeal, or the seal over the claims of the list it covers
  trailer,    \* the trailer (claims and seal together) is published
  readerSeen, \* the sections a reader took from a file, in order
  digestOk,   \* the reader recomputed the digest and it matches the trailer
  sealOk,     \* the reader checked the seal: made, and over these claims
  chunks,     \* per chunk: <<tag verified, plaintext released>>
  accepted,   \* the reader accepted the file
  done        \* the read ended, accepted or refused

vars == <<phase, keys, sections, frozen, seal, trailer, readerSeen, digestOk,
          sealOk, chunks, accepted, done>>

\* The trailer's claims, which the seal signs. The digest is the section list
\* itself: `BackupSeal` proves the real encoding of (blocks, bytes, digest) is
\* injective, so a claim names exactly one section list.
Claims(list) == [blocks |-> Len(list), digest |-> list]

\* The seal's message: the signer and the claims it was made over.
SealMessage(list) == [signer |-> "node", claims |-> Claims(list)]

\* The starting chunk count: two payload chunks, neither verified nor released.
CHUNKS == 2

Init ==
  /\ phase = "keys"
  /\ keys = FALSE
  /\ sections = <<>>
  /\ frozen = FALSE
  /\ seal = NoSeal
  /\ trailer = FALSE
  /\ readerSeen = <<>>
  /\ digestOk = FALSE
  /\ sealOk = FALSE
  /\ chunks = [i \in 1..CHUNKS |-> <<FALSE, FALSE>>]
  /\ accepted = FALSE
  /\ done = FALSE

\* The key is unwrapped, before the first byte of the file exists.
PrepareKeys ==
  /\ phase = "keys"
  /\ phase' = "writing"
  /\ keys' = TRUE
  /\ UNCHANGED <<sections, frozen, seal, trailer, readerSeen, digestOk, sealOk,
                chunks, accepted, done>>

\* The next section, in order.
\*
\* This is the only action that writes a section, and only while the claims are
\* not frozen: a section written after them would change what the file holds
\* without changing what its trailer says.
\*
\* Under the planted bug it may fire while the key is still unwrapped (phase
\* "keys"), so the bug exercises the write path itself: a key prepared inside
\* that path is re-derived every time it re-runs.
WriteSection ==
  /\ (phase \in {"writing", "frozen"}
      \/ /\ SealBug = "keysLate" /\ phase = "keys")
  /\ Len(sections) < MAXSECTIONS
  /\ sections' = Append(sections, Len(sections) + 1)
  /\ UNCHANGED <<phase, keys, frozen, seal, trailer, readerSeen, digestOk,
                sealOk, chunks, accepted, done>>

\* The claims, frozen once the last section is written: `ArchiveWriter::claims`
\* answers the trailer's counts and digest, and writes nothing.
FreezeClaims ==
  /\ phase = "writing"
  /\ Len(sections) > 0
  /\ frozen' = TRUE
  /\ phase' = "frozen"
  /\ UNCHANGED <<keys, sections, seal, trailer, readerSeen, digestOk, sealOk,
                chunks, accepted, done>>

\* The seal over the frozen claims, made with the key unwrapped: a sealer signs
\* `claims`, and the writer holds its answer until it publishes.
SealClaims ==
  /\ \/ /\ frozen
        /\ phase = "frozen"
     \/ /\ SealBug = "sealBeforeClaims"
        /\ phase \in {"writing", "frozen"}
  /\ keys
  /\ seal = NoSeal
  /\ seal' = SealOver(sections)
  /\ UNCHANGED <<phase, keys, sections, frozen, trailer, readerSeen, digestOk,
                sealOk, chunks, accepted, done>>

\* The trailer, published: the claims and the seal together, as one record, so
\* nothing describes a trailer that is not the file's last section and no seal
\* is in a file before the claims it covers.
Publish ==
  /\ frozen
  /\ ~trailer
  /\ trailer' = TRUE
  /\ phase' = "written"
  /\ UNCHANGED <<keys, sections, frozen, seal, readerSeen, digestOk, sealOk,
                chunks, accepted, done>>

\* A reader takes any section list from a file: its own writer's, or a damaged
\* file's repeats and reorders.
ReadSections(list) ==
  /\ Len(list) \in 0..MAXSECTIONS
  /\ readerSeen = <<>>
  /\ ~accepted
  /\ readerSeen' = list
  /\ (SealBug = "keysLate" \/ keys \/ Len(list) = 0)
  /\ UNCHANGED <<phase, keys, sections, frozen, seal, trailer, digestOk, sealOk,
                chunks, accepted, done>>

\* The reader recomputes the digest over the sections it read and compares its
\* claims with the trailer's. Then the seal, where the file has one: a file
\* with no seal has nothing to check, which is not the same as a seal that
\* checks.
CheckFile ==
  /\ readerSeen # <<>>
  /\ ~digestOk
  /\ ~sealOk
  /\ digestOk' = (trailer /\ Claims(readerSeen) = Claims(sections))
  /\ sealOk' =
       \/ /\ SealBug # "sealBeforeDigest"
          /\ ~seal.signed
       \/ /\ SealBug # "sealBeforeDigest"
          /\ SealBug # "unsealedBeforeDigest"
          /\ seal.signed
          /\ SealMessage(readerSeen) = SealMessage(seal.covered)
       \/ /\ SealBug = "sealBeforeDigest"
          /\ seal.signed
       \/ /\ SealBug = "unsealedBeforeDigest"
          /\ ~seal.signed
  /\ UNCHANGED <<phase, keys, sections, frozen, seal, trailer, readerSeen,
                chunks, accepted, done>>

\* The reader accepts a file only when the digest checks and the seal, where
\* there is one, does; the planted bugs accept on the seal alone, or on no seal
\* at all, without a digest.
Accept ==
  /\ ~done
  /\ sealOk
  /\ (SealBug \in {"sealBeforeDigest", "unsealedBeforeDigest"} \/ digestOk)
  /\ accepted' = TRUE
  /\ done' = TRUE
  /\ UNCHANGED <<phase, keys, sections, frozen, seal, trailer, readerSeen,
                digestOk, sealOk, chunks>>

\* A payload chunk's tag verifies. The plaintext it protects may be released
\* only afterwards, unless the planted bug drops the check.
VerifyChunk(i) ==
  /\ i \in 1..CHUNKS
  /\ chunks[i][1] = FALSE
  /\ chunks' = [chunks EXCEPT ![i] = <<TRUE, chunks[i][2]>>]
  /\ UNCHANGED <<phase, keys, sections, frozen, seal, trailer, readerSeen,
                digestOk, sealOk, accepted, done>>

ReleaseChunk(i) ==
  /\ i \in 1..CHUNKS
  /\ chunks[i][2] = FALSE
  /\ (chunks[i][1] \/ SealBug = "releaseBeforeVerify")
  /\ chunks' = [chunks EXCEPT ![i] = <<chunks[i][1], TRUE>>]
  /\ UNCHANGED <<phase, keys, sections, frozen, seal, trailer, readerSeen,
                digestOk, sealOk, accepted, done>>

\* The read ends without acceptance: a refused file.
Refuse ==
  /\ ~done
  /\ readerSeen # <<>>
  /\ ~accepted
  /\ done' = TRUE
  /\ UNCHANGED <<phase, keys, sections, frozen, seal, trailer, readerSeen,
                digestOk, sealOk, chunks, accepted>>

\* A read that ended does nothing more.
Done ==
  /\ done
  /\ UNCHANGED vars

Next ==
  \/ PrepareKeys
  \/ WriteSection
  \/ FreezeClaims
  \/ SealClaims
  \/ Publish
  \/ \E list \in SectionLists : ReadSections(list)
  \/ CheckFile
  \/ Accept
  \/ Refuse
  \/ Done
  \/ \E i \in 1..CHUNKS : VerifyChunk(i)
  \/ \E i \in 1..CHUNKS : ReleaseChunk(i)

Spec == Init /\ [][Next]_vars

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ phase \in {"keys", "writing", "frozen", "written"}
  /\ keys \in BOOLEAN
  /\ sections \in SectionLists
  /\ frozen \in BOOLEAN
  /\ seal \in {NoSeal} \cup {SealOver(list) : list \in SectionLists}
  /\ trailer \in BOOLEAN
  /\ readerSeen \in SectionLists
  /\ digestOk \in BOOLEAN
  /\ sealOk \in BOOLEAN
  /\ chunks \in [1..CHUNKS -> BOOLEAN \X BOOLEAN]
  /\ accepted \in BOOLEAN
  /\ done \in BOOLEAN

\* 1. A seal is made only over frozen claims: what it covers is what the file
\* publishes, so no section written later can be outside it.
INV_SealAfterClaims ==
  seal.signed => frozen

\* 1b. The trailer, which counts a section, is published only after one.
INV_TrailerAfterSections ==
  trailer => Len(sections) > 0

\* 2. The key is unwrapped before any section is read or written.
INV_KeysBeforeFirstByte ==
  (Len(sections) > 0 \/ Len(readerSeen) > 0) => keys

\* 3. Acceptance needs the verified seal, and, where the file has one, the
\* recomputed digest as well: a file with no seal still needs its digest.
INV_AcceptedNeedsBoth ==
  accepted => digestOk /\ sealOk

\* 4. No plaintext chunk is released before its tag verified.
INV_NoReleaseUnverified ==
  \A i \in 1..CHUNKS : chunks[i][2] => chunks[i][1]

\* 5. An accepted file's sections are the writer's, in order, its claims were
\* frozen before they were published, and its seal, where it has one, covers
\* exactly those claims: what an import that trusts an accepted file relies on.
\* It follows from the digest alone, because `Claims` names the section list
\* itself (`BackupSeal.message_injective` proves the real encoding has that
\* property), so a reader that accepts on the seal alone, or on no seal at all,
\* violates it.
INV_AcceptedIsSound ==
  accepted =>
    /\ readerSeen = sections
    /\ frozen
    /\ trailer
    /\ (~seal.signed \/ seal.covered = sections)

====
