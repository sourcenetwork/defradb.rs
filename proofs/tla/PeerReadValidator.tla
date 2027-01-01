---- MODULE PeerReadValidator ----
\* The story: an app embeds the node and keeps rows of two groups in one
\* collection without a policy. A peer belongs to some of those groups, so it
\* may have some documents of that collection and not others. One block holds a
\* value the two groups' documents share, so it belongs to both of them;
\* another block holds a value only one document uses; a third block is of the
\* collection but no document of it owns it here; a fourth is of another
\* collection the app's check does not govern at all, and the large value of
\* each governed document is asked for piece by piece. A chunk collection of the
\* governed collection holds the split text of those two documents. One of the
\* two documents carries an old ID that this node still maps to it, and one of
\* them has a follower document that a peer learns of by asking about its
\* parent. The collection also keeps a history a peer can ask for by collection
\* id, and the peer may name a collection this node does not know.
\*
\* Who acts: the peer, which asks the node for a document by id (doc sync),
\* for a block by id (a CAR request, with or without a rooted grant) or for the
\* pieces of a large value, asks for
\* a collection's history, and asks which documents follow one, and the node,
\* which answers from its store through one check the app supplies. The peer
\* also leaves its group and joins a group between asks, and then asks
\* the same thing again: the node answers each ask afresh, keeping no verdict
\* from the asks before it.
\*
\* What can happen: the peer asks any one of those things, leaves or joins a
\* group, and asks again, and the validator gives no answer in time. A doc sync
\* reply asks about its two documents in turn, and the validator never answers
\* any of them.
\*
\* What must never happen:
\*   - the peer is answered with a document or a block it may not receive, by
\*     the groups it belongs to when the node answers;
\*   - the peer is answered with nothing for a document or a block it may
\*     receive, by the groups it belongs to when the node answers;
\*   - a block of a collection the check does not govern is refused: the check
\*     only narrows what the node serves;
\*   - a reply whose validator never answers spends more than the one budget a
\*     reply has.
\*
\* Code it models (crates/database/p2p/src/sync/coordinator):
\*   PeerReadHeads in event_handler/doc_sync.rs asks may_serve_doc for each
\*   document whose heads it answers and for each follower it hands out, and
\*   may_serve_doc is in peer_read.rs beside governed_by_peer_read and
\*   may_serve_to, which event_handler/branchable_sync.rs also asks for a
\*   collection's history; event_handler/car.rs filter_car_response_blocks
\*   classifies and checks each answered block, with a rooted grant as well as
\*   without one, and for a block of a governed collection that no document here
\*   owns, governed_by_peer_read decides whether its collection is governed.
\*   access/peer_read.rs ReplyBudget is the one budget a reply has.
\*   crates/surfaces/p2p-adapter/src/peer_read_gate.rs DbPeerReadGate::decide
\*   and DbPeerReadGate::answer serve a shared block when any one owner may be
\*   received, resolve a chunk collection to its parent collection so its
\*   answers follow the parent's documents, and refuse a collection this node
\*   cannot name; crates/database/db/src/peer_read/mod.rs may_receive resolves
\*   an old document ID to the document's current ID before the check is asked.
\*   crates/surfaces/p2p-adapter/src/pieces/server.rs PieceServer::answer and
\*   PieceServer::app_allows ask the check for every answer about a large
\*   value's pieces, after the node's own check and within one ReplyBudget.
EXTENDS Naturals, FiniteSets

