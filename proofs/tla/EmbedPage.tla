---- MODULE EmbedPage ----
\* The story: a node owes many chunks a vector. Their notes are a log, oldest
\* first. A page takes the first few notes, asks the model for their vectors,
\* stores the ones it gets, and takes the notes it dealt with off the head. Not
\* every chunk goes well. The model may refuse a text: it answers, but not with
\* a vector, and it would refuse it again. A vector may be unstorable: the
\* index wants another length. And the model may be down for a while: then it
\* answers nothing, the page ends without writing, and the next one asks for the
\* texts behind that request first. If it goes down after it answered some of
\* the page's requests, the page writes what it got, and the texts of the
\* request it left unanswered go to the tail with the failed ones.
\*
\* A chunk that failed is skipped by the pages after it until its retry is due,
\* so the pages ask the chunks behind it. That skip set is cleared by a sweep,
\* which comes on its own deadline whatever the pages are doing, and by a due
\* retry: either can come between any two pages, as often as it comes. So the
\* order a page asks in is what makes it reach a chunk it has never asked. A
\* page asks the chunks that never failed before the chunks that failed before,
\* since a sweep can clear the skip set and put the failed ones in front again.
\*
\* A request carries many texts, and one refused text fails them all, so the
\* page asks again for smaller and smaller parts until it knows which text is
\* refused. That costs requests, so a page finds at most `Budget` refused texts
\* and leaves the rest of its notes untried. The refused and unstorable chunks
\* stay owed at the log's tail, behind the untried ones.
\*
\* Who acts: writers that append notes; the drain, a page at a time; the model,
\* which is down at most MaxDown times; the retry timer.
\*
\* What must never happen: a chunk the model would answer, and whose vector can
\* be stored, never gets it, because refused texts in front of it stop every
\* page or come back to the head each time, or because two chunks with
\* unstorable vectors in one page keep it from ever committing. And a chunk
\* that has no vector is never dropped from the log.
\*
\* Code it models:
\*   crates/database/db/src/chunk/embed/plan.rs    read (a page from the head, the skipped
\*                                                 read past and carried)
\*   crates/database/db/src/owed/health.rs         Health::stuck (what a page retries, and the
\*                                                 skip set a Retry clears)
\*   crates/database/db/src/chunk/embed/pace.rs    Pace::down, Pace::order (where the next page starts asking)
\*   crates/database/db/src/chunk/embed/ask.rs     ask (fresh before retried, Page: refused and
\*                                                 untried, Down, and Cut: unanswered after an
\*                                                 answer, kept as failed)
\*   crates/database/db/src/chunk/embed/apply.rs   apply, write (a savepoint per chunk, the
\*                                                 untried carried ahead of the failed)
\*   crates/engine/datastore/src/txn.rs            AttemptScopedTxn::set_savepoint,
\*                                                 rollback_to_savepoint (the savepoints of a
\*                                                 transaction that may run again)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  Refused,     \* chunks whose text the model refuses
  Unstorable,  \* chunks whose vector can't be stored
  Good,        \* chunks that get a vector when asked for
  First,       \* the notes in the log when the drain starts, oldest first
  Size,        \* how many notes a page takes
  Budget,      \* how many refused texts a page finds before it stops asking
  MaxDown,     \* how many times the model may be down
  OnDown,      \* "Keep": notes the model left unanswered stay owed | "Drop": the page takes them off (the bug)
  OnRefused,   \* "Carry": a refused text goes behind the others | "Stop": it ends the page as a model that is down does (the bug)
  Order,       \* "UntriedFirst": the untried stay ahead of the failed | "FailedFirst" (the bug)
  OnUnstored,  \* "Savepoint": only that chunk's write is undone | "LeaveOut": the page is, and the next one leaves the chunk out (the bug)
  Skip,        \* "On": a chunk that failed is skipped until its retry | "Off": every page asks it again (the bug)
  Retried      \* "Last": a page asks the chunks that never failed first | "InPlace": in the order they came (the bug)

\* Every chunk is of one kind.
Chunks == Refused \cup Unstorable \cup Good
\* A page takes notes, and may find refused texts.
ASSUME Size \in Nat /\ Size >= 1 /\ Budget \in Nat /\ Budget >= 1 /\ MaxDown \in Nat
\* Each switch takes one of its values.
ASSUME OnRefused \in {"Carry", "Stop"} /\ Order \in {"UntriedFirst", "FailedFirst"}
ASSUME OnUnstored \in {"Savepoint", "LeaveOut"} /\ OnDown \in {"Keep", "Drop"}
\* Page asks the chunks that never failed before those that did, or (the bug) in place.
ASSUME Skip \in {"On", "Off"} /\ Retried \in {"Last", "InPlace"}
\* What stands for no chunk.
ASSUME "none" \notin Chunks

