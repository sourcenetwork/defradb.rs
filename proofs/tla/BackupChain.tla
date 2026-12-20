---- MODULE BackupChain ----
\* The story, in plain words.
\*
\* A backup chain is a list of backup files read in order: a full backup, then
\* incrementals taken after it. Each file's header says what it is: `full` or
\* `incremental`, and an incremental names its parents by trailer CID, the
\* files it builds on, full backup first. A file also names the collections it
\* covers and the node that made it; every file of one chain covers the same
\* collections and comes from one node.
\*
\* `defradb backup verify --chain` and an import read a list of files in order
\* and must refuse a list that is not one chain: a first file that is not
\* full, a later file that is full, a file whose parents are not exactly the
\* files before it (a gap, a swap, an extra), or a file from another node.
\*
\* The list's order is the chain: file i (1-based) builds on files 1..i-1 and
\* nothing else. A file that names a parent after it, or skips one, is not in
\* that order as a chain.
\*
\* What must never happen: a list a verifier accepts that is not one chain -
\* INV_AcceptedIsChain. Whoever imports a chain verifies it first and trusts
\* that, so an accepted list that is not a chain restores files out of order
\* (an incremental before its parent) or mixes two nodes.
\*
\* The guards, each with a RED configuration that breaks one:
\*   - the first file is full, and only it (Red_NoKindCheck): without the kind
\*     check, a list starting with an incremental, whose parents are empty
\*     because there is nothing before it, passes as a chain.
\*   - a later file's parents are exactly the files before it, in order
\*     (Red_NoParentCheck): without it, an incremental naming no parent passes
\*     as a chain and imports before the data it builds on.
\*   - that equality is with the whole prefix, not mere membership
\*     (Red_LooseParents): a list with a gap (file 3 naming only file 1)
\*     passes, and an import meets a file whose parent is not imported.
\*
\* What is abstracted: the files' contents, the trailer that names each, and
\* the CID lists themselves; a file's parents are named by position, so a file
\* that names the same parents in another order is the same list. Left out:
\* node and collections, which are the same equality over another field and
\* follow the first file's, not the prefix's.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_check/verify.rs Verifier::chain;
\*   crates/database/db/src/backup/car_import/restore.rs header (the import's
\*     parent check); crates/database/db/src/backup/car_import/record.rs
\*     imported, imported_trailer (the record a completed import leaves).

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  \* "none": the contract's checks | "noKindCheck": the full/incremental rule
  \* is skipped | "noParentCheck": the parents rule is skipped |
  \* "looseParents": parents need only be earlier files, not all of them.
  \* Which planted bug this run checks.
  VerifyBug

\* Every kind a file's header can name.
Kinds == {"full", "incremental"}

\* The most files a run writes.
MAXFILES == 4

VARIABLES
  files,    \* the list, in the order it is read: each a [kind, parents]
  phase,    \* "writing" the list grows, "verifying" it is checked, "done"
  accepted \* the verifier accepted the list

\* A file's kind is one of the two, and its parents are positions of earlier
\* files: the writer can only name a file already written.
FileOK(list) ==
  \A i \in 1..Len(list) :
    /\ list[i].kind \in Kinds
    /\ \A j \in 1..Len(list[i].parents) : list[i].parents[j] \in 1..(i - 1)

\* The list is one chain: the first file is full and names no parent, every
\* later one is an incremental naming exactly the files before it, in order.
IsChain(list) ==
  /\ Len(list) >= 1
  /\ list[1].kind = "full"
  /\ list[1].parents = <<>>
  /\ \A i \in 2..Len(list) :
       /\ list[i].kind = "incremental"
       /\ list[i].parents = [j \in 1..(i - 1) |-> j]

\* The kind rule: the first file is full, every later one an incremental.
KindsOK(list) ==
  /\ list[1].kind = "full"
  /\ \A i \in 2..Len(list) : list[i].kind = "incremental"

\* The exact-parents rule: the first file names none, every later one names
\* exactly the files before it, in order.
ExactParentsOK(list) ==
  /\ list[1].parents = <<>>
  /\ \A i \in 2..Len(list) : list[i].parents = [j \in 1..(i - 1) |-> j]

\* The loose-parents rule: the first file names none, every later one names
\* only earlier files, a gap allowed - what an exact rule degraded to
\* membership accepts.
LooseParentsOK(list) ==
  /\ list[1].parents = <<>>
  /\ \A i \in 2..Len(list) :
       \A j \in 1..Len(list[i].parents) : list[i].parents[j] \in 1..(i - 1)

\* Whether `list` is one chain as far as this run's verifier looks.
Accepts(list) ==
  CASE VerifyBug = "none" -> KindsOK(list) /\ ExactParentsOK(list)
    [] VerifyBug = "noKindCheck" -> ExactParentsOK(list)
    [] VerifyBug = "noParentCheck" -> KindsOK(list)
    [] VerifyBug = "looseParents" -> KindsOK(list) /\ LooseParentsOK(list)

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ Len(files) <= MAXFILES
  /\ FileOK(files)
  /\ phase \in {"writing", "verifying", "done"}
  /\ accepted \in BOOLEAN

vars == <<files, phase, accepted>>

Init ==
  /\ files = <<>>
  /\ phase = "writing"
  /\ accepted = FALSE

\* Every sequence of at most `Len(files)` earlier positions: the parents a
\* careless caller could name, a gap or a swap included.
ParentLists(n) ==
  UNION { [1..k -> 1..n] : k \in 0..n }

\* A file is written: after the last one, with any kind and any earlier files as
\* parents, so the model covers the lists a careless caller hands a verifier,
\* not only the ones a careful writer makes.
Write(kind, parents) ==
  /\ phase = "writing"
  /\ Len(files) < MAXFILES
  /\ kind \in Kinds
  /\ parents \in ParentLists(Len(files))
  /\ files' = Append(files, [kind |-> kind, parents |-> parents])
  /\ UNCHANGED <<phase, accepted>>

\* The writing stops: a non-empty list is ready to be verified.
Ready ==
  /\ phase = "writing"
  /\ Len(files) >= 1
  /\ phase' = "verifying"
  /\ UNCHANGED <<files, accepted>>

\* The verifier reads the list: it accepts it when its checks pass.
Verify ==
  /\ phase = "verifying"
  /\ accepted' = Accepts(files)
  /\ phase' = "done"
  /\ UNCHANGED files

Done == phase = "done" /\ UNCHANGED vars

Next ==
  \/ \E kind \in Kinds : \E parents \in ParentLists(Len(files)) : Write(kind, parents)
  \/ Ready
  \/ Verify
  \/ Done

Spec == Init /\ [][Next]_vars

\* A list the verifier accepted is one chain: what an import that trusts the
\* verification relies on.
INV_AcceptedIsChain ==
  accepted => IsChain(files)

====
