---- MODULE EmbedAfterCommit ----
\* The story: an article's long text is marked `@chunk`, and its chunk
\* collection carries an `@embedding`, so every chunk should hold a vector made
\* by an embedding model from the chunk's own text. Asking the model is slow
\* (a long book takes minutes), so a write no longer waits for it. The write
\* commits its chunks without vectors and, in the same transaction, leaves a
\* durable "owed a vector" record for each new chunk. A background drain on
\* the node that wrote the chunks later asks the model for their vectors,
\* outside any transaction, and writes them back in a later transaction, which
\* also removes the records. (It takes a page of chunks at a time. What a page
\* does to the records is in OwedPage.tla and when pages run is in
\* OwedWork.tla, so here each chunk is on its own.) A peer gets the chunks
\* first and their vectors later, as an ordinary update of each chunk, and
\* never asks the model for them. Another node that wrote the very same
\* article has the very same chunks, and may send its vector of one first, or
\* its chunk with no vector at all. Anyone can send a "vector" that is none: a
\* null, or numbers of the wrong length.
\*
\* Who acts:
\*   - the writer node: a request creates an article (one chunk, c1), a
\*     second request inserts a paragraph at the front (new chunk c2, while c1
\*     stays, now one place further down), and a third deletes the article
\*     (every chunk goes);
\*   - the writer's drain: for each owed chunk it plans (reads the chunk and
\*     the text to embed), asks the model (which may fail), opens the
\*     write-back transaction (reads the chunk again) and commits it, or finds
\*     that the vector can't be stored (the model gave the wrong length);
\*   - the model, which fails at most MaxFails times, a vector that can't be
\*     stored included. A node with no model set up is a model that fails;
\*   - another node that wrote the same article, whose vector of a chunk may
\*     reach the writer at any time, once per chunk, and whose chunk c2, with no
\*     vector, may reach the writer before the writer's own edit needs it;
\*   - a forger, who sends both nodes a delta for c1 that is no vector. It
\*     outranks a real one, so a node that takes it loses its vector;
\*   - a crash of the writer, at most MaxCrash times, which wipes its memory;
\*   - the peer, which receives the writer's chunk creates, deletes and vector
\*     updates in any order;
\*   - a filler node: another node that holds the writer's chunks and runs its
\*     own model for a chunk that has waited without a vector. It was started
\*     with fill-in turned on, or not. Every 60 s it sweeps the node's chunk
\*     collections a page of keys at a time, takes the live chunks with no
\*     vector, drops the ones its own owed log names, the sealed ones and the
\*     ones it only just saw, and asks its model for the rest. Its write-back
\*     re-reads the chunk in one transaction and writes only a vector still
\*     missing.
\*
\* What must never happen:
\*   - a live chunk without a vector that nothing will ever embed, because its
\*     record was lost: kept only in memory, removed before the vector landed,
\*     or dropped when the model failed; or was never written, because the edit
\*     kept a chunk another node had sent without one. This counts the chunks a
\*     write of this node made or kept: filling in the others is the sender's
\*     job (INV_NeverForgotten);
\*   - a node takes a delta that is no vector, whatever it already holds, so
\*     two nodes that get the same deltas in another order disagree, and nothing
\*     embeds the chunk again (INV_BadRefused);
\*   - a chunk holds the vector of some other text, for example the text now
\*     at its old place in the article after a newer edit moved it
\*     (INV_VectorIsItsText);
\*   - a deleted chunk holds a vector, on the writer or on the peer, so a
\*     search could still find a passage the article no longer has
\*     (INV_NoVectorOnDeleted);
\*   - the peer asks the model for a chunk it got from the writer
\*     (INV_OnlyWriterAsks);
\*   - the peer refuses a vector that arrives after its chunk
\*     (INV_NoVectorRefused);
\*   - the drain writes over a vector the chunk already holds, which would
\*     sign and send one update too many (INV_NotOverwritten);
\*   - the filler asks for a chunk before the sweep that noticed it, so before
\*     the writer's owed work had its turn at it (INV_WriterAskedFirst), or
\*     asks for one its own owed log names (INV_FillOnlyOthers), or asks at all
\*     on a node started without fill-in (INV_FillOnlyOptedIn), or asks for a
\*     protected or encrypted chunk whose text it cannot read
\*     (INV_NoFillOfUnreadable), or writes over a vector that arrived during
\*     the wait (INV_FillNotOverwritten);
\*   - a filled-in vector is the vector of some other text
\*     (INV_FillVectorIsItsText), or a deleted chunk holds one
\*     (INV_NoFillOnDeleted).
\* And what must happen (checked in MC_EmbedAfterCommit_Green_Live.cfg and
\* MC_EmbedAfterCommit_Green_Fill_Live.cfg): once the model stops failing, every
\* live chunk gets its vector on the writer and on the peer, and no record is
\* left behind; and once two sweeps have run, every chunk the filler holds live
\* that it neither wrote nor kept and that is not sealed gets a vector.
\*
\* Code it models:
\*   crates/database/db/src/chunk/sync/write.rs   ChunkWrites::create (the chunk is
\*                                                written without its vector and its
\*                                                record goes in the same transaction)
\*   crates/database/db/src/chunk/sync/mod.rs     ChunkWrites::sync_chunks, and
\*   crates/database/db/src/chunk/embed/kept.rs   owe_kept (InsertFront owes the kept chunks;
\*                                                a vector it finds is read validated, so the
\*                                                decision holds at commit)
\*   crates/database/db/src/chunk/embed/plan.rs   plan (Plan)
\*   crates/database/db/src/chunk/embed/ask.rs    ask (AskOk, AskFail)
\*   crates/database/db/src/chunk/embed/apply.rs  apply, write (TxnRead, TxnCommit, WriteFail)
\*   crates/database/db/src/owed/page.rs          run_page (plan, ask, then one transaction
\*                                                that may run again)
\*   crates/database/db/src/chunk/guard.rs        check_chunk_merge (a peer takes a chunk
\*                                                without a vector, and a later vector
\*                                                update of it)
\*   crates/database/db/src/merge/merge_handler/field_state.rs
\*                                                merge_field_state, and
\*   crates/database/db/src/chunk/guard.rs        check_vector_delta (Forged)
\*   crates/database/db/src/merge/merge_handler/composite_persist.rs
\*                                                persist_merged_document (a vector for a
\*                                                deleted chunk is dropped)
\*   crates/database/db/src/chunk/sync/remove.rs  remove (a chunk delete drops its vector
\*                                                from the index)
\* The fill-in path is the stage this model adds for #3644; its Rust is not
\* written yet. The sweep itself is new code; what it stands on is:
\*   crates/database/db/src/chunk/embed/kept.rs    owe_kept (a chunk the node kept joins its
\*                                                owed log, so a sweep skips it)
\*   crates/database/db/src/chunk/embed/update.rs  build, Built::Nothing (the fill's update
\*                                                reads the chunk again and writes only a
\*                                                vector still missing)
\*   crates/database/db/src/owed/page.rs           run_page (the fill's page: plan, ask,
\*                                                then one transaction)
\*   crates/database/db/src/owed/turn.rs           turn (the writer's turn at its owed log,
\*                                                which the one-sweep wait leaves it)
\*   crates/database/db/src/owed/task.rs           owed_kinds (which chunk collections a
\*                                                sweep looks at)
\* What the new code must do, in words, since no file holds it yet: one sweep
\* visits the chunk collections owed_kinds names, a page of 8192 keys at a time
\* and 256 chunks in all, every 60 s. A candidate is a live chunk with no
\* vector, seen at an earlier sweep, that the node did not write or keep and
\* whose text it can read. The fill's page is run_page: plan, ask, then one
\* transaction whose build writes only a vector still missing. The one-sweep
\* wait leaves the writer its turn at the owed log, and the setting that lets a
\* node fill in another node's chunk is a flag on the node.
\* Commit validation is regolith's; the model takes it as given: a validated
\* read aborts its transaction when a commit in between changed what it read.
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
  PendInCreateTxn,    \* TRUE: the owed record is written in the chunk's create transaction; FALSE: kept in memory
  ClearWithVector,    \* TRUE: the record goes in the write-back transaction; FALSE: when the drain plans
  KeepOnFailure,      \* TRUE: a failed model call leaves the record; FALSE: drops it
  SkipIfVector,       \* TRUE: the write-back leaves a chunk that already holds a vector alone; FALSE: it writes over it
  RecheckInTxn,       \* TRUE: the write-back reads the chunk again in its transaction; FALSE: trusts the plan
  ValidatedRecheck,   \* TRUE: that read is validated at commit; FALSE: it is not
  EmbedOwnText,       \* TRUE: the drain embeds the chunk's own text; FALSE: the article's text at the chunk's old place
  WriterOnly,         \* TRUE: only the writer owes a chunk its vector; FALSE: a peer that receives it owes it too
  PeerAcceptsVector,  \* TRUE: a peer takes a vector update of a chunk; FALSE: it refuses any change to a chunk
  PeerDropsOnDeleted, \* TRUE: a peer drops a vector for a chunk it deleted; FALSE: it stores it
  OweKept,            \* TRUE: a write owes the chunks it keeps that have no vector; FALSE: only those it makes
  RefuseBad,          \* "Delta": a delta that is no vector is refused | "Merged": only if the chunk holds a vector | "Never"
  OtherNode,          \* TRUE: another node wrote the same article and sends its vectors; FALSE: none did
  Forger,             \* TRUE: someone sends deltas that are no vectors; FALSE: nobody does
  MaxFails,           \* how many times the model may fail
  MaxCrash,           \* how many times the writer may crash
  FillOn,             \* TRUE: the node was started with fill-in turned on; FALSE: it was not
  FillBugs,           \* which of the fill's guards are broken here; empty in the design
  FillOwed,           \* the chunks the filler's own owed log names (it wrote or kept them)
  Sealed              \* the chunks whose text the filler cannot read (encrypted or protected)