VARIABLES
  log,        \* the notes, oldest first
  later,      \* chunks a writer has still to write
  has,        \* chunks that hold their vector
  downs,      \* how many times the model was down
  after,      \* the last chunk of the request the model left unanswered, or "none"
  left,       \* the chunk the next page leaves out, with the bug
  stuck,      \* the chunks that failed and wait for their retry
  failedOnce  \* the chunks that have failed at least once, which a page therefore asks last

\* Every variable.
vars == <<log, later, has, downs, after, left, stuck, failedOnce>>

\* What a sequence holds.
Range(s) == {s[i] : i \in 1..Len(s)}

\* The first notes are there, the other chunks are written later.
Init ==
  /\ log = First                         \* the notes it starts with
  /\ later = Chunks \ Range(First)       \* the chunks to come
  /\ has = {} /\ downs = 0 /\ left = {}  \* nothing done yet
  /\ after = "none"                      \* and nothing unanswered
  /\ stuck = {}                          \* nothing failed yet
  /\ failedOnce = {}                     \* and so nothing has failed once either

\* A write commits a chunk and its note.
Write(c) ==
  /\ c \in later                         \* a chunk to come
  /\ later' = later \ {c}                \* is written,
  /\ log' = Append(log, c)               \* and owed
  /\ UNCHANGED <<has, downs, after, left, stuck, failedOnce>>

\* The smaller of two numbers.
Min(a, b) == IF a <= b THEN a ELSE b
\* Whether a page skips c.
IsStuck(c) == c \in stuck
NotStuck(c) == c \notin stuck
\* How many notes a page reads: up to Size it does not skip.
Read == IF Len(SelectSeq(log, NotStuck)) <= Size THEN Len(log)
        ELSE CHOOSE k \in 1..Len(log) :
               /\ Len(SelectSeq(SubSeq(log, 1, k), NotStuck)) = Size
               /\ log[k] \notin stuck
\* The page's notes, those it reads past, and those behind it.
Head1 == SelectSeq(SubSeq(log, 1, Read), NotStuck)
Skipped == SelectSeq(SubSeq(log, 1, Read), IsStuck)
Behind == SubSeq(log, Read + 1, Len(log))
\* What a page newly finds failing stays skipped, unless (the bug) it is not.
Stick(cs) == IF Skip = "On" THEN stuck \cup cs ELSE stuck

\* The page's notes in the order they came, rotated: those behind the unanswered
\* request first, so it can't hold them up, and that request last.
Rotated ==
  LET at == {i \in 1..Len(Head1) : Head1[i] = after}
  IN IF at = {} THEN Head1
     ELSE LET i == CHOOSE i \in at : TRUE
          IN SubSeq(Head1, i + 1, Len(Head1)) \o SubSeq(Head1, 1, i)

\* Whether a chunk never failed, so a page asks it before the ones that did.
Fresh(c) == c \notin failedOnce
\* Whether a chunk failed before, so a page asks it after the ones that never did.
Old(c) == c \in failedOnce

\* The page's notes in the order it asks for them: the chunks that never failed
\* first, then those that did, each part keeping the rotation above. The bug
\* keeps the order they came in, so a chunk that keeps failing in front stops
\* every page before it reaches a chunk it has never asked.
Asked == IF Retried = "Last" THEN SelectSeq(Rotated, Fresh) \o SelectSeq(Rotated, Old)
         ELSE Rotated

\* The refused texts among the first n notes of s.
RefusedIn(s, n) == Cardinality({i \in 1..n : s[i] \in Refused})
\* How many notes of s a page tries: it stops once it found Budget refused texts.
Tried(s) == LET stops == {n \in 1..Len(s) : RefusedIn(s, n) = Budget}
            IN IF stops = {} THEN Len(s) ELSE CHOOSE n \in stops : \A m \in stops : n <= m

\* Whether a chunk of the page has no vector to show after it.
Fails(c) == c \in Refused \cup Unstorable

