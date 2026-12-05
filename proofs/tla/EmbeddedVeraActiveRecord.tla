---- MODULE EmbeddedVeraActiveRecord ----
\* The story, in plain words.
\*
\* A backup's host keeps the address its active device moved to in a record
\* file, host-active.json, in the node's directory (crates/engine/
\* vera-embedded/src/host/active.rs). Each time the backup is told a new
\* address, a call of HostedNode::active_moved replaces the record: it
\* creates a staged file, writes the new record into it, and renames it
\* over the record (active::store, through Staged::open and
\* Staged::publish). A rename replaces the record in one step, so a reader
\* sees the old record or the new one.
\*
\* Two calls of active_moved may run at once: each takes the host by a
\* shared reference and writes on a blocking thread of its own. The machine
\* may also crash at any moment, and the next start reads the record.
\*
\* Who acts:
\*   * two writers, w1 and w2, each replacing the record once with a record
\*     of its own: open a staged file (creating it, or emptying the file
\*     already there under that name), write the bytes in two steps, rename
\*     the staged file over the record;
\*   * a crash, which stops both writers wherever they are.
\*
\* What a file is: the directory maps names to files, and a writer keeps
\* writing to the file it opened even after a rename gives it another name.
\* So a writer whose staged file another writer renamed over the record
\* writes into the record itself.
\*
\* What must never happen:
\*   1. the record holds anything but one whole record, at any moment,
\*      a crash included - INV_RecordWhole;
\*   2. a writer fails, because the staged file it means to rename is gone -
\*      INV_WritesSucceed.
\*
\* The Rust code the guard models:
\*   OwnStaging  crates/engine/vera-embedded/src/host/active.rs Staged::open,
\*               which names each write's staged file by the process's
\*               write count (WRITES), so no other write opens, empties or
\*               renames it.
\* Regressions, each failing with the guard reverted (one staged name for
\* every write): crates/engine/vera-embedded/src/host/active.rs tests
\* overlapping_writes_each_publish_a_whole_record, and
\* a_stored_record_is_read_back_and_an_unfinished_write_leaves_the_old_one
\* for a crash before the rename.

EXTENDS Naturals

CONSTANTS
  OwnStaging \* TRUE: every write stages its record in a file of its own

Writers == {"w1", "w2"}   \* the two calls of active_moved
Files == 1..3             \* the record's first file and one per writer
NoFile == 0               \* a name that holds no file

\* What a file holds: whose bytes ("none" for nothing, "old" for the record
\* there before), and how far: empty, part written, whole, or torn (one
\* writer's bytes over another's).
Contents == [who : {"none", "old"} \cup Writers,
             st : {"empty", "partial", "whole", "torn"}]
Empty == [who |-> "none", st |-> "empty"]   \* a file just created or emptied
Torn == [who |-> "none", st |-> "torn"]     \* bytes of two writers mixed

\* The name a writer stages its record under: its own, or one name shared
\* by every writer without OwnStaging.
Staging(w) == IF OwnStaging THEN w ELSE "shared"
Names == {"w1", "w2", "shared"}             \* every staged name there is

VARIABLES
  pc,       \* each writer's step: idle, opened, writing, written, done, failed
  handle,   \* the file each writer opened, or NoFile
  dir,      \* the staged names in the directory and the file each holds
  record,   \* the file the record's name holds
  content,  \* what each file holds
  next,     \* the next file a create makes
  crashed   \* TRUE once the machine crashed

vars == <<pc, handle, dir, record, content, next, crashed>> \* all of them

TypeOK ==
  /\ pc \in [Writers -> {"idle", "opened", "writing", "written", "done",
                         "failed"}]                     \* each one's step
  /\ handle \in [Writers -> Files \cup {NoFile}]        \* an open file or none
  /\ dir \in [Names -> Files \cup {NoFile}]             \* staged names
  /\ record \in Files                                   \* the record's file
  /\ content \in [Files -> Contents]                    \* what each holds
  /\ next \in 1..4                                      \* files made so far
  /\ crashed \in BOOLEAN                                \* a flag