\* Each switch is yes or no.
ASSUME PendInCreateTxn \in BOOLEAN /\ ClearWithVector \in BOOLEAN
ASSUME KeepOnFailure \in BOOLEAN /\ RecheckInTxn \in BOOLEAN
ASSUME ValidatedRecheck \in BOOLEAN /\ EmbedOwnText \in BOOLEAN
ASSUME WriterOnly \in BOOLEAN /\ PeerAcceptsVector \in BOOLEAN
ASSUME PeerDropsOnDeleted \in BOOLEAN /\ SkipIfVector \in BOOLEAN
ASSUME OtherNode \in BOOLEAN /\ OweKept \in BOOLEAN /\ Forger \in BOOLEAN
\* A bad delta is judged in one of three ways.
ASSUME RefuseBad \in {"Delta", "Merged", "Never"}
\* The bounds are small counts.
ASSUME MaxFails \in Nat /\ MaxCrash \in Nat
\* The fill switches: whether the node opts in, which of its guards are broken, and the
\* two sets of chunks a sweep has to know about.
ASSUME FillOn \in BOOLEAN
ASSUME FillBugs \subseteq {"noWait", "own", "unopted", "sealed", "noRecheck",
                           "overwrite", "ownText"}

\* Each of the fill's guards, on unless FillBugs names the bug that removes it.
FillChecksOptIn == "unopted" \notin FillBugs
FillWaits == "noWait" \notin FillBugs
FillSkipsOwn == "own" \notin FillBugs
FillSkipsSealed == "sealed" \notin FillBugs
FillRechecks == "noRecheck" \notin FillBugs
FillSkipIfVector == "overwrite" \notin FillBugs
FillOwnText == "ownText" \notin FillBugs