\* A page the model answers. The tried chunks that go well get their vectors
\* and leave the log, the others go to its tail, behind the untried.
Page ==
  /\ Head1 # <<>>                        \* something is owed and not skipped
  /\ ~(OnRefused = "Stop" /\ Asked[1] \in Refused)   \* the bug: a refused text first ends the page
  /\ LET n == Tried(Asked)                           \* how far it asks
         tried == SubSeq(Asked, 1, n)                \* what it asked for
         untried == SubSeq(Asked, n + 1, Len(Asked)) \* what it did not get to
         failed == SelectSeq(tried, Fails)           \* those that stay owed
         bad == {c \in Range(tried) : c \in Unstorable \ left}   \* unstorable ones it would write
     IN IF OnUnstored = "LeaveOut" /\ bad # {}
        THEN \* the bug: nothing is written, and the next page leaves one of them out
             /\ left' = {CHOOSE c \in bad : TRUE}
             /\ UNCHANGED <<log, has, stuck, failedOnce>>
        ELSE /\ has' = has \cup {c \in Range(tried) : ~Fails(c)}
             /\ log' = IF Order = "UntriedFirst"
                       THEN Behind \o untried \o Skipped \o failed   \* tried last, asked last
                       ELSE failed \o untried \o Skipped \o Behind   \* the bug: the failed stay in front
             /\ left' = {}
             /\ stuck' = Stick(Range(failed))   \* skipped until their retry
             /\ failedOnce' = failedOnce \cup Range(failed)   \* they failed once, whether or not a page skips them
  /\ after' = "none"                      \* the model answered
  /\ UNCHANGED <<later, downs>>

\* The model is down: it does not answer the page's first request, of any length.
\* The page stops, the log stays as it is, and the next page asks past that request.
Down ==
  /\ Head1 # <<>> /\ downs < MaxDown     \* a page that could run, while the model may be down
  /\ downs' = downs + 1
  /\ \E n \in 1..Len(Asked) : after' = Asked[n]   \* the last chunk it asked for
  /\ log' = IF OnDown = "Keep" THEN log ELSE Behind \o Skipped   \* as it was, or (the bug) without the page's notes
  /\ UNCHANGED <<later, has, left, stuck, failedOnce>>

\* The model answers the page's requests up to the m-th note, then is down for the
\* request that runs to the j-th. The page writes what it got. The notes of that
\* request go to the tail with the failed ones, or (the bug) off the log, and the
\* next page asks past them.
Cut ==
  /\ Head1 # <<>> /\ downs < MaxDown     \* a page that could run, while the model may be down
  /\ OnUnstored = "Savepoint"            \* the LeaveOut bug is Page's to show
  /\ ~(OnRefused = "Stop" /\ Asked[1] \in Refused)   \* as in Page
  /\ \E m \in 1..(Tried(Asked) - 1), j \in 1..Len(Asked) :
       /\ m < j                                        \* it answered some, then one request went unanswered
       /\ LET answered == SubSeq(Asked, 1, m)             \* what it got
              lost == SubSeq(Asked, m + 1, j)             \* the request it left unanswered
              untried == SubSeq(Asked, j + 1, Len(Asked)) \* what it did not get to
              failed == SelectSeq(answered, Fails)        \* answered, but stays owed
              owed == IF OnDown = "Keep" THEN failed \o lost ELSE failed   \* the bug drops the lost
          IN /\ has' = has \cup {c \in Range(answered) : ~Fails(c)}   \* the good answered chunks get vectors
             /\ log' = IF Order = "UntriedFirst"
                       THEN Behind \o untried \o Skipped \o owed   \* the untried stay ahead
                       ELSE owed \o untried \o Skipped \o Behind   \* the bug: what failed stays in front
             /\ stuck' = Stick(Range(owed))   \* the unanswered fail too, until their retry
             /\ failedOnce' = failedOnce \cup Range(owed)   \* they failed once, whether or not a page skips them
             /\ after' = Asked[j]                          \* the next page asks past it
  /\ downs' = downs + 1                   \* the model was down once more
  /\ UNCHANGED <<later, left>>

\* A sweep or a due retry comes: the skip set is cleared, at any time, between
\* any two pages, as often as it comes, so the failed chunks are asked again.
Retry ==
  /\ stuck # {}                          \* something waits for its retry
  /\ stuck' = {}                         \* nothing is skipped
  /\ UNCHANGED <<log, later, has, downs, after, left, failedOnce>>

\* Any one step happens next.
Next == Page \/ Down \/ Cut \/ Retry \/ \E c \in Chunks : Write(c)

\* The drain keeps going, and every chunk to come is written.
Spec == Init /\ [][Next]_vars /\ WF_vars(Page) /\ WF_vars(Retry) /\ \A c \in Chunks : WF_vars(Write(c))

\* Every chunk written and without a vector is in the log.
INV_StaysOwed == \A c \in Chunks \ later : c \in has \/ c \in Range(log)

\* A chunk that can't get a vector never holds one.
INV_OnlyGood == has \subseteq Good

\* Every chunk that can get a vector gets it in the end.
PROP_GoodEmbedded == \A c \in Good : <>(c \in has)
====
