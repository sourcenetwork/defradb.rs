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
\* reply works through its items in turn: a document the peer may not receive,
\* the same document again (one question per document and reply), a document
\* the peer may receive, and a document of a collection the check does not
\* govern. The validator either answers a question at once or never answers it,
\* and a question it never answers spends one unit of the reply's budget.
\*
\* What must never happen:
\*   - the peer is answered with a document or a block it may not receive, by
\*     the groups it belongs to when the node answers;
\*   - the peer is answered with nothing for a document or a block it may
\*     receive, by the groups it belongs to when the node answers, unless the
\*     validator gave no answer about it, or the reply's budget was spent
\*     before that document is asked about;
\*   - a block of a collection the check does not govern is refused: the check
\*     only narrows what the node serves;
\*   - a reply asks the validator after its budget is spent, asks it about one
\*     document twice, or spends more than the one budget a reply has.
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
\*
\* What this model leaves out: a document whose heads cannot be read is answered
\* with nothing, whatever the check says, because the node has nothing it could
\* send; the code logs it and answers the other documents.
EXTENDS Naturals, FiniteSets, Sequences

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
  AskedId,            \* "Current": an old document ID is resolved before the check is asked | "AsSent": the check gets the ID the peer sent
  GovernedServes,     \* "Yes": a governed answer follows the check | "No": everything of a governed collection is refused
  FollowerParent,     \* "Required": a follower goes out only when its parent document may be received too | "Ignored": the follower's own verdict decides
  AnswerKept,         \* "PerReply": a document the reply already asked about is answered from the kept answer | "PerAsk": it is asked again
  SpentBudget,        \* "Refuses": a spent budget refuses the rest of what the validator governs without asking | "Ignored": the reply asks on
  SpentUngoverned     \* "Served": the reply serves a collection the check does not govern whatever is spent | "Refused": it is refused once the budget is spent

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
\* The asked-ID switch takes one of its two values.
ASSUME AskedId \in {"Current", "AsSent"}
\* The governed-answer switch takes one of its two values.
ASSUME GovernedServes \in {"Yes", "No"}
\* The follower-parent switch takes one of its two values.
ASSUME FollowerParent \in {"Required", "Ignored"}
\* The kept-reply-answer switch takes one of its two values.
ASSUME AnswerKept \in {"PerReply", "PerAsk"}
\* The spent-budget switch takes one of its two values.
ASSUME SpentBudget \in {"Refuses", "Ignored"}
\* The spent-ungoverned switch takes one of its two values.
ASSUME SpentUngoverned \in {"Served", "Refused"}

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
\* A document the peer may not receive, and a document that follows it, which
\* the peer may receive: a follower question about the first hands out the
\* second, so the reply hangs on both verdicts.
FollowerParentDoc == "doc_b"
FollowerDoc == "doc_a"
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
\* The documents one doc sync reply works through, in turn: a document the peer
\* may not receive, the same document again (the reply already knows its
\* answer), a document the peer may receive, and a document of a collection the
\* check does not govern.
ReplyItems == <<"doc_b", "doc_b", "doc_a", "free">>
\* The governed documents the reply keeps answers for.
ReplyDocs == Docs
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
FollowerAsks == { [path |-> "followers", collection |-> "governed", item |-> FollowerParentDoc] }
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
\* document of it, a follower only when it may receive the document whose
\* followers were asked about and each document that follows it, a collection
\* this node cannot name never, and anything of a collection the check does not
\* govern always, because the check only narrows.
Allowed(r, groups) ==
  CASE r.collection = "ungoverned" -> TRUE
    [] r.collection = "unknown" -> FALSE
    [] r.collection = "chunk" -> OwnerAllowed(Parent(r.item), groups)
    [] r.path = "history" -> HistoryAllows(groups)
    [] r.path = "followers" ->
         OwnerAllowed(FollowerParentDoc, groups) /\ OwnerAllowed(FollowerDoc, groups)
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
         ELSE (FollowerParent = "Required" => OwnerAllowed(FollowerParentDoc, groups))
              /\ OwnerAllowed(FollowerDoc, groups)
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
  last,    \* the last answer the node gave: whether one was given yet, the request, how it went, whether the peer might receive it then, and whether the reply's budget was spent before it was asked
  kept,    \* the verdict the node kept for each repeated request: "none", "serve" or "refuse"
  reply    \* the doc sync reply: how far it has got, the time it spent on the check's questions, the answer it remembers for each document, how many questions it asked about each, and whether it asked after its budget was spent

\* Every variable, for UNCHANGED.
vars == <<groups, last, kept, reply>>