\* Whether the fill path runs at all: the node opted in, or (the bug) it fills anyway.
FillLive == FillOn \/ ~FillChecksOptIn

\* Two chunk documents. c1 comes with the article, c2 with the insert.
C == {"c1", "c2"}
\* The filler's own owed chunks and the ones it cannot read are chunks.
ASSUME FillOwed \subseteq C /\ Sealed \subseteq C
\* Each chunk's own text. Chunks are content addressed: their text never changes.
Txt == [c \in C |-> IF c = "c1" THEN "ta" ELSE "tb"]
\* Every text, and so every vector (a vector is named by the text it embeds).
Texts == {"ta", "tb"}
\* No vector, no text.
None == "none"
\* What a node holds that took a delta that is no vector. It outranks any vector.
Bad == "bad"
\* Whether a value is a vector.
Real(v) == v \notin {None, Bad}
\* The two nodes that may ask the model.
Nodes == {"writer", "peer"}
\* What the writer sends the peer: a chunk create, a chunk delete, or a vector update.
Msgs == ({"create", "delete"} \X C \X {None}) \cup ({"vec"} \X C \X Texts)
\* Where the drain is with one chunk: not working on it, planned (asking the
\* model next), answered (holds the vector), or inside the write-back transaction.
Stages == {"idle", "planned", "answered", "txn"}
\* How long the peer's sweep has noticed a chunk with no vector: not at all, at the
\* sweep that found it, or a sweep later, when the fill may ask.
CandStates == {"none", "seen", "waited"}
\* Where the fill is with a chunk: not on it, or holding the model's answer.
FillStages == {"idle", "answered"}
\* What a fill wrote that the design forbids, each noted once.
BadMarks == {"overwrote", "deleted"}

VARIABLES
  art,       \* the article's step: "none", "v1" (created), "v2" (paragraph inserted), "gone" (deleted)
  ptext,     \* the article's current text, as the chunks in reading order
  recPos,    \* recPos[c]: the chunk's place in the text when it was made (what a record keyed by place would name)
  wState,    \* wState[c]: the chunk on the writer, "none", "live" or "deleted"
  wVec,      \* wVec[c]: the vector the chunk holds on the writer, or None
  pendD,     \* the durable owed records on the writer
  pendM,     \* owed records kept only in the writer's memory
  dst,       \* dst[c]: where the drain is with chunk c
  dtext,     \* dtext[c]: the text the drain planned to embed for c
  dread,     \* dread[c]: the chunk's state the write-back transaction read
  dhas,      \* dhas[c]: whether the chunk held a vector when the write-back read it
  theirs,    \* the chunks the other node has sent its vector of
  overwrote, \* the drain wrote over a vector a chunk already held
  mine,      \* the chunks a write of the writer made or kept
  forged,    \* the nodes the forger's delta reached
  asked,     \* every model call made, as <<node, chunk>>
  fails,     \* how many times the model has failed
  crashes,   \* how many times the writer has crashed
  msgs,      \* what the writer sent and the peer has not received yet
  pState,    \* pState[c]: the chunk on the peer, "none", "live" or "deleted"
  pVec,      \* pVec[c]: the vector the chunk holds on the peer, or None
  pPend,     \* chunks the peer thinks it owes a vector (only when WriterOnly is FALSE)
  refused,   \* the peer refused a vector update
  fill       \* the filler's sweep: fill.sweeps (how many sweeps have run), fill.cand (how
             \* long a chunk has waited), fill.stage (where the fill is), fill.asked (the
             \* chunks it asked its model about, kept apart from `asked` so that
             \* INV_OnlyWriterAsks stays about the writer and the peer), fill.waited (the
             \* ones that waited a whole sweep), fill.wrote (the vector it wrote), and
             \* fill.bad (what a fill did that it must not)

vars == <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread,
          dhas, theirs, overwrote, mine, forged, asked, fails, crashes, msgs, pState, pVec,
          pPend, refused, fill>>

\* What only the other node, the forger, the edits and the write-back touch.
others == <<dhas, theirs, overwrote, mine, forged>>

\* The states a chunk document can be in.
DocStates == {"none", "live", "deleted"}

\* What each variable may hold.
TypeOK ==
  \* the article is at one of its steps;
  /\ art \in {"none", "v1", "v2", "gone"}
  \* its text is a short list of chunks;
  /\ ptext \in Seq(C) /\ Len(ptext) <= 2
  \* a chunk's first place is 0 (not made yet) to 2;
  /\ recPos \in [C -> 0..2]
  \* each chunk is in one state on each node;
  /\ wState \in [C -> DocStates] /\ pState \in [C -> DocStates]
  \* each chunk holds a vector or none on each node;
  /\ wVec \in [C -> Texts \cup {None, Bad}] /\ pVec \in [C -> Texts \cup {None, Bad}]
  \* records are sets of chunks;
  /\ pendD \subseteq C /\ pendM \subseteq C /\ pPend \subseteq C
  \* the drain is at one stage per chunk, with the text it planned and the state it read;
  /\ dst \in [C -> Stages]
  /\ dtext \in [C -> Texts \cup {None}]
  /\ dread \in [C -> DocStates]
  \* what the write-back saw of the vector, whose vectors came, and the flag;
  /\ dhas \in [C -> BOOLEAN] /\ theirs \subseteq C /\ overwrote \in BOOLEAN
  \* the chunks this node's writes used, and whom the forger reached;
  /\ mine \subseteq C /\ forged \subseteq Nodes
  \* model calls name a node and a chunk;
  /\ asked \subseteq Nodes \X C
  \* the counts stay in their bounds;
  /\ fails \in 0..MaxFails /\ crashes \in 0..MaxCrash
  \* messages in flight are writer messages;
  /\ msgs \subseteq Msgs
  \* the refusal flag is yes or no;
  /\ refused \in BOOLEAN
  \* the sweep has run its sweeps, a wait and a stage per chunk, the chunks it asked about
  \* and the ones that waited, the vector it wrote per chunk, and the marks it made;
  /\ fill \in [sweeps : 0..2, cand : [C -> CandStates], stage : [C -> FillStages],
               asked : SUBSET C, waited : SUBSET C,
               wrote : [C -> Texts \cup {None}], bad : SUBSET BadMarks]

