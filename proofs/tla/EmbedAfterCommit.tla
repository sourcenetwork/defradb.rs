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
\* article has the very same chunks, and may send its vector of one first.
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
\*     reach the writer at any time, once per chunk;
\*   - a crash of the writer, at most MaxCrash times, which wipes its memory;
\*   - the peer, which receives the writer's chunk creates, deletes and vector
\*     updates in any order.
\*
\* What must never happen:
\*   - a live chunk without a vector that nothing will ever embed, because its
\*     record was lost: kept only in memory, removed before the vector landed,
\*     or dropped when the model failed (INV_NeverForgotten);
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
\*     sign and send one update too many (INV_NotOverwritten).
\* And what must happen (checked in MC_EmbedAfterCommit_Green_Live.cfg): once
\* the model stops failing, every live chunk gets its vector on the writer and
\* on the peer, and no record is left behind.
\*
\* Code it models:
\*   crates/database/db/src/chunk/sync/write.rs   ChunkWrites::create (the chunk is
\*                                                written without its vector and its
\*                                                record goes in the same transaction)
\*   crates/database/db/src/chunk/embed/plan.rs   plan (Plan)
\*   crates/database/db/src/chunk/embed/ask.rs    ask (AskOk, AskFail)
\*   crates/database/db/src/chunk/embed/apply.rs  apply, write (TxnRead, TxnCommit, WriteFail)
\*   crates/database/db/src/owed/page.rs          run_page (plan, ask, then one transaction
\*                                                that may run again)
\*   crates/database/db/src/chunk/guard.rs        check_chunk_merge (a peer takes a chunk
\*                                                without a vector, and a later vector
\*                                                update of it)
\*   crates/database/db/src/merge/merge_handler/composite_persist.rs
\*                                                persist_merged_document (a vector for a
\*                                                deleted chunk is dropped)
\*   crates/database/db/src/chunk/sync/remove.rs  remove (a chunk delete drops its vector
\*                                                from the index)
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
  OtherNode,          \* TRUE: another node wrote the same article and sends its vectors; FALSE: none did
  MaxFails,           \* how many times the model may fail
  MaxCrash            \* how many times the writer may crash

\* Each switch is yes or no.
ASSUME PendInCreateTxn \in BOOLEAN /\ ClearWithVector \in BOOLEAN
ASSUME KeepOnFailure \in BOOLEAN /\ RecheckInTxn \in BOOLEAN
ASSUME ValidatedRecheck \in BOOLEAN /\ EmbedOwnText \in BOOLEAN
ASSUME WriterOnly \in BOOLEAN /\ PeerAcceptsVector \in BOOLEAN
ASSUME PeerDropsOnDeleted \in BOOLEAN /\ SkipIfVector \in BOOLEAN
ASSUME OtherNode \in BOOLEAN
\* The bounds are small counts.
ASSUME MaxFails \in Nat /\ MaxCrash \in Nat

\* Two chunk documents. c1 comes with the article, c2 with the insert.
C == {"c1", "c2"}
\* Each chunk's own text. Chunks are content addressed: their text never changes.
Txt == [c \in C |-> IF c = "c1" THEN "ta" ELSE "tb"]
\* Every text, and so every vector (a vector is named by the text it embeds).
Texts == {"ta", "tb"}
\* No vector, no text.
None == "none"
\* The two nodes that may ask the model.
Nodes == {"writer", "peer"}
\* What the writer sends the peer: a chunk create, a chunk delete, or a vector update.
Msgs == ({"create", "delete"} \X C \X {None}) \cup ({"vec"} \X C \X Texts)
\* Where the drain is with one chunk: not working on it, planned (asking the
\* model next), answered (holds the vector), or inside the write-back transaction.
Stages == {"idle", "planned", "answered", "txn"}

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
  asked,     \* every model call made, as <<node, chunk>>
  fails,     \* how many times the model has failed
  crashes,   \* how many times the writer has crashed
  msgs,      \* what the writer sent and the peer has not received yet
  pState,    \* pState[c]: the chunk on the peer, "none", "live" or "deleted"
  pVec,      \* pVec[c]: the vector the chunk holds on the peer, or None
  pPend,     \* chunks the peer thinks it owes a vector (only when WriterOnly is FALSE)
  refused    \* the peer refused a vector update

vars == <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread,
          dhas, theirs, overwrote, asked, fails, crashes, msgs, pState, pVec, pPend, refused>>

