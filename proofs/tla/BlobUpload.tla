---- MODULE BlobUpload ----
\* The story.
\*
\* A client has a big value and sends it to a node in parts. The node cuts and
\* stores the bytes as they come and counts how many it took. The connection can
\* drop in the middle of a part: the client then asks the node how far it got
\* and goes on from there. When every byte is in, the client commits, and the
\* node writes down who uploaded the value. Only then may a document name the
\* value by its hash, and only a document written by the same person.
\*
\* Who acts: one uploading client, which may also send parts by mistake (twice,
\* out of order, too long); the node, which ends an upload nobody touches and
\* may restart; and writers, one of whom is not the uploader.
\*
\* What can happen: a part stops halfway; two parts of one upload arrive at
\* once; a part starts at the wrong byte or runs past the end; a commit comes
\* early, or twice; the client gives up; the node restarts and forgets the
\* uploads that were still open.
\*
\* What must never happen:
\*   - the bytes the node took are not the value's first bytes in order: one is
\*     missing, doubled, or past the end (INV_TakenIsAPrefix);
\*   - an upload commits a value it does not hold whole (INV_CommittedIsWhole);
\*   - one upload commits twice (INV_CommitsOnce);
\*   - a document names a value its writer did not upload (INV_OnlyTheUploader);
\*   - an upload ends for idleness while a part is still arriving
\*     (INV_BusyIsNotIdle).
\* What must happen: a client that keeps going gets its value committed, however
\* often its connection drops, as long as it stops dropping some day
\* (LIVE_Commits).
\*
\* The guards:
\*   - CheckOffset: a part is taken only if it starts where the node is;
\*   - OneAtATime: a part is refused while another part of the upload arrives;
\*   - CheckEnd: a part that runs past the declared size is refused;
\*   - WholeOnly: a commit is refused until every byte is in;
\*   - CommitOnce: a second commit is refused;
\*   - OwnRecord: a document names a value only through its writer's own record;
\*   - BusyStays: an upload with a part arriving is never idle.
\*
\* Code it models:
\*   crates/database/db/src/write/blob_writer.rs   BlobWriter::write and
\*     BlobWriter::received (`Take`), BlobWriter::finish_upload (`Commit`)
\*   crates/database/db/src/write/blob_upload.rs   BlobUploads::part (`Begin`,
\*     `Drop`, `EndPart`), BlobUploads::commit (`Commit`), BlobUploads::abort
\*     (`Abort`), BlobUploads::end_idle (`Idle`)
\*   crates/database/db/src/write/blob_claim.rs    claim_blobs (`Name`)
\*
\* The bytes are only their positions, 1 to Size. How they are cut is
\* PieceCutting.tla's, and how a piece is stored is PieceStore.tla's.

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  Size,         \* how many bytes the value has, as the upload declared
  Drops,        \* how many times the connection may drop
  Restarts,     \* how many times the node may restart
  Mistakes,     \* TRUE: the client may send any part, not just the right one
  Uploader,     \* who uploads the value
  Writers,      \* everyone who writes documents, the uploader among them
  CheckOffset,  \* TRUE: a part must start where the node is (the guard)
  OneAtATime,   \* TRUE: one part of an upload at a time (the guard)
  CheckEnd,     \* TRUE: a part must end inside the declared size (the guard)
  WholeOnly,    \* TRUE: a commit needs every byte (the guard)
  CommitOnce,   \* TRUE: an upload commits once (the guard)
  OwnRecord,    \* TRUE: a value is named through one's own record (the guard)
  BusyStays     \* TRUE: an upload taking a part does not end as idle (the guard)

\* There is a value, and the uploader is one of the writers.
ASSUME Size >= 1 /\ Uploader \in Writers
\* The switches are yes-or-no.
ASSUME {Mistakes, CheckOffset, OneAtATime, CheckEnd, WholeOnly, CommitOnce,
        OwnRecord, BusyStays} \subseteq BOOLEAN

VARIABLES
  state,      \* the upload: "open", "committed", or "gone"
  taken,      \* the bytes the node took, in the order it took them
  parts,      \* the parts arriving now: the next byte and the last byte of each
  record,     \* who has a record of having uploaded the whole value
  named,      \* who wrote a document that names the value
  commits,    \* how many commits of this upload succeeded
  drops,      \* how many times the connection dropped so far
  restarts,   \* how many times the node restarted so far
  endedBusy   \* whether an upload ended as idle while a part was arriving

vars == <<state, taken, parts, record, named, commits, drops, restarts, endedBusy>>

\* At the start the upload is open and nothing has arrived.
Init == /\ state = "open"
        /\ taken = <<>>
        /\ parts = {}
        /\ record = {}
        /\ named = {}
        /\ commits = 0
        /\ drops = 0
        /\ restarts = 0
        /\ endedBusy = FALSE