\* Nothing written, nothing owed, nothing sent.
Init ==
  \* No article,
  /\ art = "none" /\ ptext = <<>>
  \* no chunk has a place yet,
  /\ recPos = [c \in C |-> 0]
  \* no chunk on either node,
  /\ wState = [c \in C |-> "none"] /\ pState = [c \in C |-> "none"]
  \* no vectors,
  /\ wVec = [c \in C |-> None] /\ pVec = [c \in C |-> None]
  \* no records,
  /\ pendD = {} /\ pendM = {} /\ pPend = {}
  \* the drain holds nothing,
  /\ dst = [c \in C |-> "idle"] /\ dtext = [c \in C |-> None]
  /\ dread = [c \in C |-> "none"]
  \* the other node has sent nothing, and nothing was written over,
  /\ dhas = [c \in C |-> FALSE] /\ theirs = {} /\ overwrote = FALSE
  \* no write used a chunk, and the forger sent nothing,
  /\ mine = {} /\ forged = {}
  \* nobody has asked the model, nothing failed or crashed,
  /\ asked = {} /\ fails = 0 /\ crashes = 0
  \* nothing in flight, nothing refused,
  /\ msgs = {} /\ refused = FALSE
  \* and the sweep has run no sweep, seen nothing and done nothing.
  /\ fill = [sweeps |-> 0, cand |-> [c \in C |-> "none"], stage |-> [c \in C |-> "idle"],
             asked |-> {}, waited |-> {}, wrote |-> [c \in C |-> None], bad |-> {}]

\* The writer commits a text that uses the chunks `used`. Those it lacks are
\* made: live, no vector, owed, and sent to the peer. Those it has, its own or
\* another node's, are kept, and owed if they hold no vector, or (the bug) not.
\* The record goes in the same transaction, or (the bug) in memory.
UseChunks(used) ==
  LET new == {c \in used : wState[c] = "none"}             \* the chunks it makes
      bare == {c \in used \ new : wState[c] = "live" /\ ~Real(wVec[c])}   \* kept ones with no vector
      owes == IF OweKept THEN new \cup bare ELSE new IN     \* those the write owes
  \* the new chunks are live on the writer,
  /\ wState' = [c \in C |-> IF c \in new THEN "live" ELSE wState[c]]
  \* every used chunk is the writer's business now,
  /\ mine' = mine \cup used
  \* the durable record commits with them,
  /\ pendD' = IF PendInCreateTxn THEN pendD \cup owes ELSE pendD
  \* or only memory holds it,
  /\ pendM' = IF PendInCreateTxn THEN pendM ELSE pendM \cup owes
  \* and the creates go to the peer.
  /\ msgs' = msgs \cup {<<"create", c, None>> : c \in new}

\* A request creates the article, whose text is one chunk, c1.
CreateArticle ==
  \* only once, before anything else;
  /\ art = "none"
  /\ art' = "v1"
  \* the text lists c1,
  /\ ptext' = <<"c1">>
  \* and its first place is noted.
  /\ recPos' = [recPos EXCEPT !["c1"] = 1]
  \* The chunk commits without waiting for the model.
  /\ UseChunks({"c1"})
  /\ UNCHANGED <<dhas, theirs, overwrote, forged>> /\ UNCHANGED <<wVec, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused, fill>>

\* A request inserts a paragraph at the front: chunk c2 at place 1, made now
\* or kept if another node sent it before. c1 is kept, with its vector if it
\* has one, one place down.
InsertFront ==
  \* only after the create, and only once;
  /\ art = "v1"
  /\ art' = "v2"
  \* the text now lists c2 then c1,
  /\ ptext' = <<"c2", "c1">>
  \* and c2's first place is 1.
  /\ recPos' = [recPos EXCEPT !["c2"] = 1]
  \* Only a new chunk is written, and only one with no vector is owed.
  /\ UseChunks({"c1", "c2"})
  /\ UNCHANGED <<dhas, theirs, overwrote, forged>> /\ UNCHANGED <<wVec, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused, fill>>

\* A request deletes the article. Every live chunk is deleted in the same
\* transaction, and its vector and index entry go with it. Records stay: the
\* drain finds the chunk gone and drops them.
DeleteArticle ==
  \* only an article that exists;
  /\ art \in {"v1", "v2"}
  /\ art' = "gone" /\ ptext' = <<>>
  \* every live chunk is deleted,
  /\ wState' = [c \in C |-> IF wState[c] = "live" THEN "deleted" ELSE wState[c]]
  \* and loses its vector,
  /\ wVec' = [c \in C |-> IF wState[c] = "live" THEN None ELSE wVec[c]]
  \* and the deletes go to the peer.
  /\ msgs' = msgs \cup {<<"delete", c, None>> : c \in {x \in C : wState[x] = "live"}}
  /\ UNCHANGED others /\ UNCHANGED <<recPos, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused, fill>>