\* What only the other node and the write-back touch.
others == <<dhas, theirs, overwrote>>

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
  /\ wVec \in [C -> Texts \cup {None}] /\ pVec \in [C -> Texts \cup {None}]
  \* records are sets of chunks;
  /\ pendD \subseteq C /\ pendM \subseteq C /\ pPend \subseteq C
  \* the drain is at one stage per chunk, with the text it planned and the state it read;
  /\ dst \in [C -> Stages]
  /\ dtext \in [C -> Texts \cup {None}]
  /\ dread \in [C -> DocStates]
  \* what the write-back saw of the vector, whose vectors came, and the flag;
  /\ dhas \in [C -> BOOLEAN] /\ theirs \subseteq C /\ overwrote \in BOOLEAN
  \* model calls name a node and a chunk;
  /\ asked \subseteq Nodes \X C
  \* the counts stay in their bounds;
  /\ fails \in 0..MaxFails /\ crashes \in 0..MaxCrash
  \* messages in flight are writer messages;
  /\ msgs \subseteq Msgs
  \* the refusal flag is yes or no.
  /\ refused \in BOOLEAN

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
  \* nobody has asked the model, nothing failed or crashed,
  /\ asked = {} /\ fails = 0 /\ crashes = 0
  \* nothing in flight, nothing refused.
  /\ msgs = {} /\ refused = FALSE

\* The writer commits new chunks `new`: live, no vector, owed, and sent to the
\* peer. The record goes in the same transaction, or (the bug) in memory.
MakeChunks(new) ==
  \* the new chunks are live on the writer,
  /\ wState' = [c \in C |-> IF c \in new THEN "live" ELSE wState[c]]
  \* the durable record commits with them,
  /\ pendD' = IF PendInCreateTxn THEN pendD \cup new ELSE pendD
  \* or only memory holds it,
  /\ pendM' = IF PendInCreateTxn THEN pendM ELSE pendM \cup new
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
  /\ MakeChunks({"c1"})
  /\ UNCHANGED others /\ UNCHANGED <<wVec, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused>>

\* A request inserts a paragraph at the front: a new chunk c2 at place 1. c1
\* is kept, with its vector if it has one, one place down.
InsertFront ==
  \* only after the create, and only once;
  /\ art = "v1"
  /\ art' = "v2"
  \* the text now lists c2 then c1,
  /\ ptext' = <<"c2", "c1">>
  \* and c2's first place is 1.
  /\ recPos' = [recPos EXCEPT !["c2"] = 1]
  \* Only the new chunk is written and owed.
  /\ MakeChunks({"c2"})
  /\ UNCHANGED others /\ UNCHANGED <<wVec, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused>>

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
  /\ UNCHANGED others /\ UNCHANGED <<recPos, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused>>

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
  /\ IF wState[c] # "live" \/ (SkipIfVector /\ wVec[c] # None)
       \* gone, or embedded already: drop its record, nothing to embed;
       THEN /\ pendD' = pendD \ {c} /\ pendM' = pendM \ {c}
            /\ UNCHANGED others /\ UNCHANGED <<dst, dtext>>
       \* live and without a vector: note the text to embed, and move on to asking;
       ELSE /\ dtext' = [dtext EXCEPT ![c] = PlanText(c)]
            /\ dst' = [dst EXCEPT ![c] = "planned"]
            \* (the bug) the record is dropped already, before the vector lands.
            /\ pendD' = IF ClearWithVector THEN pendD ELSE pendD \ {c}
            /\ pendM' = IF ClearWithVector THEN pendM ELSE pendM \ {c}
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, dread, asked, fails, crashes, msgs, pState, pVec, pPend, refused>>

\* The drain asks the model for the planned text, outside any transaction.
\* The model answers, or fails while it still may.
AskOk(c) ==
  \* a planned chunk;
  /\ dst[c] = "planned"
  \* the call is made by the writer,
  /\ asked' = asked \cup {<<"writer", c>>}
  \* and its answer is kept for the write-back.
  /\ dst' = [dst EXCEPT ![c] = "answered"]
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dtext, dread, fails, crashes, msgs, pState, pVec, pPend, refused>>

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
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, dtext, dread, crashes, msgs, pState, pVec, pPend, refused>>

\* The write-back transaction opens and reads the chunk at its snapshot.
TxnRead(c) ==
  \* a chunk whose vector the drain holds;
  /\ dst[c] = "answered"
  \* it reads the chunk now, or (the bug) keeps what the plan saw: live, no vector.
  /\ dread' = [dread EXCEPT ![c] = IF RecheckInTxn THEN wState[c] ELSE "live"]
  /\ dhas' = [dhas EXCEPT ![c] = RecheckInTxn /\ wVec[c] # None]
  /\ dst' = [dst EXCEPT ![c] = "txn"]
  /\ UNCHANGED <<theirs, overwrote>>
  /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dtext, asked, fails, crashes, msgs, pState, pVec, pPend, refused>>