\* Whether the node takes a part of the bytes `from` to `to`.
Accepts(from, to) ==
  /\ (CheckOffset => from = Len(taken) + 1)
  /\ (OneAtATime => parts = {})
  /\ (CheckEnd => to <= Size)

\* The client starts sending the bytes `from` to `to`. A careful client sends
\* the next bytes the node lacks and one part at a time; a careless one sends
\* anything, even one byte past the end. Two parts at once are the most tried.
Begin(from, to) ==
  /\ state = "open"
  /\ from <= to
  /\ Cardinality(parts) < 2
  /\ (~Mistakes => from = Len(taken) + 1 /\ to <= Size /\ parts = {})
  /\ Accepts(from, to)
  /\ parts' = parts \cup {[next |-> from, last |-> to]}
  /\ UNCHANGED <<state, taken, record, named, commits, drops, restarts, endedBusy>>

\* The node takes the next byte of a part. A part whose last byte is in is done.
\* The bound on `taken` only keeps the model finite when a guard is off.
Take(p) ==
  /\ state = "open"
  /\ Len(taken) <= Size
  /\ taken' = Append(taken, p.next)
  /\ parts' = (parts \ {p}) \cup
       (IF p.next = p.last THEN {} ELSE {[next |-> p.next + 1, last |-> p.last]})
  /\ UNCHANGED <<state, record, named, commits, drops, restarts, endedBusy>>

\* The connection drops in the middle of a part. What was taken stays taken.
Drop(p) ==
  /\ drops < Drops
  /\ drops' = drops + 1
  /\ parts' = parts \ {p}
  /\ UNCHANGED <<state, taken, record, named, commits, restarts, endedBusy>>

\* The client commits. The node writes the uploader's record.
Commit ==
  /\ IF CommitOnce THEN state = "open" ELSE state \in {"open", "committed"}
  /\ commits < 2
  /\ (WholeOnly => Len(taken) = Size)
  /\ (OneAtATime => parts = {})
  /\ state' = "committed"
  /\ record' = record \cup {Uploader}
  /\ commits' = commits + 1
  /\ UNCHANGED <<taken, parts, named, drops, restarts, endedBusy>>

\* The client gives the upload up. Parts still arriving are cut off.
Abort ==
  /\ Mistakes
  /\ state = "open"
  /\ state' = "gone"
  /\ parts' = {}
  /\ UNCHANGED <<taken, record, named, commits, drops, restarts, endedBusy>>

\* Nobody touched the upload for its idle age, so the node ends it.
Idle ==
  /\ Mistakes
  /\ state = "open"
  /\ (BusyStays => parts = {})
  /\ state' = "gone"
  /\ endedBusy' = (parts # {})
  /\ parts' = {}
  /\ UNCHANGED <<taken, record, named, commits, drops, restarts>>

\* The node restarts. An open upload lived in memory and is gone; a record was
\* stored and stays.
Restart ==
  /\ restarts < Restarts
  /\ restarts' = restarts + 1
  /\ state' = IF state = "open" THEN "gone" ELSE state
  /\ parts' = {}
  /\ UNCHANGED <<taken, record, named, commits, drops, endedBusy>>

\* Somebody writes a document that names the value by its hash.
Name(w) ==
  /\ (IF OwnRecord THEN w \in record ELSE record # {})
  /\ named' = named \cup {w}
  /\ UNCHANGED <<state, taken, parts, record, commits, drops, restarts, endedBusy>>

\* Everything that can happen next.
Next == \/ \E from, to \in 1..(Size + 1) : Begin(from, to)
        \/ \E p \in parts : Take(p) \/ Drop(p)
        \/ Commit \/ Abort \/ Idle \/ Restart
        \/ \E w \in Writers : Name(w)

\* Any run of those steps.
Spec == Init /\ [][Next]_vars

\* The same, where the client keeps sending and the node keeps taking.
LiveSpec == /\ Spec
            /\ WF_vars(\E from, to \in 1..(Size + 1) : Begin(from, to))
            /\ WF_vars(\E p \in parts : Take(p))
            /\ WF_vars(Commit)

\* The bytes taken are the value's first bytes, each once and in order.
INV_TakenIsAPrefix ==
  /\ Len(taken) <= Size
  /\ \A i \in 1..Len(taken) : taken[i] = i

\* A record says its owner uploaded the whole value, and the node has it whole.
INV_CommittedIsWhole == record # {} => taken = [i \in 1..Size |-> i]

\* One upload is committed at most once.
INV_CommitsOnce == commits <= 1

\* Only somebody who uploaded the value names it.
INV_OnlyTheUploader == named \subseteq record

\* No upload ended as idle while bytes were still arriving.
INV_BusyIsNotIdle == ~endedBusy

\* A careful client gets its value committed in the end.
LIVE_Commits == <>(state = "committed")
====