\* Whether the writer owes chunk c, by any record.
Owed(c) == c \in pendD \/ c \in pendM

\* The text a plan embeds: the chunk's own, or (the bug) whatever text is now
\* at the place the chunk had when it was made.
PlanText(c) ==
  IF EmbedOwnText \/ recPos[c] > Len(ptext) THEN Txt[c] ELSE Txt[ptext[recPos[c]]]

\* The drain picks an owed chunk it is not working on. A chunk that is gone, or
\* that holds a vector, only has its record dropped. Any other is planned: the text to embed is
\* read now, from a snapshot, outside any transaction.
Plan(c) ==
  \* an owed chunk the drain is not already on;
  /\ Owed(c) /\ dst[c] = "idle"
  /\ IF wState[c] # "live" \/ (SkipIfVector /\ Real(wVec[c]))
       \* gone, or embedded already: drop its record, nothing to embed;
       THEN /\ pendD' = pendD \ {c} /\ pendM' = pendM \ {c}
            /\ UNCHANGED others /\ UNCHANGED <<dst, dtext>>
       \* live and without a vector: note the text to embed, and move on to asking;
       ELSE /\ dtext' = [dtext EXCEPT ![c] = PlanText(c)]
            /\ dst' = [dst EXCEPT ![c] = "planned"]
            \* (the bug) the record is dropped already, before the vector lands.
            /\ pendD' = IF ClearWithVector THEN pendD ELSE pendD \ {c}
            /\ pendM' = IF ClearWithVector THEN pendM ELSE pendM \ {c}
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, dread, asked, fails, crashes, msgs, pState, pVec, pPend, refused, fill>>

\* The drain asks the model for the planned text, outside any transaction.
\* The model answers, or fails while it still may.
AskOk(c) ==
  \* a planned chunk;
  /\ dst[c] = "planned"
  \* the call is made by the writer,
  /\ asked' = asked \cup {<<"writer", c>>}
  \* and its answer is kept for the write-back.
  /\ dst' = [dst EXCEPT ![c] = "answered"]
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dtext, dread, fails, crashes, msgs, pState, pVec, pPend, refused, fill>>

\* The model fails. The chunk waits for a later turn, still owed, or (the
\* bug) its record is dropped.
AskFail(c) ==
  \* a planned chunk, while the model may still fail;
  /\ dst[c] = "planned" /\ fails < MaxFails
  /\ fails' = fails + 1
  \* the call was made all the same,
  /\ asked' = asked \cup {<<"writer", c>>}
  \* the drain lets the chunk go for now,
  /\ dst' = [dst EXCEPT ![c] = "idle"]
  \* keeping the record, or dropping it.
  /\ pendD' = IF KeepOnFailure THEN pendD ELSE pendD \ {c}
  /\ pendM' = IF KeepOnFailure THEN pendM ELSE pendM \ {c}
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, dtext, dread, crashes, msgs, pState, pVec, pPend, refused, fill>>

\* The write-back transaction opens and reads the chunk at its snapshot.
TxnRead(c) ==
  \* a chunk whose vector the drain holds;
  /\ dst[c] = "answered"
  \* it reads the chunk now, or (the bug) keeps what the plan saw: live, no vector.
  /\ dread' = [dread EXCEPT ![c] = IF RecheckInTxn THEN wState[c] ELSE "live"]
  /\ dhas' = [dhas EXCEPT ![c] = RecheckInTxn /\ Real(wVec[c])]
  /\ dst' = [dst EXCEPT ![c] = "txn"]
  /\ UNCHANGED <<theirs, overwrote, mine, forged>>
  /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dtext, asked, fails, crashes, msgs, pState, pVec, pPend, refused, fill>>