\* The item of the reply that comes next, "done" once every item is answered.
NextItem ==
  IF reply.at <= Len(ReplyItems) THEN ReplyItems[reply.at] ELSE "done"
\* Whether the reply's spent budget leaves the item it is on refused without
\* asking, whatever the kept answer says.
RefusesWithoutAsking ==
  SpentBudget = "Refuses" /\ reply.spent >= ReplyLimit

\* Whether the reply remembers an answer for `d` and uses it instead of asking.
KeptAnswer(d) == AnswerKept = "PerReply" /\ reply.answer[d] # "none"
\* The outcome of an answer that served the document, refused it, refused it
\* because the reply's budget was spent before it was asked, or refused it
\* because the validator gave no answer.
OutcomeServed == "serve"
OutcomeRefused == "refuse"
OutcomeSpent == "spent"
OutcomeSilent == "silent"
\* The outcome of an answer the reply remembers for a document.
KeptOutcome(answer) ==
  CASE answer = "yes" -> OutcomeServed      \* the check said yes
    [] answer = "silent" -> OutcomeSilent   \* the check never answered
    [] OTHER -> OutcomeRefused              \* the check said no
\* One item of a doc sync reply asking for a governed document's heads.
ReplyAsk(d) == [path |-> "doc_sync", collection |-> "governed", item |-> d]
\* The answer the node gave about one item `d` of the reply, for the invariants.
ReplyLast(d, outcome, spentBefore) ==
  [given |-> TRUE,
   request |-> [path |-> "doc_sync", collection |-> "governed", item |-> d],
   served |-> outcome,
   allowedThen |-> Allowed(ReplyAsk(d), groups),
   spentBefore |-> spentBefore]

\* The start: the peer is in the first group, no answer has been given, the
\* node keeps no verdict, and no reply is under way.
Init ==
  /\ groups = {"groupA"}
  /\ last = [given |-> FALSE,
             request |-> [path |-> "doc_sync", collection |-> "governed", item |-> "doc_a"],
             served |-> OutcomeRefused, allowedThen |-> FALSE, spentBefore |-> FALSE]
  /\ kept = [r \in RepeatRequests |-> "none"]
  /\ reply = [at |-> 1,
              spent |-> 0,
              answer |-> [d \in ReplyDocs |-> "none"],
              asks |-> [d \in ReplyDocs |-> 0],
              late |-> FALSE]

\* The peer puts one request to the node and the node answers it, judged by
\* the groups the peer is in now. With the Cached switch a repeated request is
\* answered with the verdict the node kept from the earlier answer instead.
Ask(r) ==
  LET cached == IF r \in RepeatRequests THEN kept[r] # "none" ELSE FALSE
      verdict == IF cached THEN kept[r] ELSE IF NodeServes(r, groups) THEN "serve" ELSE "refuse"
      outcome == IF verdict = "serve" THEN OutcomeServed ELSE OutcomeRefused
  IN
  /\ r \in Requests
  /\ last' = [given |-> TRUE, request |-> r, served |-> outcome, allowedThen |-> Allowed(r, groups), spentBefore |-> FALSE]
  /\ kept' = IF VerdictKept = "Cached" /\ r \in RepeatRequests
            THEN [kept EXCEPT ![r] = verdict]
            ELSE kept
  /\ UNCHANGED <<groups, reply>>

\* The validator gives no answer in time, which frees its place on the node and
\* serves nothing. The SlowAnswer switch decides the answer: "Refuse" serves the
\* request nothing, also when the peer may receive it, because the node can't
\* tell, and "Serve" serves it anyway. Only a request the validator is asked
\* about can meet its silence, so never one of a collection it does not govern.
SlowAsk(r) ==
  /\ r \in Requests
  /\ r.collection # "ungoverned"
  /\ last' = [given |-> TRUE,
               request |-> r,
               served |-> IF SlowAnswer = "Serve" THEN OutcomeServed ELSE OutcomeSilent,
               allowedThen |-> Allowed(r, groups),
               spentBefore |-> FALSE]
  /\ UNCHANGED <<groups, kept, reply>>