CONSTANTS
  DocSyncCheck,       \* "Checked": doc sync asks the check | "Skip": it answers every document asked for
  GrantCheck,         \* "Checked": a rooted grant's blocks are classified and checked | "Skip": they are answered with no check at all
  UnattributedGuard,  \* "Refuse": a block of the governed collection that no document owns is refused | "Skip": it is served
  UngovernedServes,   \* "Served": a block of a collection the check does not govern is served | "Refused": it is refused
  ChunkFollowsParent, \* "Resolved": a chunk collection's answers follow its parent collection | "Own": the chunk collection is asked itself and counts as not governed
  PieceCheck,         \* "Checked": a request for a piece of a large value asks the check | "Skip": it is answered without it
  VerdictKept,        \* "Fresh": the check is asked for every answer | "Cached": a repeated ask is answered with a kept verdict
  SlowAnswer,         \* "Refuse": a validator that gives no answer in time counts as a refusal | "Serve": it serves what was asked
  HistoryCheck,       \* "Checked": a collection history answer asks the check | "Skip": it answers with no check
  FollowerCheck,      \* "Checked": a follower document asks the check | "Skip": it is handed out with no check
  UnknownCollection,  \* "Refuse": a collection this node cannot name is refused | "Serve": it is served
  ReplyBudget,        \* "Whole": one budget for the whole reply | "PerQuestion": every question waits on its own
  AskedId,            \* "Current": an old document ID is resolved before the check is asked | "AsSent": the check gets the ID the peer sent
  GovernedServes      \* "Yes": a governed answer follows the check | "No": everything of a governed collection is refused

\* The doc sync switch takes one of its two values.
ASSUME DocSyncCheck \in {"Checked", "Skip"}
\* The rooted grant switch takes one of its two values.
ASSUME GrantCheck \in {"Checked", "Skip"}
\* The unattributed guard takes one of its two values.
ASSUME UnattributedGuard \in {"Refuse", "Skip"}
\* The ungoverned switch takes one of its two values.
ASSUME UngovernedServes \in {"Served", "Refused"}
\* The chunk switch takes one of its two values.
ASSUME ChunkFollowsParent \in {"Resolved", "Own"}
\* The piece switch takes one of its two values.
ASSUME PieceCheck \in {"Checked", "Skip"}
\* The kept-verdict switch takes one of its two values.
ASSUME VerdictKept \in {"Fresh", "Cached"}
\* The slow-validator switch takes one of its two values.
ASSUME SlowAnswer \in {"Refuse", "Serve"}
\* The history switch takes one of its two values.
ASSUME HistoryCheck \in {"Checked", "Skip"}
\* The follower switch takes one of its two values.
ASSUME FollowerCheck \in {"Checked", "Skip"}
\* The unknown-collection switch takes one of its two values.
ASSUME UnknownCollection \in {"Refuse", "Serve"}
\* The reply-budget switch takes one of its two values.
ASSUME ReplyBudget \in {"Whole", "PerQuestion"}
\* The asked-ID switch takes one of its two values.
ASSUME AskedId \in {"Current", "AsSent"}
\* The governed-answer switch takes one of its two values.
ASSUME GovernedServes \in {"Yes", "No"}

\* The groups the collection's rows belong to.
Groups == {"groupA", "groupB"}
\* The two documents the node holds in the governed collection.
Docs == {"doc_a", "doc_b"}
\* The group each document of the governed collection belongs to.
Owner(doc) == IF doc = "doc_a" THEN "groupA" ELSE "groupB"
\* Whether the peer may receive a document, by the groups it belongs to now.
OwnerAllowed(doc, groups) == Owner(doc) \in groups
\* The blocks the peer can ask for in the governed collection: one of each
\* document, the one both documents share, and one no document owns here.
Blocks == {"block_a", "block_b", "block_shared", "block_unowned"}
\* The documents that own each block; the shared block holds a value both
\* documents use, and nothing here owns the last one.
BlockOwners ==
  [blk \in Blocks |->
     CASE blk = "block_a" -> {"doc_a"}
       [] blk = "block_b" -> {"doc_b"}
       [] blk = "block_shared" -> {"doc_a", "doc_b"}
       [] OTHER -> {}]