\* The write-back commits. If its read was validated and a delete or the other
\* node's vector committed since, regolith aborts it and it runs again with
\* the vector it holds. A live chunk without a vector gets it, the record goes
\* in the same commit, and the update goes to the peer. A chunk read as gone,
\* or as holding a vector already, only loses its record.
TxnCommit(c) ==
  \* an open write-back;
  /\ dst[c] = "txn"
  /\ IF RecheckInTxn /\ ValidatedRecheck /\ (wState[c] # dread[c] \/ Real(wVec[c]) # dhas[c])
       \* a commit in between changed the chunk: abort and run again;
       THEN /\ dst' = [dst EXCEPT ![c] = "answered"]
            /\ UNCHANGED <<wVec, pendD, pendM, msgs, overwrote>>
       ELSE /\ dst' = [dst EXCEPT ![c] = "idle"]
            \* the record goes with the commit,
            /\ pendD' = pendD \ {c} /\ pendM' = pendM \ {c}
            /\ IF dread[c] = "live" /\ ~(SkipIfVector /\ dhas[c])
                 \* the chunk was live and bare when read: it gets the vector, and the peer is told;
                 THEN /\ wVec' = [wVec EXCEPT ![c] = dtext[c]]
                      /\ msgs' = msgs \cup {<<"vec", c, dtext[c]>>}
                      \* writing over a live chunk's vector is noted;
                      /\ overwrote' = (overwrote \/ (wState[c] = "live" /\ Real(wVec[c])))
                 \* gone or embedded already: nothing to write.
                 ELSE UNCHANGED <<wVec, msgs, overwrote>>
  /\ UNCHANGED <<dhas, theirs, mine, forged>>
  /\ UNCHANGED <<art, ptext, recPos, wState, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused, fill>>

\* The write-back finds it can't store the vector. Nothing of this chunk is
\* written, and the page's others are (EmbedPage.tla). The chunk waits for a
\* later turn, still owed, or (the bug) its record is dropped.
WriteFail(c) ==
  \* an open write-back, while something may still fail;
  /\ dst[c] = "txn" /\ fails < MaxFails
  /\ fails' = fails + 1
  \* the drain lets the chunk go for now,
  /\ dst' = [dst EXCEPT ![c] = "idle"]
  \* keeping the record, or dropping it.
  /\ pendD' = IF KeepOnFailure THEN pendD ELSE pendD \ {c}
  /\ pendM' = IF KeepOnFailure THEN pendM ELSE pendM \ {c}
  /\ UNCHANGED others
  /\ UNCHANGED <<art, ptext, recPos, wState, wVec, dtext, dread, asked, crashes, msgs, pState, pVec, pPend, refused, fill>>

\* The other node's chunk c2 reaches the writer as a merge, with no vector,
\* before the writer's own edit makes it. A merge owes nothing.
TheirChunk ==
  \* there is another node, the article has no such paragraph yet;
  /\ OtherNode /\ art = "v1" /\ wState["c2"] = "none"
  \* the chunk is live here, and nothing is owed for it,
  /\ wState' = [wState EXCEPT !["c2"] = "live"]
  \* and the peer is sent it too.
  /\ msgs' = msgs \cup {<<"create", "c2", None>>}
  /\ UNCHANGED others
  /\ UNCHANGED <<art, ptext, recPos, wVec, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused, fill>>

\* Whether a node that holds `v` takes a delta that is no vector. Judged on the
\* delta alone it never does. The bug judges the chunk the delta leaves behind,
\* so a node that holds no vector yet takes it, or judges nothing.
Takes(v) == CASE RefuseBad = "Delta" -> FALSE
              [] RefuseBad = "Merged" -> ~Real(v)
              [] RefuseBad = "Never" -> TRUE

\* The forger's delta for c1 reaches node n, once. A node that takes it holds
\* no vector, and no real one replaces it, since it outranks them.
Forged(n) ==
  \* there is a forger, and n has not seen its delta;
  /\ Forger /\ n \notin forged
  /\ forged' = forged \cup {n}
  /\ IF n = "writer"
       \* the writer, which holds c1 live, takes it or refuses it;
       THEN /\ wVec' = [wVec EXCEPT !["c1"] = IF wState["c1"] = "live" /\ Takes(@) THEN Bad ELSE @]
            /\ UNCHANGED pVec
       \* the peer does the same.
       ELSE /\ pVec' = [pVec EXCEPT !["c1"] = IF pState["c1"] = "live" /\ Takes(@) THEN Bad ELSE @]
            /\ UNCHANGED wVec
  /\ UNCHANGED <<dhas, theirs, overwrote, mine>>
  /\ UNCHANGED <<art, ptext, recPos, wState, pendD, pendM, dst, dtext, dread, asked, fails, crashes, msgs, pState, pPend, refused, fill>>

\* The other node's vector of a chunk reaches the writer as a merge. A live
\* chunk takes it; a deleted one drops it. The peer gets it too.
TheirVec(c) ==
  \* there is another node, and the writer made the chunk; once per chunk.
  /\ OtherNode
  /\ wState[c] # "none" /\ c \notin theirs
  /\ theirs' = theirs \cup {c}
  \* a live chunk now holds that vector,
  /\ wVec' = [wVec EXCEPT ![c] = IF wState[c] = "live" /\ @ # Bad THEN Txt[c] ELSE @]
  \* and the peer is sent it.
  /\ msgs' = msgs \cup {<<"vec", c, Txt[c]>>}
  /\ UNCHANGED <<dhas, overwrote, mine, forged>>
  /\ UNCHANGED <<art, ptext, recPos, wState, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused, fill>>

\* The writer crashes and restarts. Its memory is gone: memory records and
\* whatever the drain held. Durable records, chunks and sent messages stay.
Crash ==
  \* only a bounded number of times;
  /\ crashes < MaxCrash
  /\ crashes' = crashes + 1
  \* memory records are lost,
  /\ pendM' = {}
  \* and the drain starts over with nothing in hand.
  /\ dst' = [c \in C |-> "idle"]
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, dtext, dread, asked, fails, msgs, pState, pVec, pPend, refused, fill>>

\* The peer receives a chunk create. It makes the chunk unless it already
\* deleted it (a create that arrives after the article's delete is dropped).
\* (The bug) a peer that also owes the chunk a vector.
RecvCreate(c) ==
  \* a create in flight;
  /\ <<"create", c, None>> \in msgs
  /\ msgs' = msgs \ {<<"create", c, None>>}
  \* a chunk not seen yet becomes live; a live or deleted one stays as it is;
  /\ pState' = [pState EXCEPT ![c] = IF @ = "none" THEN "live" ELSE @]
  \* only with the bug does the peer note it owes a vector.
  /\ pPend' = IF ~WriterOnly /\ pState[c] = "none" THEN pPend \cup {c} ELSE pPend
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pVec, refused, fill>>

\* The peer receives a chunk delete: the chunk and its vector go.
RecvDelete(c) ==
  \* a delete in flight;
  /\ <<"delete", c, None>> \in msgs
  /\ msgs' = msgs \ {<<"delete", c, None>>}
  \* the chunk is deleted here, whether or not its create came,
  /\ pState' = [pState EXCEPT ![c] = "deleted"]
  \* and holds no vector.
  /\ pVec' = [pVec EXCEPT ![c] = None]
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pPend, refused, fill>>

\* The peer receives a vector update. Its block links the chunk's create, so a
\* peer that lacks the chunk fetches the create first. A deleted chunk drops
\* it, or (the bug) stores it. A peer that refuses any change to a chunk
\* (the bug) refuses it.
RecvVec(c, v) ==
  \* an update in flight;
  /\ <<"vec", c, v>> \in msgs
  /\ msgs' = msgs \ {<<"vec", c, v>>}
  /\ IF pState[c] = "deleted"
       \* deleted here: dropped, or stored by the bug;
       THEN /\ pVec' = IF PeerDropsOnDeleted THEN pVec ELSE [pVec EXCEPT ![c] = v]
            /\ UNCHANGED others /\ UNCHANGED <<pState, refused>>
       ELSE IF PeerAcceptsVector
         \* live or not yet seen: the chunk is live with its vector;
         THEN /\ pState' = [pState EXCEPT ![c] = "live"]
              /\ pVec' = [pVec EXCEPT ![c] = IF @ = Bad THEN Bad ELSE v]
              /\ UNCHANGED refused
         \* the old check refuses a chunk that changes.
         ELSE /\ refused' = TRUE
              /\ UNCHANGED others /\ UNCHANGED <<pState, pVec>>
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pPend, fill>>

\* (The bug) a peer that thinks it owes a chunk asks the model itself.
PeerAsk(c) ==
  \* a chunk the peer noted;
  /\ c \in pPend
  /\ pPend' = pPend \ {c}
  \* the peer makes a call of its own.
  /\ asked' = asked \cup {<<"peer", c>>}
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread, fails, crashes, msgs, pState, pVec, refused, fill>>

\* The filler runs a sweep: it walks the chunks it holds and notices the ones
\* that are live and hold no vector. A chunk noticed at an earlier sweep has now
\* waited a whole sweep, and one that got a vector, or went, drops out. Nothing
\* else changes: a sweep reads, it writes no chunk.
FillSweep ==
  \* only a node that fills in;
  /\ FillLive
  \* two sweeps are enough to show the wait;
  /\ fill.sweeps < 2
  /\ LET bare(c) == pState[c] = "live" /\ ~Real(pVec[c])
         later(c) == bare(c) /\ fill.cand[c] = "seen"
     IN /\ fill' = [sweeps |-> fill.sweeps + 1,
                   cand |-> [c \in C |-> IF ~bare(c) THEN "none"
                                            ELSE IF fill.cand[c] = "seen" THEN "waited"
                                            ELSE IF fill.cand[c] = "none" THEN "seen"
                                            ELSE "waited"],
                   \* the ones that waited a whole sweep, less the ones that have a vector now;
                   waited |-> (fill.waited \cup {c \in C : later(c)}) \cap {c \in C : bare(c)},
                   stage |-> fill.stage, asked |-> fill.asked,
                   wrote |-> fill.wrote, bad |-> fill.bad]
  /\ UNCHANGED others
  /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread,
                asked, fails, crashes, msgs, pState, pVec, pPend, refused>>

\* The filler asks its own model for a chunk it holds without a vector. It does
\* so only for a chunk whose wait is over, that its own owed log does not name,
\* and whose text it can read. The call is made outside any transaction, and its
\* answer is kept for the write-back.
FillAsk(c) ==
  \* a node that fills in, on a chunk it is not already on;
  /\ FillLive /\ fill.stage[c] = "idle"
  \* still live and bare now: a vector that arrived during the wait drops it;
  /\ pState[c] = "live" /\ ~Real(pVec[c])
  \* the writer's turn came first, or (the bug) the fill asks the moment it looks;
  /\ FillWaits => c \in fill.waited
  \* not a chunk this node's own owed log names, or (the bug) one it does;
  /\ FillSkipsOwn => c \notin FillOwed
  \* not a chunk whose text it cannot read, or (the bug) one it cannot;
  /\ FillSkipsSealed => c \notin Sealed
  \* the call is the filler's, and its answer is kept for the write-back.
  /\ fill' = [sweeps |-> fill.sweeps, cand |-> fill.cand,
              stage |-> [fill.stage EXCEPT ![c] = "answered"],
              asked |-> fill.asked \cup {c}, waited |-> fill.waited,
              wrote |-> fill.wrote, bad |-> fill.bad]
  /\ UNCHANGED others
  /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread,
                asked, fails, crashes, msgs, pState, pVec, pPend, refused>>