Init ==
  /\ pc = [w \in Writers |-> "idle"]                    \* nobody wrote yet
  /\ handle = [w \in Writers |-> NoFile]                \* nothing is open
  /\ dir = [n \in Names |-> NoFile]                     \* nothing is staged
  /\ record = 1                                         \* the record's file
  /\ content = [f \in Files |->                         \* holds the old one
                  IF f = 1 THEN [who |-> "old", st |-> "whole"] ELSE Empty]
  /\ next = 2                                           \* the next new file
  /\ crashed = FALSE                                    \* the machine runs

\* A writer opens its staged name for writing: a file already there is
\* emptied and shared with whoever opened it before, and otherwise a new
\* file is made (File::create).
Open(w) ==
  /\ ~crashed /\ pc[w] = "idle"                         \* its turn to open
  /\ IF dir[Staging(w)] # NoFile
       THEN /\ handle' = [handle EXCEPT ![w] = dir[Staging(w)]] \* that file
            /\ content' = [content EXCEPT ![dir[Staging(w)]] = Empty] \* emptied
            /\ UNCHANGED <<dir, next>>                  \* no new file
       ELSE /\ handle' = [handle EXCEPT ![w] = next]    \* a new file
            /\ dir' = [dir EXCEPT ![Staging(w)] = next] \* under its name
            /\ content' = [content EXCEPT ![next] = Empty] \* empty
            /\ next' = next + 1                         \* one more file
  /\ pc' = [pc EXCEPT ![w] = "opened"]                  \* it opened
  /\ UNCHANGED <<record, crashed>>

\* The writer writes the first part of its bytes from the start of its
\* file: over another writer's bytes, the file is torn.
WriteStart(w) ==
  /\ ~crashed /\ pc[w] = "opened"                       \* opened, unwritten
  /\ content' = [content EXCEPT ![handle[w]] =
       IF @ = Empty THEN [who |-> w, st |-> "partial"] ELSE Torn] \* its part
  /\ pc' = [pc EXCEPT ![w] = "writing"]                 \* half written
  /\ UNCHANGED <<handle, dir, record, next, crashed>>

\* The writer writes the rest and syncs the file: whole if the file still
\* holds its own first part, torn if another writer emptied or wrote it.
WriteEnd(w) ==
  /\ ~crashed /\ pc[w] = "writing"                      \* half written
  /\ content' = [content EXCEPT ![handle[w]] =
       IF @ = [who |-> w, st |-> "partial"]
         THEN [who |-> w, st |-> "whole"]               \* its whole record
         ELSE Torn]                                     \* or mixed bytes
  /\ pc' = [pc EXCEPT ![w] = "written"]                 \* written
  /\ UNCHANGED <<handle, dir, record, next, crashed>>

\* The writer renames its staged name over the record: the record's name
\* then holds that file. A staged name another writer already renamed
\* holds no file, and the rename fails.
Rename(w) ==
  /\ ~crashed /\ pc[w] = "written"                      \* written, staged
  /\ IF dir[Staging(w)] # NoFile
       THEN /\ record' = dir[Staging(w)]                \* the record is it
            /\ dir' = [dir EXCEPT ![Staging(w)] = NoFile] \* name moved
            /\ pc' = [pc EXCEPT ![w] = "done"]          \* and it is done
       ELSE /\ pc' = [pc EXCEPT ![w] = "failed"]        \* nothing to rename
            /\ UNCHANGED <<record, dir>>
  /\ UNCHANGED <<handle, content, next, crashed>>

\* The machine crashes: no writer takes another step, and the files stay
\* as they are for the next start to read.
Crash ==
  /\ ~crashed                                           \* it ran
  /\ crashed' = TRUE                                    \* it stopped
  /\ UNCHANGED <<pc, handle, dir, record, content, next>>

Next ==
  \/ \E w \in Writers : Open(w) \/ WriteStart(w) \/ WriteEnd(w) \/ Rename(w)
  \/ Crash                                              \* at any moment

Spec == Init /\ [][Next]_vars                           \* safety only

\* ---- What must hold ----

\* The record holds one whole record: the old one or one writer's.
INV_RecordWhole == content[record].st = "whole"

\* No writer fails to publish its record.
INV_WritesSucceed == \A w \in Writers : pc[w] # "failed"

====