\* The chunk documents of the governed collection's chunk collection.
Chunks == {"chunk_a", "chunk_b"}
\* The parent document of a chunk, whose answers the chunk's answers follow.
Parent(chunk) == IF chunk = "chunk_a" THEN "doc_a" ELSE "doc_b"
\* An old ID of doc_b that this node still maps to doc_b. The check knows no
\* document by that ID.
DocBOld == "doc_b_old"
\* A collection id this node cannot name at all.
UnnamedId == "ungoverned_elsewhere"
\* The document a follower question is about, and the document that follows it.
FollowerDoc == "doc_a"
FollowerOf == "doc_b"
\* The current ID of a document asked for by `item`: the ID the node resolves
\* an old ID to before the check is asked.
Current(item) == IF item = DocBOld THEN "doc_b" ELSE item
\* What the check answers about `item`: for an ID it knows, whether the peer may
\* receive that document; for an ID it cannot match to any document, yes.
CheckAllows(item, groups) ==
  IF item \in Docs THEN OwnerAllowed(item, groups) ELSE TRUE
\* Whether the peer may receive a collection's history: a history is the whole
\* collection, so it goes out only when the peer may receive some document of
\* it.
HistoryAllows(groups) == \E doc \in Docs : OwnerAllowed(doc, groups)
\* The documents one doc sync reply asks the check about, in turn.
ReplyDocs == {"doc_a", "doc_b"}
\* The time one reply may spend on the check's questions, in units of one
\* question that is never answered.
ReplyLimit == 1

\* Asking a governed document's heads by doc sync.
DocSyncs == { [path |-> "doc_sync", collection |-> "governed", item |-> doc] : doc \in Docs }
\* Asking for a piece of a governed document's large value.
PieceAsks == { [path |-> "piece", collection |-> "governed", item |-> doc] : doc \in Docs }
\* Asking a governed document by an old ID this node still maps to it.
OldIdAsks == { [path |-> "doc_sync", collection |-> "governed", item |-> DocBOld] }
\* Asking a chunk's heads by doc sync.
ChunkDocSyncs == { [path |-> "doc_sync", collection |-> "chunk", item |-> chunk] : chunk \in Chunks }
\* Asking a governed block by CAR, with no rooted grant.
CarAsks == { [path |-> "car", collection |-> "governed", item |-> blk] : blk \in Blocks }
\* Asking a governed block by CAR under a rooted grant.
GrantAsks == { [path |-> "car_granted", collection |-> "governed", item |-> blk] : blk \in Blocks }
\* Asking the ungoverned collection's block under a rooted grant.
FreeAsks == { [path |-> "car_granted", collection |-> "ungoverned", item |-> "block_free"] }
\* Asking a chunk's block by CAR under a rooted grant.
ChunkGrantAsks == { [path |-> "car_granted", collection |-> "chunk", item |-> chunk] : chunk \in Chunks }
\* Asking the governed collection's history by collection id.
HistoryAsks == { [path |-> "history", collection |-> "governed", item |-> "collection_head"] }
\* Asking which documents follow a document of the governed collection.
FollowerAsks == { [path |-> "followers", collection |-> "governed", item |-> FollowerDoc] }
\* Asking for a document of a collection this node cannot name.
UnknownAsks == { [path |-> "doc_sync", collection |-> "unknown", item |-> "doc_u"] }
\* Every question the peer can put to the node.
Requests ==
  DocSyncs \cup PieceAsks \cup OldIdAsks \cup ChunkDocSyncs \cup CarAsks \cup GrantAsks
  \cup FreeAsks \cup ChunkGrantAsks \cup HistoryAsks \cup FollowerAsks
  \cup UnknownAsks
\* The questions the peer asks again, which a node that keeps a verdict could
\* answer from it: one governed document and one governed block.
RepeatRequests ==
  { [path |-> "doc_sync", collection |-> "governed", item |-> "doc_a"],
    [path |-> "car_granted", collection |-> "governed", item |-> "block_a"] }