\* The text a fill embeds: the chunk's own, or (the bug) the article's first.
FillText(c) == IF FillOwnText \/ Len(ptext) = 0 THEN Txt[c] ELSE Txt[Head(ptext)]

\* The filler writes the vector back in one transaction. It reads the chunk
\* again first, so a chunk deleted while the model answered, or one that got a
\* vector meanwhile, is left alone. Writing onto either is (the bug) noted.
FillApply(c) ==
  \* a chunk whose vector the filler holds;
  /\ fill.stage[c] = "answered"
  /\ LET gone == pState[c] # "live"
         has == Real(pVec[c])
         writes == ~FillRechecks \/ (~gone /\ ~(FillSkipIfVector /\ has))
     IN /\ IF writes
             \* the update lands, and the peer merges it as any vector;
             THEN /\ pVec' = [pVec EXCEPT ![c] = FillText(c)]
                  /\ fill' = [sweeps |-> fill.sweeps, cand |-> fill.cand,
                              stage |-> [fill.stage EXCEPT ![c] = "idle"],
                              asked |-> fill.asked, waited |-> fill.waited,
                              wrote |-> [fill.wrote EXCEPT ![c] = FillText(c)],
                              \* a write onto a chunk that went, or onto a vector
                              \* already there, is noted;
                              bad |-> fill.bad
                                   \cup (IF gone THEN {"deleted"} ELSE {})
                                   \cup (IF has THEN {"overwrote"} ELSE {})]
             \* or the transaction reads the chunk, writes nothing and lets the
             \* chunk go.
             ELSE /\ UNCHANGED pVec
                  /\ fill' = [sweeps |-> fill.sweeps, cand |-> fill.cand,
                              stage |-> [fill.stage EXCEPT ![c] = "idle"],
                              asked |-> fill.asked, waited |-> fill.waited,
                              wrote |-> fill.wrote, bad |-> fill.bad]
  /\ UNCHANGED others
  /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread,
                asked, fails, crashes, msgs, pState, pPend, refused>>