\* The reply answers its next item, a document of the governed collection.
\* The question the reply asked about this document before is not asked again:
\* its answer is used and costs nothing. A question is asked only while the
\* reply has time left, and a document whose question a spent budget refuses is
\* refused without asking. A question the check answers at once costs nothing
\* and serves the document when the node serves it; a question the check never
\* answers refuses the document and spends one unit of the reply's budget.
ReplyDoc(d) ==
  LET ask == ReplyAsk(d)
      serves == NodeServes(ask, groups)
  IN
  /\ reply.at <= Len(ReplyItems)
  /\ NextItem = d
  /\ \/ \* the answer this reply already has for the document is used
        KeptAnswer(d)
        /\ reply' = [reply EXCEPT !.at = @ + 1]
        /\ last' = ReplyLast(d, KeptOutcome(reply.answer[d]), FALSE)
     \/ \* the budget is spent: the document is refused without asking
        ~KeptAnswer(d) /\ RefusesWithoutAsking
        /\ reply' = [reply EXCEPT !.at = @ + 1]
        /\ last' = ReplyLast(d, OutcomeSpent, TRUE)
     \/ \* the check answers at once: the document goes out when the node serves it
        ~KeptAnswer(d) /\ ~RefusesWithoutAsking
        /\ reply' = [reply EXCEPT !.at = @ + 1,
                               !.answer[d] = IF serves THEN "yes" ELSE "no",
                               !.asks[d] = @ + 1,
                               !.late = @ \/ reply.spent >= ReplyLimit]
        /\ last' = ReplyLast(d, IF serves THEN OutcomeServed ELSE OutcomeRefused, FALSE)
     \/ \* the check never answers: the document is refused, whether the peer may
        \* receive it or not, and one unit is spent
        ~KeptAnswer(d) /\ ~RefusesWithoutAsking
        /\ reply' = [reply EXCEPT !.at = @ + 1,
                               !.answer[d] = "silent",
                               !.asks[d] = @ + 1,
                               !.spent = @ + 1,
                               !.late = @ \/ reply.spent >= ReplyLimit]
        /\ last' = ReplyLast(d, OutcomeSilent, FALSE)
  /\ UNCHANGED <<groups, kept>>

\* The reply answers its next item, a document of a collection the check does
\* not govern. It goes out whatever the reply has spent on the check's
\* questions, and asks nothing.
ReplyFree ==
  LET refused == SpentUngoverned = "Refused" /\ reply.spent >= ReplyLimit
      outcome == IF refused THEN OutcomeRefused ELSE OutcomeServed
  IN
  /\ reply.at <= Len(ReplyItems)
  /\ NextItem = "free"
  /\ reply' = [reply EXCEPT !.at = @ + 1]
  /\ last' = [given |-> TRUE,
              request |-> [path |-> "doc_sync", collection |-> "ungoverned", item |-> "doc_free"],
              served |-> outcome,
              allowedThen |-> TRUE,
              spentBefore |-> refused]
  /\ UNCHANGED <<groups, kept>>

\* The peer leaves one of its groups, and the node answers nothing meanwhile.
\* The peer changes groups only before the reply answers its first item, so
\* the answers the reply keeps are all kept under the groups it started with.
Leave ==
  /\ reply.at = 1
  /\ \E g \in groups : groups' = groups \ {g}
  /\ UNCHANGED <<last, kept, reply>>

\* The peer joins a group it was not in, and the node answers nothing meanwhile.
Join ==
  /\ reply.at = 1
  /\ \E g \in Groups \ groups : groups' = groups \cup {g}
  /\ UNCHANGED <<last, kept, reply>>

\* The node answers any one request of the peer, answers the next item of a doc
\* sync reply, or the peer changes groups.
Next ==
  \/ \E r \in Requests : Ask(r)
  \/ \E r \in Requests : SlowAsk(r)
  \/ \E d \in ReplyDocs : ReplyDoc(d)
  \/ ReplyFree
  \/ Leave
  \/ Join

\* The run.
Spec == Init /\ [][Next]_vars

\* Invariant: no answer serves a document or a block the peer may not receive,
\* by the groups it belonged to when the node answered.
INV_NoRefusedDocumentServed ==
  last.given => (last.served = OutcomeServed => last.allowedThen)

\* Invariant: every answer serves a document or a block the peer may receive,
\* by the groups it belonged to when the node answered, unless the validator
\* gave no answer about it, or the reply's budget was spent before that document
\* was asked about.
INV_AllowedStillServed ==
  last.given =>
    (last.allowedThen /\ ~last.spentBefore /\ last.served # OutcomeSilent => last.served = OutcomeServed)

\* Invariant: a block of a collection the check does not govern is served,
\* whatever the reply spent on another collection.
INV_UngovernedBlockServed ==
  last.given => (last.request.collection = "ungoverned" => last.served = OutcomeServed)

\* Invariant: a doc sync reply spends no more than the one budget a reply has.
INV_ReplyInTime ==
  reply.spent <= ReplyLimit

\* Invariant: a doc sync reply never asks the check after its budget is spent.
INV_NoAskAfterSpent ==
  ~reply.late

\* Invariant: a doc sync reply asks the check about one document at most once.
INV_OneAskPerReply ==
  \A d \in ReplyDocs : reply.asks[d] <= 1
====