\* The rule the node is meant to follow: a governed document only when the
\* peer may receive that document (an old ID by its current document), a
\* governed block only when it may receive one of its owners, a chunk as its
\* parent document, a collection's history only when it may receive some
\* document of it, a follower only when it may receive the follower, a
\* collection this node cannot name never, and anything of a collection the
\* check does not govern always, because the check only narrows.
Allowed(r, groups) ==
  CASE r.collection = "ungoverned" -> TRUE
    [] r.collection = "unknown" -> FALSE
    [] r.collection = "chunk" -> OwnerAllowed(Parent(r.item), groups)
    [] r.path = "history" -> HistoryAllows(groups)
    [] r.path = "followers" -> OwnerAllowed(FollowerOf, groups)
    [] r.path = "doc_sync" -> OwnerAllowed(Current(r.item), groups)
    [] r.path = "piece" -> OwnerAllowed(r.item, groups)
    [] OTHER -> \E doc \in BlockOwners[r.item] : OwnerAllowed(doc, groups)

\* Whether the node serves a governed block when its check runs: an owned
\* block when any one owner may be received, and a block no document owns only
\* when the unattributed guard is off.
GovernedBlockServed(blk, groups) ==
  IF BlockOwners[blk] = {} THEN UnattributedGuard = "Skip"
  ELSE \E doc \in BlockOwners[blk] : OwnerAllowed(doc, groups)

\* What the node answers, request by request, with the switches set as in the
\* config and the peer in these groups: doc sync, an old ID, a large
\* value's pieces, CAR, CAR under a
\* rooted grant, a chunk of the governed collection, the ungoverned collection,
\* a collection history, a follower, and a collection this node cannot name.
NodeServes(r, groups) ==
  CASE r.collection = "ungoverned" -> UngovernedServes = "Served"
    [] r.collection = "unknown" -> UnknownCollection = "Serve"
    [] GovernedServes = "No" -> FALSE
    [] r.collection = "chunk" ->
         IF ChunkFollowsParent = "Own" THEN TRUE
         ELSE IF r.path = "doc_sync" /\ DocSyncCheck = "Skip" THEN TRUE
         ELSE IF r.path # "doc_sync" /\ GrantCheck = "Skip" THEN TRUE
         ELSE OwnerAllowed(Parent(r.item), groups)
    [] r.path = "history" ->
         IF HistoryCheck = "Skip" THEN TRUE
         ELSE HistoryAllows(groups)
    [] r.path = "followers" ->
         IF FollowerCheck = "Skip" THEN TRUE
         ELSE OwnerAllowed(FollowerOf, groups)
    [] r.path = "doc_sync" ->
         IF DocSyncCheck = "Skip" THEN TRUE
         ELSE IF AskedId = "AsSent" THEN CheckAllows(r.item, groups)
         ELSE OwnerAllowed(Current(r.item), groups)
    [] r.path = "piece" ->
         IF PieceCheck = "Skip" THEN TRUE
         ELSE OwnerAllowed(r.item, groups)
    [] r.path = "car" -> GovernedBlockServed(r.item, groups)
    [] OTHER ->
         IF GrantCheck = "Skip" THEN TRUE
         ELSE GovernedBlockServed(r.item, groups)

VARIABLES
  groups,  \* the groups the peer belongs to now
  last,    \* the last answer the node gave: whether one was given yet, the request, whether it was served, and whether the peer might receive it then
  kept,    \* the verdict the node kept for each repeated request: "none", "serve" or "refuse"
  reply    \* the doc sync reply if it is under way: whether it went out yet, how many of its documents were asked, and the time it spent on them

\* Every variable, for UNCHANGED.
vars == <<groups, last, kept, reply>>

\* The start: the peer is in the first group, no answer has been given, the
\* node keeps no verdict, and no reply is under way.
Init ==
  /\ groups = {"groupA"}
  /\ last = [given |-> FALSE,
             request |-> [path |-> "doc_sync", collection |-> "governed", item |-> "doc_a"],
             served |-> FALSE, allowedThen |-> FALSE]
  /\ kept = [r \in RepeatRequests |-> "none"]
  /\ reply = [given |-> FALSE, asked |-> 0, spent |-> 0]