\* The filler's own steps: its sweeps, its calls and its write-backs.
FillNext ==
  FillSweep \/ (\E c \in C : FillAsk(c) \/ FillApply(c))

\* The writer's own steps: requests, the drain and a crash.
WriterNext ==
  \/ CreateArticle \/ InsertFront \/ DeleteArticle \/ Crash
  \/ \E c \in C : Plan(c) \/ AskOk(c) \/ AskFail(c) \/ TxnRead(c) \/ TxnCommit(c) \/ WriteFail(c)

\* The peer's steps: receiving, and asking the model (only with the bug).
PeerNext ==
  \/ \E c \in C : RecvCreate(c) \/ RecvDelete(c) \/ PeerAsk(c)
  \/ \E c \in C, v \in Texts : RecvVec(c, v)

\* Any step of any node.
Next == WriterNext \/ PeerNext \/ TheirChunk \/ FillNext
        \/ (\E c \in C : TheirVec(c)) \/ (\E n \in Nodes : Forged(n))

\* Safety only.
Spec == Init /\ [][Next]_vars

\* The drain and the peer keep going; requests and crashes need not happen.
Fairness ==
  \* the drain takes every step it can, each chunk on its own;
  /\ \A c \in C : WF_vars(Plan(c)) /\ WF_vars(AskOk(c) \/ AskFail(c))
  /\ \A c \in C : WF_vars(TxnRead(c)) /\ WF_vars(TxnCommit(c) \/ WriteFail(c))
  \* every message is received in the end.
  /\ \A c \in C : WF_vars(RecvCreate(c)) /\ WF_vars(RecvDelete(c))
  /\ \A c \in C, v \in Texts : WF_vars(RecvVec(c, v))
  \* and the filler keeps sweeping, asking and writing what it asks for.
  /\ WF_vars(FillSweep)
  /\ \A c \in C : WF_vars(FillAsk(c)) /\ WF_vars(FillApply(c))

\* Safety and the promise that the drain and the peer keep going.
SpecLive == Init /\ [][Next]_vars /\ Fairness

\* A live chunk the writer's writes use that has no vector yet is still owed:
\* by a record on disk or in memory, or by the drain holding it right now.
INV_NeverForgotten ==
  \A c \in mine : (wState[c] = "live" /\ ~Real(wVec[c])) => (Owed(c) \/ dst[c] # "idle")

\* No node ever holds a delta that is no vector.
INV_BadRefused == \A c \in C : wVec[c] # Bad /\ pVec[c] # Bad

\* A chunk's vector, on either node, is the vector of its own text.
INV_VectorIsItsText ==
  \A c \in C : wVec[c] \in {None, Bad, Txt[c]} /\ pVec[c] \in {None, Bad, Txt[c]}

\* Only a live chunk holds a vector, on either node.
INV_NoVectorOnDeleted ==
  \A c \in C : (Real(wVec[c]) => wState[c] = "live") /\ (Real(pVec[c]) => pState[c] = "live")

\* Only the writer asks the model.
INV_OnlyWriterAsks ==
  \A call \in asked : call[1] = "writer"

\* The peer never refuses a vector the writer sent.
INV_NoVectorRefused == ~refused

\* The drain never writes over a vector a live chunk already holds.
INV_NotOverwritten == ~overwrote

\* The filler asks for a chunk only after it waited a whole sweep, so the writer,
\* whose owed record exists, had its turn at it first. A vector that arrived
\* during the wait dropped the chunk from the candidates.
INV_WriterAskedFirst == \A c \in fill.asked : c \in fill.waited

\* The filler asks for no chunk its own owed log names: those it owes already.
INV_FillOnlyOthers == fill.asked \cap FillOwed = {}

\* A node that was started without fill-in asks its model for nothing.
INV_FillOnlyOptedIn == FillOn \/ fill.asked = {}

\* The filler asks for no chunk whose text it cannot read.
INV_NoFillOfUnreadable == fill.asked \cap Sealed = {}

\* A filled-in vector is the vector of that chunk's own text.
INV_FillVectorIsItsText == \A c \in C : fill.wrote[c] \in {None, Txt[c]}

\* The filler writes only a vector still missing when its transaction reads.
INV_FillNotOverwritten == "overwrote" \notin fill.bad

\* The filler writes no vector onto a chunk that went.
INV_NoFillOnDeleted == "deleted" \notin fill.bad

\* Once the model stops failing, every live chunk on the writer has the vector
\* of its own text, and stays so.
LIVE_WriterEmbeds ==
  <>[](\A c \in C : wState[c] = "live" => wVec[c] = Txt[c])

\* Every live chunk on the peer gets that same vector, and stays so.
LIVE_PeerGetsVectors ==
  <>[](\A c \in C : pState[c] = "live" => pVec[c] = Txt[c])

\* No record is left behind.
LIVE_NothingOwed ==
  <>[](pendD = {} /\ pendM = {})

\* Once two sweeps have run, every chunk the filler holds live that it neither
\* wrote nor kept, and whose text it can read, gets a vector, and keeps one.
LIVE_FillEmbeds ==
  <>[](fill.sweeps = 2 =>
        \A c \in C \ (FillOwed \cup Sealed) : pState[c] = "live" => Real(pVec[c]))
====
