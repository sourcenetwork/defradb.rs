---- MODULE EmbedPage ----
\* The story: a node owes many chunks a vector. Their notes are a log, oldest
\* first. A page takes the first few notes, asks the model for their vectors,
\* stores the ones it gets, and takes the notes it dealt with off the head. Not
\* every chunk goes well. The model may refuse a text: it answers, but not with
\* a vector, and it would refuse it again. A vector may be unstorable: the
\* index wants another length. And the model may be down for a while: then it
\* answers nothing, the page ends without writing, and the next one asks for the
\* texts behind that request first.
\*
\* A request carries many texts, and one refused text fails them all, so the
\* page asks again for smaller and smaller parts until it knows which text is
\* refused. That costs requests, so a page finds at most `Budget` refused texts
\* and leaves the rest of its notes untried. The refused and unstorable chunks
\* stay owed at the log's tail, behind the untried ones.
\*
\* Who acts: writers that append notes; the drain, a page at a time; the model,
\* which is down at most MaxDown times.
\*
\* What must never happen: a chunk the model would answer, and whose vector can
\* be stored, never gets it, because refused texts in front of it stop every
\* page or come back to the head each time, or because two chunks with
\* unstorable vectors in one page keep it from ever committing. And a chunk
\* that has no vector is never dropped from the log.
\*
\* Code it models:
\*   crates/database/db/src/chunk/embed/plan.rs    read (a page from the head)
\*   crates/database/db/src/chunk/embed/pace.rs    Pace::down, Pace::order (where the next page starts asking)
\*   crates/database/db/src/chunk/embed/ask.rs     ask (Page: refused and untried, Down)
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
  OnDown,      \* "Keep": a page the model left unanswered leaves the log alone | "Drop": it takes its notes off (the bug)
  OnRefused,   \* "Carry": a refused text goes behind the others | "Stop": it ends the page as a model that is down does (the bug)
  Order,       \* "UntriedFirst": the untried stay ahead of the failed | "FailedFirst" (the bug)
  OnUnstored   \* "Savepoint": only that chunk's write is undone | "LeaveOut": the page is, and the next one leaves the chunk out (the bug)

\* Every chunk is of one kind.
Chunks == Refused \cup Unstorable \cup Good
\* A page takes notes, and may find refused texts.
ASSUME Size \in Nat /\ Size >= 1 /\ Budget \in Nat /\ Budget >= 1 /\ MaxDown \in Nat
\* Each switch takes one of its values.
ASSUME OnRefused \in {"Carry", "Stop"} /\ Order \in {"UntriedFirst", "FailedFirst"}
ASSUME OnUnstored \in {"Savepoint", "LeaveOut"} /\ OnDown \in {"Keep", "Drop"}
\* What stands for no chunk.
ASSUME "none" \notin Chunks

VARIABLES
  log,    \* the notes, oldest first
  later,  \* chunks a writer has still to write
  has,    \* chunks that hold their vector
  downs,  \* how many times the model was down
  after,  \* the last chunk of the request the model left unanswered, or "none"
  left    \* the chunk the next page leaves out, with the bug

\* Every variable.
vars == <<log, later, has, downs, after, left>>

\* What a sequence holds.
Range(s) == {s[i] : i \in 1..Len(s)}

\* The first notes are there, the other chunks are written later.
Init ==
  /\ log = First                         \* the notes it starts with
  /\ later = Chunks \ Range(First)       \* the chunks to come
  /\ has = {} /\ downs = 0 /\ left = {}  \* nothing done yet
  /\ after = "none"                      \* and nothing unanswered

\* A write commits a chunk and its note.
Write(c) ==
  /\ c \in later                         \* a chunk to come
  /\ later' = later \ {c}                \* is written,
  /\ log' = Append(log, c)               \* and owed
  /\ UNCHANGED <<has, downs, after, left>>

\* The smaller of two numbers.
Min(a, b) == IF a <= b THEN a ELSE b
\* The page's notes, and those behind it.
Head1 == SubSeq(log, 1, Min(Size, Len(log)))
Behind == SubSeq(log, Min(Size, Len(log)) + 1, Len(log))

\* The page's notes in the order it asks for them: those behind the unanswered
\* request first, so it can't hold them up, and that request last.
Asked ==
  LET at == {i \in 1..Len(Head1) : Head1[i] = after}
  IN IF at = {} THEN Head1
     ELSE LET i == CHOOSE i \in at : TRUE
          IN SubSeq(Head1, i + 1, Len(Head1)) \o SubSeq(Head1, 1, i)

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
  /\ log # <<>>                          \* something is owed
  /\ ~(OnRefused = "Stop" /\ Asked[1] \in Refused)   \* the bug: a refused text first ends the page
  /\ LET n == Tried(Asked)                           \* how far it asks
         tried == SubSeq(Asked, 1, n)                \* what it asked for
         untried == SubSeq(Asked, n + 1, Len(Asked)) \* what it did not get to
         failed == SelectSeq(tried, Fails)           \* those that stay owed
         bad == {c \in Range(tried) : c \in Unstorable \ left}   \* unstorable ones it would write
     IN IF OnUnstored = "LeaveOut" /\ bad # {}
        THEN \* the bug: nothing is written, and the next page leaves one of them out
             /\ left' = {CHOOSE c \in bad : TRUE}
             /\ UNCHANGED <<log, has>>
        ELSE /\ has' = has \cup {c \in Range(tried) : ~Fails(c)}
             /\ log' = IF Order = "UntriedFirst"
                       THEN Behind \o untried \o failed   \* tried last, asked last
                       ELSE failed \o untried \o Behind   \* the bug: the failed stay in front
             /\ left' = {}
  /\ after' = "none"                      \* the model answered
  /\ UNCHANGED <<later, downs>>

\* The model is down: it does not answer the page's first request, of any length.
\* The page stops, the log stays as it is, and the next page asks past that request.
Down ==
  /\ log # <<>> /\ downs < MaxDown       \* a page that could run, while the model may be down
  /\ downs' = downs + 1
  /\ \E n \in 1..Len(Asked) : after' = Asked[n]   \* the last chunk it asked for
  /\ log' = IF OnDown = "Keep" THEN log ELSE Behind   \* as it was, or (the bug) without the page's notes
  /\ UNCHANGED <<later, has, left>>

\* Any one step happens next.
Next == Page \/ Down \/ \E c \in Chunks : Write(c)

\* The drain keeps going, and every chunk to come is written.
Spec == Init /\ [][Next]_vars /\ WF_vars(Page) /\ \A c \in Chunks : WF_vars(Write(c))

\* Every chunk written and without a vector is in the log.
INV_StaysOwed == \A c \in Chunks \ later : c \in has \/ c \in Range(log)

\* A chunk that can't get a vector never holds one.
INV_OnlyGood == has \subseteq Good

\* Every chunk that can get a vector gets it in the end.
PROP_GoodEmbedded == \A c \in Good : <>(c \in has)
====