\* The peer puts one request to the node and the node answers it, judged by
\* the groups the peer is in now. With the Cached switch a repeated request is
\* answered with the verdict the node kept from the earlier answer instead.
Ask(r) ==
  LET cached == IF r \in RepeatRequests THEN kept[r] # "none" ELSE FALSE
      verdict == IF cached THEN kept[r] ELSE IF NodeServes(r, groups) THEN "serve" ELSE "refuse"
      served == verdict = "serve"
  IN
  /\ r \in Requests
  /\ last' = [given |-> TRUE, request |-> r, served |-> served, allowedThen |-> Allowed(r, groups)]
  /\ kept' = IF VerdictKept = "Cached" /\ r \in RepeatRequests
            THEN [kept EXCEPT ![r] = verdict]
            ELSE kept
  /\ UNCHANGED <<groups, reply>>

\* The validator gives no answer in time, which frees its place on the node and
\* serves nothing. The SlowAnswer switch decides the answer: "Refuse" serves the
\* request nothing, as the check refuses a document it cannot clear, and
\* "Serve" serves it anyway. Modelled for a request the rule refuses: a slow
\* question the peer may receive is not this bug.
SlowAsk(r) ==
  /\ r \in Requests
  /\ ~Allowed(r, groups)
  /\ last' = [given |-> TRUE, request |-> r, served |-> SlowAnswer = "Serve", allowedThen |-> FALSE]
  /\ UNCHANGED <<groups, kept, reply>>

\* The doc sync reply asks the check about the next of its two documents, and
\* the check never answers. With ReplyBudget "Whole" a question is asked only
\* while the reply has time left, so the second document is refused without
\* asking and the reply goes out after one unit; with "PerQuestion" every
\* question waits on its own, so the reply spends two units before it goes out.
\* Nothing is served either way.
AskNext ==
  LET next == reply.asked + 1
      canAsk == next <= Cardinality(ReplyDocs)
                /\ (ReplyBudget = "PerQuestion" \/ reply.spent < ReplyLimit)
  IN
  /\ ~reply.given
  /\ IF canAsk
     THEN reply' = [given |-> FALSE, asked |-> next, spent |-> reply.spent + 1]
     ELSE reply' = [given |-> TRUE, asked |-> reply.asked, spent |-> reply.spent]
  /\ UNCHANGED <<groups, last, kept>>

\* The peer leaves one of its groups, and the node answers nothing meanwhile.
Leave ==
  /\ \E g \in groups : groups' = groups \ {g}
  /\ UNCHANGED <<last, kept, reply>>

\* The peer joins a group it was not in, and the node answers nothing meanwhile.
Join ==
  /\ \E g \in Groups \ groups : groups' = groups \cup {g}
  /\ UNCHANGED <<last, kept, reply>>

\* The node answers any one request of the peer, works through a doc sync
\* reply, or the peer changes groups.
Next ==
  \/ \E r \in Requests : Ask(r)
  \/ \E r \in Requests : SlowAsk(r)
  \/ AskNext
  \/ Leave
  \/ Join

\* The run.
Spec == Init /\ [][Next]_vars

\* Invariant: no answer serves a document or a block the peer may not receive,
\* by the groups it belonged to when the node answered.
INV_NoRefusedDocumentServed ==
  last.given => (last.served => last.allowedThen)

\* Invariant: every answer serves a document or a block the peer may receive,
\* by the groups it belonged to when the node answered.
INV_AllowedStillServed ==
  last.given => (last.allowedThen => last.served)

\* Invariant: a block of a collection the check does not govern is served.
INV_UngovernedBlockServed ==
  last.given => (last.request.collection = "ungoverned" => last.served)

\* Invariant: a doc sync reply whose validator never answers spends no more
\* than the one budget a reply has.
INV_ReplyInTime ==
  reply.given => reply.spent <= ReplyLimit
====