\* The write-back commits. If its read was validated and a delete or the other
\* node's vector committed since, regolith aborts it and it runs again with
\* the vector it holds. A live chunk without a vector gets it, the record goes
\* in the same commit, and the update goes to the peer. A chunk read as gone,
\* or as holding a vector already, only loses its record.
TxnCommit(c) ==
  \* an open write-back;
  /\ dst[c] = "txn"
  /\ IF RecheckInTxn /\ ValidatedRecheck /\ (wState[c] # dread[c] \/ (wVec[c] # None) # dhas[c])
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
                      /\ overwrote' = (overwrote \/ (wState[c] = "live" /\ wVec[c] # None))
                 \* gone or embedded already: nothing to write.
                 ELSE UNCHANGED <<wVec, msgs, overwrote>>
  /\ UNCHANGED <<dhas, theirs>>
  /\ UNCHANGED <<art, ptext, recPos, wState, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused>>

\* The write-back finds it can't store the vector. Nothing of the page is
\* written, and the next page leaves the chunk out and writes the others. The
\* chunk waits for a later turn, still owed, or (the bug) its record is dropped.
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
  /\ UNCHANGED <<art, ptext, recPos, wState, wVec, dtext, dread, asked, crashes, msgs, pState, pVec, pPend, refused>>

\* The other node's vector of a chunk reaches the writer as a merge. A live
\* chunk takes it; a deleted one drops it. The peer gets it too.
TheirVec(c) ==
  \* there is another node, and the writer made the chunk; once per chunk.
  /\ OtherNode
  /\ wState[c] # "none" /\ c \notin theirs
  /\ theirs' = theirs \cup {c}
  \* a live chunk now holds that vector,
  /\ wVec' = [wVec EXCEPT ![c] = IF wState[c] = "live" THEN Txt[c] ELSE @]
  \* and the peer is sent it.
  /\ msgs' = msgs \cup {<<"vec", c, Txt[c]>>}
  /\ UNCHANGED <<dhas, overwrote>>
  /\ UNCHANGED <<art, ptext, recPos, wState, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pState, pVec, pPend, refused>>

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
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, dtext, dread, asked, fails, msgs, pState, pVec, pPend, refused>>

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
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pVec, refused>>

\* The peer receives a chunk delete: the chunk and its vector go.
RecvDelete(c) ==
  \* a delete in flight;
  /\ <<"delete", c, None>> \in msgs
  /\ msgs' = msgs \ {<<"delete", c, None>>}
  \* the chunk is deleted here, whether or not its create came,
  /\ pState' = [pState EXCEPT ![c] = "deleted"]
  \* and holds no vector.
  /\ pVec' = [pVec EXCEPT ![c] = None]
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pPend, refused>>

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
              /\ pVec' = [pVec EXCEPT ![c] = v]
              /\ UNCHANGED refused
         \* the old check refuses a chunk that changes.
         ELSE /\ refused' = TRUE
              /\ UNCHANGED others /\ UNCHANGED <<pState, pVec>>
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread, asked, fails, crashes, pPend>>

\* (The bug) a peer that thinks it owes a chunk asks the model itself.
PeerAsk(c) ==
  \* a chunk the peer noted;
  /\ c \in pPend
  /\ pPend' = pPend \ {c}
  \* the peer makes a call of its own.
  /\ asked' = asked \cup {<<"peer", c>>}
  /\ UNCHANGED others /\ UNCHANGED <<art, ptext, recPos, wState, wVec, pendD, pendM, dst, dtext, dread, fails, crashes, msgs, pState, pVec, refused>>

\* The writer's own steps: requests, the drain and a crash.
WriterNext ==
  \/ CreateArticle \/ InsertFront \/ DeleteArticle \/ Crash
  \/ \E c \in C : Plan(c) \/ AskOk(c) \/ AskFail(c) \/ TxnRead(c) \/ TxnCommit(c) \/ WriteFail(c)

\* The peer's steps: receiving, and asking the model (only with the bug).
PeerNext ==
  \/ \E c \in C : RecvCreate(c) \/ RecvDelete(c) \/ PeerAsk(c)
  \/ \E c \in C, v \in Texts : RecvVec(c, v)

\* Any step of any node.
Next == WriterNext \/ PeerNext \/ \E c \in C : TheirVec(c)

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

\* Safety and the promise that the drain and the peer keep going.
SpecLive == Init /\ [][Next]_vars /\ Fairness

\* A live chunk on the writer that has no vector yet is still owed: by a
\* record on disk or in memory, or by the drain holding it right now.
INV_NeverForgotten ==
  \A c \in C : (wState[c] = "live" /\ wVec[c] = None) => (Owed(c) \/ dst[c] # "idle")

\* A chunk's vector, on either node, is the vector of its own text.
INV_VectorIsItsText ==
  \A c \in C : wVec[c] \in {None, Txt[c]} /\ pVec[c] \in {None, Txt[c]}

\* Only a live chunk holds a vector, on either node.
INV_NoVectorOnDeleted ==
  \A c \in C : (wVec[c] # None => wState[c] = "live") /\ (pVec[c] # None => pState[c] = "live")

\* Only the writer asks the model.
INV_OnlyWriterAsks ==
  \A call \in asked : call[1] = "writer"

\* The peer never refuses a vector the writer sent.
INV_NoVectorRefused == ~refused

\* The drain never writes over a vector a live chunk already holds.
INV_NotOverwritten == ~overwrote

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
====
