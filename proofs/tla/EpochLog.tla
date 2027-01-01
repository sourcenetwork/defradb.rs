---- MODULE EpochLog ----
\* The story. A log is ONE GOVERNED DOCUMENT in a DefraDB collection. A
\* block of the log is a composite block of that document. It names its
\* parent as the single entry in its `heads`, and its height is its
\* `priority`, which is inside the block. It also names its epoch and the
\* block that started its epoch, and may carry a HANDOFF. A person starts
\* a log alone, brings in a counterparty, then more, and can remove one;
\* each change is a handoff entry. Two blocks with one parent are two
\* heads of the document: a FORK. Both merge, on every node. Nothing at
\* merge looks at "the current head". What a reader is told is worked out
\* afterwards.
\*
\* Content and address. The address of a block (its CID) covers the slot
\* that holds its proposer's signature, so one content can arrive under
\* several addresses. A block is its CONTENT DIGEST: parents, forks and
\* signed statements are all about content. Two addresses with one
\* content are one block. Block names in this model are content digests.
\*
\* Who decides. A COMMITTEE is an ordered list of seats, each one identity
\* key with a whole-number weight of at least 1. Its QUORUM is the
\* smallest weight above two thirds of the total, floor(2W/3) + 1. The
\* first committee is written in the ROOT of the log, which is part of
\* the collection's identity. After that only an accepted handoff changes
\* it. The node's access-control state (ACP) is a copy made from accepted
\* handoffs. ACP may hold a document back at the door (PARK it); it is
\* never read by the verdict.
\*
\* Three kinds of signed thing.
\*  - A CHECKPOINT STATEMENT by a seat: (author, epoch, this log, height,
\*    content digest). A seat makes one, as its own act, only after its
\*    consensus engine finalized that block: it sees the finalization,
\*    RESERVES the block in its durable record, then RELEASES the
\*    statement, and may crash between any two. It reserves only a valid
\*    block that extends everything it reserved in the epoch.
\*  - A CERTIFICATE document: a block together with links to checkpoint
\*    statements. Anyone holding the statements can put one together;
\*    sets too small to count exist and are rejected.
\*  - A FINALIZATION document: the engine's own finalization certificate
\*    of a block, signed for THIS log and epoch (a signing namespace), and
\*    published together with a SEGMENT: the bodies of the blocks from
\*    just above an accepted block (`from`) up to the finalized block. A
\*    seat publishes it when its engine finalized a block it will not
\*    checkpoint: the block or one under it in the epoch breaks a rule,
\*    or it is not on one chain with the seat's record (the seat then
\*    stops for the epoch, and the stop is written with the record).
\* The slot signature of a block is its proposer's and counts for nothing.
\*
\* The engine is not looked into. What any engine must give is stated in
\* CanFinalize: while a committee is within its bound (total weight +
\* lying weight < 2 * quorum) it finalizes only valid blocks on one chain
\* per epoch; above the bound, anything; an honest seat's engine never
\* signs a finalization of an invalid block or of a block above one; an
\* honest seat's engine may sign finalizations of two conflicting blocks
\* (a vote is no promise). A finalization of a block finalizes the blocks
\* of its epoch under it, and the engine may NEVER show a seat a
\* finalization of those: the seat then signs checkpoints bottom-up, the
\* unsigned ancestors first, each reserved in its record before release.
\*
\* The verdict on a document, from its own bytes and ONE named input, an
\* accepted block: for a certificate the block with its parent's content,
\* for a finalization document the block its segment hangs from. (A
\* block with several heads, never valid, names each head as an input.)
\*   REJECT at once if its signers do not carry the quorum weight of the
\*     committee it names (the committee of the block that started its
\*     epoch), or it is a finalization signed for another log or epoch.
\*     This test alone never makes evidence: the name is only a claim;
\*   DEFER while the named input is not an accepted block;
\*   REJECT if, read against that accepted block, it names the wrong
\*     epoch start. A child of a terminal block belongs to the committee
\*     the handoff names, whatever epoch number it writes; a finalization
\*     document is rejected if any link of its segment names a wrong one.
\*     From here on the committee is AUTHENTICATED: it is the committee
\*     an accepted block gives;
\*   EVIDENCE if it is a finalization document, or a certificate of a
\*     block that breaks a rule (more than one head, priority not one
\*     above the parent's, a handoff too few approved, an old epoch number
\*     after its handoff): it merges, is never built on, convicts the
\*     signers of a rule-breaking block;
\*   ACCEPT otherwise.
\* A block with several heads waits until EVERY head is an accepted
\* block (it may wait for ever), is rejected unless every head gives the
\* epoch start it names, and is then evidence. No head is picked.
\* The work is constant, except that a finalization document is checked
\* along its segment. The verdict never reads the order of arrival, other
\* heads, evidence against a signer, ACP, or the node's anchor.
\*
\* Joiners and pruning. The verdict is "valid relative to an accepted
\* parent entry". An invitation carries the inviter's anchor AND the
\* accepted entry for it (the terminal block and its certificate). The
\* joiner takes that one entry as accepted on the inviter's word, without
\* judging it; this is a delivery of an entry, not a verdict, so two
\* nodes holding the same documents and entries still give the same
\* verdicts. What a node must keep: the root; the SPINE, every terminal
\* block with its certificate (each terminal block's `base` field is the
\* digest of the terminal block before it, so the spine is linked); and
\* everything from its anchor up. Interior blocks of epochs under the
\* anchor can be dropped. A joiner does not check the spine in this
\* model; it trusts its inviter for the one entry.
\*
\* The read. From the accepted blocks, the evidence and the node's ANCHOR
\* (the root; later a terminal block the node pinned once a block of the
\* next epoch was accepted on it; or the anchor an inviter handed over):
\* ignore everything not on one chain with the anchor; if what is above
\* the anchor is one chain whose end does not break a rule, that is the
\* log; otherwise the log is HALTED and only the shared part is read.
\*
\* Which models this refines, and how far that is checked.
\*  - proofs/tla/GovernanceContract.tla, by a real INSTANCE (Contract,
\*    below). Its Writes are the documents here; its Entries and field
\*    keys are content digests ("an accepted block with this content");
\*    Needs of a document is its parent's content; Self and Refs are
\*    empty; Bad is BadSet. Its `held` is what the validator can read
\*    (seen), `arrived` and `final` are the documents held and their
\*    verdicts, `queue` is the re-drive queue. REFINES_Contract checks in
\*    TLC that every step here is a step of the contract or leaves its
\*    state alone, and REF_NoSplit, REF_RejectIntrinsic, REF_AwaitSound
\*    and REF_AcceptHeld are the contract's own invariants read through
\*    the instance.
\*    What the mapping HIDES, so the refinement says nothing about it:
\*     - Late rejects. The contract rejects a Bad document on first
\*       sight. Here a document naming a wrong epoch start, or a
\*       finalization with a broken segment, is rejected only once its
\*       input is read. Until then the mapping counts it as NOT ARRIVED
\*       (LateBad): its wait, its place in the waiting index and its
\*       re-drive are invisible to the contract, and so is whether it is
\*       ever decided (the contract's L1).
\*     - The host levers are set so they never act: index capacity
\*       (MaxIndexed above every run), restarts, recovery, re-push,
\*       forgetting and GC. Nothing here is checked under a full index,
\*       a restart or a forgotten rejection.
\*     - The contract's fairness and liveness (L1 to L4) are not checked
\*       through the instance; liveness here is this model's own.
\*     - Evidence maps to the contract's Accept: the contract cannot
\*       tell a block that may be built on from one that may not.
\*     - A joiner's anchor entry is mapped as an entry delivered, never
\*       as a document judged.
\*     - A wait on "an accepted block with this content" is mapped to
\*       the contract's field wait (FieldAwait): it is released by the
\*       block being ACCEPTED, which the contract's `held` stands for.
\*  - proofs/tla/GovernanceMerge.tla is not instantiated: it is the merge
\*    path under the same contract, and its DINV_NoSplit is REF_NoSplit.
\*  - proofs/tla/HeadSet.tla models an earlier, per-key COLLECTION head
\*    mechanism and proofs/tla/HeadPublication.tla the publication of a
\*    document's head; both are about storage transactions and neither
\*    can be instantiated from here. That two sibling updates of one
\*    document both stay heads is taken as given for the store. What is
\*    checked here is the verdict's side only, INV_SiblingsBothLand: no
\*    document is refused or kept waiting because a sibling merged first.
\*  - proofs/lean/ProtocolStatement.lean: a checkpoint statement is its
\*    Statement with the epoch as domain part, the height as position and
\*    the content digest as payload; two by one seat at one height with
\*    different payloads are its IsFork.
\*
\* What must never happen (the invariants below, by name).
\*  - A split, an absence reject, an unsound wait: the four REF_ checks.
\*  - INV_VerdictSound: a recorded verdict differs from the one worked
\*    out afresh from the documents held, with no order, anchor or ACP.
\*  - INV_InForce: a block accepted without quorum weight of STATEMENTS
\*    from the committee in force, or before its parent can be read.
\*  - INV_BlocksValid: an accepted block that breaks a rule.
\*  - INV_SiblingsBothLand: see above.
\*  - INV_NoFalseHalt: a node is halted while everything it merged is one
\*    chain of contents with no rule-breaking block.
\*  - INV_ForkHalts, INV_RuleBreakHalts: a node holds two conflicting
\*    merged blocks that part in an epoch at or after its anchor, or a
\*    merged rule-breaking block above its anchor, and is not halted.
\*  - INV_NoHonestStopsInBound, INV_NoHonestConvicted: an honest seat
\*    stops inside the bound; an honest holder of a good key has two
\*    conflicting statements in an epoch, or signed an invalid block.
\*  - INV_Accountable: two accepted conflicting blocks whose sibling
\*    certificates do not share statement signers of weight 2 * quorum -
\*    total, all of them liars or broken keys.
\*  - INV_HaltAuthenticated: a node is halted by a document that does not
\*    carry quorum weight, for this log, of a committee whose epoch start
\*    the node accepted, in an epoch at or after its anchor.
\*  - INV_AnchoredUnaffected: a document of a committee retired under a
\*    node's anchor, of any kind, halts it or changes its read.
\*  - PROP_StopIsForever: a seat forgets that it stopped.
\*  - INV_HeldConflictStops: an honest seat holds two conflicting
\*    finalizations of an epoch and has not stopped.
\*  - INV_SpineLinks: an entry taken on trust is not the certified
\*    terminal block the node is anchored at.
\*  - INV_ReadAgreement, INV_ReadLinked, INV_ReadGapless (above the
\*    anchor), PROP_HaltMonotone, PROP_ReadNeverRewrites: as their
\*    comments say.
\* What must always happen. PROP_EventuallyRead: an accepted block on one
\* chain with a synced node's anchor is in time read by it unless it is
\* halted. PROP_Progress: wanted blocks are in time certified.
\* PROP_ForkSeen: every node with no anchor is in time halted by a fork.
\* PROP_EngineBreakSeen: when the engine finalized an invalid block, every
\* synced node is in time halted. PROP_ConflictSeen: the same when it
\* finalized two conflicting blocks and an honest seat can be reached.
\*
\* What this assumes.
\*  - Digests do not collide; a signature of an unbroken key is its
\*    holder's. Keys are abstract: a seat is an identity that signs.
\*  - The engine contract in CanFinalize, and nothing else about it.
\*  - A seat's record, with its stops, survives a crash and is never
\*    rolled back or copied.
\*  - A seat holds, or can fetch, the body of every block its engine
\*    finalized directly or from above. A seat that cannot signs nothing
\*    above the missing block and cannot publish a segment through it:
\*    that stall is silent and is NOT modelled.
\*  - SYNC ON CONNECT (the delivery premise): a node in Synced runs an
\*    explicit sync of the log document on join, on connect and on anchor
\*    install, so it is in time handed every document. Replication alone
\*    does not promise this. Red_Limit_NoSyncNoHalt drops it.
\*  - An invitation carries the inviter's anchor and its entry, and the
\*    inviter is honest about that entry.
\*  - The store lands sibling heads (HeadSet) and re-drives waiters
\*    (GovernanceMerge); the index never fills in these runs.
\*  - Fairness: one weak fairness over the reliable steps (delivery to
\*    synced nodes, each node's own landing, re-drive and ACP copy, the
\*    steps of reachable honest seats, engine finalizations and
\*    certificates that need no liar). Nothing for liars, forgers, key
\*    breaks, crashes, pins or invitations.
\*  - Committees are well formed; a handoff that is not is an invalid
\*    block to a validator.
\*
\* The guards, and the failure each RED plants.
\*  - VerdictPure off: reject what conflicts with an accepted block.
\*  - OneHead, TerminalRule, ApprovalRule off (validator only): a block
\*    with two heads, an old epoch going on, an under-approved handoff is
\*    accepted.
\*  - CommitteeFromChain off: the parent need not be read.
\*  - AnchorOnlyRead off: the anchor is read by the verdict.
\*  - AcpIdle off: the verdict counts only signers the node's ACP lists.
\*  - EvidenceIdle off: a seat with a fork proof against it stops counting.
\*  - SlotIdle off: the proposer's slot signature counts as a statement.
\*  - ByWeight off: heads are counted, not weight.
\*  - ByContent off: the read tells heads apart by address.
\*  - BackwardLink off: below the anchor the read trusts signatures.
\*  - SeatChecks off: a seat signs what its engine finalized, unchecked.
\*  - SignAfterFinal off: a seat reserves when it votes.
\*  - FinForkIdle off: two conflicting finalization documents convict the
\*    seats in both.
\*  - Record "volatile": a crash loses the record.
\*  - AuthEvidence off: a block with two heads is evidence on the weight
\*    of the committee it names itself, before anything is read.
\*  - TerminalBase off: a child of a terminal block that keeps the old
\*    epoch number is read under the retired committee.
\*  - FinBound off: a finalization signed for another log counts here.
\*  - StopDurable off: a crash forgets that the seat stopped.
\*  - StopOnSight off: a seat stops only for a block against its record,
\*    so two finalizations received before any reservation stop nobody.
\*
\* Limits, each a RED that is not a guard.
\*  - A lying sole founder forks; readers of one head each follow it.
\*  - Without sync on connect a node holding one head never halts.
\*  - A founder that lied at the handoff, to nodes that pinned one side.
\*  - After a key break a node with no anchor follows a forged handoff.
\*  - A retired key that keeps a seat is lying weight once broken.
\*  - Everyone-needed committees: one unreachable seat stops the log, and
\*    a pair cannot hand off against one of the two.
\*  - An invalid block finalized above the bound while every honest seat
\*    is unreachable: nobody publishes the finalization, no reader halts.
\*
\*  - Liars at or above a third: the engine finalizes two rival blocks,
\*    both certificates are published, readers halt, nobody is convicted.
\*    Naming the liars needs the engine's nullify-and-finalize evidence
\*    as a document, which is not modelled.
\*
\* Not covered: the inside of the engine (proofs/tla/Simplex.tla); its
\* own evidence kinds; sparse checkpoints; recovery from a halt; a check
\* of the spine by a joiner, and a lying inviter; a seat that cannot
\* fetch a finalized block's body; byte limits; the store's index
\* capacity and restarts; a record that is rolled back or cloned; key
\* types and rotation; whether the log is one document or one document
\* per block (the vocabulary here is the first; the fixes do not depend
\* on it).
\*
\* The pure decisions and their proposed Lean signatures:
\*   Quorum      quorum : Committee -> Nat
\*   Comm        committeeOf : Root -> Block -> Committee
\*   BaseVia     epochStart : Block -> Block -> Digest (child, head)
\*   BlockOK     blockValid : Committee -> Block -> List Block -> Bool
\*   Counts      certified : Committee -> List Statement -> Bool
\*   Judge       judge : Root -> List Block -> Document -> Verdict
\*               Verdict = accept | evidence | reject | defer digests
\*   SegOK       segmentValid : Block -> List Block -> Bool
\*   ReadSet, Halted   read : List Document -> List Document -> Digest -> Read
\*   CanReserve  maySign : Record -> Block -> sign | wait | stop
\*   Rival       conflicts : Record -> List Finalization -> Block -> Bool
\*   Covered     finalFor : List Finalization -> Block -> Bool
\*   MustPublish mustPublish : Record -> List Finalization -> Finalization -> Bool
\*   ForkProof   forkProof : Statement -> Statement -> Bool
\*   Pinnable    mayPin : Read -> Digest -> Bool
\*   AcpAdmits   acpAdmits : Projection -> Document -> Bool (door only)
\* The rules a second model has to match, stated exactly.
\*  1. Several heads. A document whose block has more than one head has
\*     NO verdict (defer) until every head is an accepted block; with
\*     none or some held it never halts anybody. Then: reject unless
\*     every head gives the epoch start it names; else evidence.
\*  2. Ancestry. x is under y if x = y or x is under ANY head of y. An
\*     evidence block with several heads is attached above EACH head.
\*  3. Ends. Take the anchor and every merged block (accepted or
\*     evidence) that the anchor is under; the ends are those with no
\*     other of them above. HALTED: more than one end, or an end that is
\*     evidence of a rule-break (for a finalization document: an invalid
\*     block anywhere in its segment).
\*  4. What is read. The accepted blocks that are under every end; for
\*     an end with several heads, under every one of its heads. This
\*     includes the anchor and the accepted blocks under the anchor that
\*     the node still holds: their links are checked by digest from the
\*     anchor down, their signatures are not asked again. A reader that
\*     walks only upward returns exactly the part at and above the
\*     anchor; the two agree there.
\*  5. What a read promises. Blocks at and under the anchor never leave
\*     a read. Blocks above the anchor can leave it when a halt comes:
\*     the read then shrinks to the part under every end. A halt never
\*     ends. So an application may act irreversibly only on blocks at
\*     or under its PIN; above it, a read is the present agreement.
\*  6. The pin. The anchor is a pin the node's owner moves; reading
\*     never moves it (Advance has no fairness and is open only to
\*     Advancers). mayPin(t): the node is not halted; t is a terminal
\*     block in its read, higher than the present anchor; and an
\*     accepted block names t as its epoch start. Advance takes the
\*     highest such t, which is unique because an unhalted read is one
\*     chain. The ordinary progress tip is the end of the read and is
\*     never trusted for anything: the limits about pins (a founder
\*     that lied at the handoff, a forged handoff after a key break)
\*     touch only nodes that chose to pin, and a node that pins nothing
\*     and syncs holds both sides and halts.
\*  7. Conflict at a seat. A seat stops for an epoch when it is shown a
\*     finalization that is not on one chain with a block it reserved
\*     OR with a finalization it holds in that epoch. Once stopped it
\*     publishes every finalization it holds in the epoch, including
\*     the one for the valid block it signed, and may still release
\*     statements for blocks it reserved before stopping.
\*
\* DefraDB. The verdict is the contract of `MergeValidator` in
\* crates/database/db/src/merge/governance/validator.rs; its answers are
\* `MergeVerdict` in crates/database/db/src/merge/governance/verdict.rs;
\* the one input is an `Awaited` field key in
\* crates/database/db/src/merge/governance/awaited.rs, where `Deferral`
\* also has the parked case; the parent is read through `MergeView` in
\* crates/database/db/src/merge/governance/view.rs. Nothing in the code
\* builds a certificate, a finalization document or an anchor yet.
\* What that interface CANNOT express today (the list of changes):
\*  - `MergeVerdict` has Accept, Reject and Defer: no evidence verdict
\*    (merged, never built on).
\*  - `MergeView` reads blocks and fields a node HOLDS; it cannot ask
\*    "is there an ACCEPTED block with this content digest". The wait
\*    and the parent read here both need that.
\*  - `Awaited::ImmutableField` is released by any composite merging
\*    with that field value, not by one being accepted.
\*  - No verdict input for a finalization document's segment, no anchor
\*    entry, no durable seat record.
EXTENDS Naturals, FiniteSets, Sequences                      \* numbers, set sizes and ordered lists

CONSTANTS
  Keys,               \* every identity key that can sign
  Liars,              \* the keys whose holders lie
  Offline,            \* the honest keys whose holders cannot be reached
  Crashers,           \* the honest keys whose holders may crash
  Nodes,              \* the database nodes
  Synced,             \* the nodes that run the explicit sync of the log document
  Advancers,          \* the nodes that pin a buried terminal block as their anchor
  Joiners,            \* the nodes that start from an invitation
  Inviters,           \* the nodes that hand out invitations
  AcpNodes,           \* the nodes whose ACP copy lags and parks documents at the door
  Blk,                \* every block content that can exist, by content digest
  Genesis,            \* the committee written in the log's root
  FinMint,            \* every finalization certificate the engine can produce
  Wanted,             \* the blocks whose certificate is what progress means
  Mint,               \* every other document that can be put together
  Sees,               \* for each node, the documents it can ever be handed
  BreakAt,            \* the terminal blocks whose committee's keys can break
  VerdictPure,        \* GREEN TRUE; Red_VerdictReadsLocal FALSE
  OneHead,            \* GREEN TRUE; Red_TwoHeadsAccepted FALSE
  TerminalRule,       \* GREEN TRUE; Red_NoTerminalRule FALSE
  CommitteeFromChain, \* GREEN TRUE; Red_SelfCertified FALSE
  ApprovalRule,       \* GREEN TRUE; Red_NoApprovalRule FALSE
  AnchorOnlyRead,     \* GREEN TRUE; Red_AnchorInVerdict FALSE
  AcpIdle,            \* GREEN TRUE; Red_VerdictReadsAcp FALSE
  EvidenceIdle,       \* GREEN TRUE; Red_EvidenceRemovesSeat FALSE
  SlotIdle,           \* GREEN TRUE; Red_SlotCounts FALSE
  ByWeight,           \* GREEN TRUE; Red_HeadCount FALSE
  ByContent,          \* GREEN TRUE; Red_ForksByAddress FALSE
  BackwardLink,       \* GREEN TRUE; Red_NoBackwardLink FALSE
  SeatChecks,         \* GREEN TRUE; Red_SeatSignsUnchecked FALSE
  SignAfterFinal,     \* GREEN TRUE; Red_ReserveAtVote FALSE
  FinForkIdle,        \* GREEN TRUE; Red_FinForkConvicts FALSE
  StopOnSight,        \* GREEN TRUE; Red_ReceiptBeforeReserve FALSE
  AuthEvidence,       \* GREEN TRUE; Red_UnauthenticatedEvidence FALSE
  TerminalBase,       \* GREEN TRUE; Red_RetiredKeyHaltsAnchored FALSE
  FinBound,           \* GREEN TRUE; Red_FinNotBound FALSE
  StopDurable,        \* GREEN TRUE; Red_StopNotDurable FALSE
  Record              \* GREEN "durable"; Red_NoDurableRecord "volatile"

\* The root, the content digests, an empty slot and every document.
Root == "R"                                                  \* the digest of the log's root
Blocks == DOMAIN Blk                                         \* the content digests of all blocks
NoSlot == "-"                                                \* a block that carries no proposer signature
Here == "here"                                               \* this log and epoch, as a signing namespace
AllDocs == Mint \cup FinMint                                 \* certificates and finalization documents

\* ---- Committees ----

\* The keys that hold a seat of committee C.
SeatSet(C) == {C.seats[i] : i \in 1..Len(C.seats)}           \* each seat's key
\* The weight of the first i seats of C whose key is in S.
RECURSIVE SumW(_, _, _)                                      \* adds seat by seat
SumW(C, S, i) == IF i = 0 THEN 0                             \* no seats left
                 ELSE (IF C.seats[i] \in S THEN C.weight[i] ELSE 0) + SumW(C, S, i - 1)  \* count seat i once
\* The weight of the seats of C whose key is in S. Other keys add nothing.
Weight(C, S) == SumW(C, S, Len(C.seats))                     \* over all seats
\* The whole weight of committee C.
Total(C) == Weight(C, SeatSet(C))                            \* every seat
\* The quorum of C: the smallest weight above two thirds of the total.
Quorum(C) == (2 * Total(C)) \div 3 + 1                       \* never a free choice
\* The head-count version of the same formula, for the RED that counts heads.
HeadQuorum(C) == (2 * Len(C.seats)) \div 3 + 1               \* above two thirds of the seats
\* Committee C is well formed.
WellFormed(C) ==
  /\ Len(C.seats) >= 1 /\ Len(C.weight) = Len(C.seats)       \* not empty, a weight per seat
  /\ Cardinality(SeatSet(C)) = Len(C.seats)                  \* no key holds two seats
  /\ \A i \in 1..Len(C.weight) : C.weight[i] >= 1            \* every seat weighs something
  /\ C.approve >= 1 /\ C.approve <= Total(C)                 \* an approval weight that can be met

\* ---- Blocks ----

\* The heads a block sits on: the entries of its `heads`; a first block
\* has none and sits on the root. A block with several heads is never
\* accepted, and every rule below is asked of each of its heads alike.
Heads(b) == IF Blk[b].heads = {} THEN {Root} ELSE Blk[b].heads  \* never empty
\* The height of a block is its priority; the root is at 0.
Height(b) == IF b = Root THEN 0 ELSE Blk[b].priority         \* read from the block
\* Whether block b carries a handoff: it names seats for a next epoch.
IsHandoff(b) == IF b = Root THEN FALSE ELSE Blk[b].seats # <<>>  \* the root is not a block
\* Whether x is y or an ancestor of y by head links. The root is under
\* all. Only the read and the properties walk links; the verdict does not.
RECURSIVE Anc(_, _)                                          \* walks parent links
Anc(x, y) == IF x = Root THEN TRUE ELSE IF y = Root THEN FALSE  \* the root is under all, and over none
             ELSE IF x = y THEN TRUE ELSE \E h \in Heads(y) : Anc(x, h)  \* down from y, through any head
\* Whether two blocks are on one chain.
OnChain(x, y) == Anc(x, y) \/ Anc(y, x)                      \* one is under the other
\* The block that started b's epoch, as b itself names it.
Base(b) == Blk[b].base                                       \* a field of the block
\* What that field has to be if head h is the parent, read off h alone.
\* A child of a terminal block always belongs to the committee the
\* handoff names, whatever epoch number it writes. tb off is the RED
\* that lets such a child stay under the retired committee.
BaseVia(tb, b, h) ==
  IF h = Root THEN Root                                      \* the log starts at the root
  ELSE IF IsHandoff(h) /\ (tb \/ Blk[b].epoch = Blk[h].epoch + 1) THEN h  \* the parent closed the epoch before
  ELSE Blk[h].base                                           \* same epoch as the parent
\* Block b names the epoch start that every one of its heads gives.
BaseOK(tb, b) == \A h \in Heads(b) : Base(b) = BaseVia(tb, b, h)  \* one head: its parent; several: all agree
\* The blocks of b's epoch up to and including b.
EpochAnc(b) == {x \in Blocks : Blk[x].base = Blk[b].base /\ Anc(x, b)}  \* its own epoch's part of its chain
\* The committee a starting block creates: the root's, or the one its
\* handoff names. This is the only place a committee comes from.
Comm(base) == IF base = Root THEN Genesis                    \* epoch 0
              ELSE [seats |-> Blk[base].seats, weight |-> Blk[base].weight,  \* who and how heavy,
                    approve |-> Blk[base].approve]           \* and what a handoff needs
\* The committee block b names for its epoch.
CommOf(b) == Comm(Base(b))                                   \* from the block it says started the epoch

ASSUME Liars \subseteq Keys /\ Offline \subseteq Keys \ Liars /\ Crashers \subseteq Keys \ Liars  \* sets of keys
ASSUME Synced \subseteq Nodes /\ Advancers \subseteq Nodes /\ AcpNodes \subseteq Nodes  \* sets of nodes
ASSUME Joiners \subseteq Nodes /\ Inviters \subseteq Nodes   \* sets of nodes
ASSUME Root \notin Blocks                                    \* the root is not a block
ASSUME BreakAt \subseteq Blocks /\ Wanted \subseteq Blocks   \* only blocks can be named
ASSUME Sees \in [Nodes -> SUBSET AllDocs]                    \* a node is handed only documents that can exist
ASSUME \A d \in Mint : d.kind \in {"cert", "fin"}            \* the two kinds of document
ASSUME \A d \in FinMint : d.kind = "fin" /\ d.slot = NoSlot /\ d.ns = Here  \* the engine's certificates, signed for this log
ASSUME WellFormed(Genesis)                                   \* the first committee is well formed
ASSUME \A b \in Blocks : Blk[b].seats # <<>> => WellFormed(Comm(b))  \* and so is every one a handoff names
ASSUME {VerdictPure, OneHead, TerminalRule, CommitteeFromChain, ApprovalRule, AnchorOnlyRead,  \* each guard
        AcpIdle, EvidenceIdle, SlotIdle, ByWeight, ByContent, BackwardLink, SeatChecks,        \* is a switch,
        SignAfterFinal, FinForkIdle, StopOnSight, AuthEvidence, TerminalBase, FinBound, StopDurable} \subseteq BOOLEAN  \* on or off
ASSUME Record \in {"durable", "volatile"}                    \* whether a seat's record survives a crash

\* The keys that cannot be trusted now: liars and broken keys.
Faulty(broke) == Liars \cup broke                            \* either kind
\* Committee C is within its bound: any two quorums share an honest seat.
Sound(C, broke) == Total(C) + Weight(C, Faulty(broke)) < 2 * Quorum(C)  \* total + lying < 2 * quorum

\* ---- The rules, as switches ----

\* The run's switches, as one record.
Live == [pure |-> VerdictPure, one |-> OneHead, term |-> TerminalRule, auth |-> AuthEvidence,  \* one field
         chain |-> CommitteeFromChain, appr |-> ApprovalRule, anch |-> AnchorOnlyRead,  \* per guard
         idle |-> EvidenceIdle, slot |-> SlotIdle, byw |-> ByWeight,  \* of the
         tbase |-> TerminalBase, fbound |-> FinBound]        \* validator
\* Every rule on: what the properties and every honest seat go by.
Strict == [pure |-> TRUE, one |-> TRUE, term |-> TRUE, chain |-> TRUE, appr |-> TRUE,  \* nothing
           anch |-> TRUE, idle |-> TRUE, slot |-> TRUE, byw |-> TRUE, auth |-> TRUE,  \* switched
           tbase |-> TRUE, fbound |-> TRUE]                  \* off

\* Signers S certify under committee C.
Counts(G, C, S) ==
  IF G.byw THEN Weight(C, S) >= Quorum(C)                    \* by weight
  ELSE Cardinality(SeatSet(C) \cap S) >= HeadQuorum(C)       \* RED: by head
\* Block b's handoff, if it has one, carries enough approving weight of
\* the committee it leaves.
Approved(G, b) ==
  \/ ~IsHandoff(b)                                           \* nothing to approve
  \/ ~G.appr                                                 \* RED: nobody checks
  \/ Weight(CommOf(b), Blk[b].approvals) >= CommOf(b).approve  \* enough weight approved
\* Block b sits rightly on its parent: one head, priority one above the
\* parent's, and the right epoch.
StepOK(G, b) ==
  /\ G.one => Cardinality(Blk[b].heads) <= 1                 \* exactly one head (none on the root); RED: any
  /\ \A p \in Heads(b) :                                     \* against its parent (RED: each head):
       IF p = Root THEN Blk[b].priority = 1 /\ Blk[b].epoch = 0  \* first block of the log
       ELSE /\ Blk[b].priority = Blk[p].priority + 1         \* one higher
            /\ IF IsHandoff(p)                               \* the parent closed its epoch
                 THEN \/ Blk[b].epoch = Blk[p].epoch + 1     \* so this is the next epoch
                      \/ (~G.term /\ Blk[b].epoch = Blk[p].epoch)  \* RED: or the old epoch goes on
                 ELSE Blk[b].epoch = Blk[p].epoch            \* same epoch as the parent
\* Block b follows the rules, looking at it and its parent only.
BlockOK(G, b) == StepOK(G, b) /\ Approved(G, b)              \* constant work

\* ---- Documents and the verdict ----

\* The blocks that have a document among A.
CpBlocks(A) == {d.block : d \in A}                           \* one content per document
\* The blocks a finalization document carries with it: those from just
\* above the accepted block it hangs from (d.from) up to its own block.
\* The publisher sends their bodies along; that is what a reader needs.
Seg(d) == {x \in Blocks : Anc(x, d.block) /\ ~Anc(x, d.from)}  \* the hash-linked segment
\* The segment of finalization document d hangs together: its block is
\* above d.from, the epoch started at or below d.from, and every block
\* in it names the epoch start its parent gives. So, once d.from is an
\* accepted block, the committee d names is the committee in force.
SegOK(d) ==
  /\ Anc(d.from, d.block)                                    \* it hangs from that block
  /\ Base(d.block) = Root \/ (d.from # Root /\ Anc(Base(d.block), d.from))  \* the epoch start is accepted too
  /\ \A x \in Seg(d) : BaseOK(TRUE, x)                       \* each link names its epoch rightly
\* The inputs of document d, each an accepted block named by content. A
\* certificate: the block's heads (one, its parent; none for a first
\* block). A finalization document: the block its segment hangs from.
NeedsOf == [d \in AllDocs |->                               \* for each document:
              IF d.kind = "fin" THEN {d.from} \ {Root}       \* the block under its segment
              ELSE Heads(d.block) \ {Root}]                  \* accepted blocks with its heads' contents
\* Key k has checkpoint statements for two blocks of one epoch that are
\* not on one chain, going by the certificates among D.
ForkProof(k, D) ==
  \E d1, d2 \in D : /\ d1.kind = "cert" /\ d2.kind = "cert"  \* two certificates
                    /\ k \in d1.signers \cap d2.signers      \* k's statement is in both
                    /\ Base(d1.block) = Base(d2.block)       \* in one epoch
                    /\ k \in SeatSet(CommOf(d1.block))       \* where it held a seat
                    /\ ~OnChain(d1.block, d2.block)          \* and the two contents conflict
\* The signers of document d that count: its linked statements, less
\* what two REDs take away, plus what one RED adds. A is what the node
\* accepted and P the keys its ACP lists; neither is read when GREEN.
Counted(G, A, P, d) ==
  ((IF G.idle THEN d.signers ELSE {k \in d.signers : ~ForkProof(k, A)})  \* RED: a convicted seat stops counting
     \cap P)                                                 \* RED: only keys the local ACP lists
  \cup (IF G.slot THEN {} ELSE {d.slot})                     \* RED: the proposer's slot counts too
\* The verdict on document d. S is the set of contents the validator can
\* read (accepted blocks). The anchor a is read only by a RED. Nothing is
\* evidence until the committee it names is the one an accepted block
\* gives: the weight test alone, on the document's own claim, never
\* makes evidence.
Judge(G, S, A, a, P, d) ==
  LET b == d.block IN                                        \* the content it is about
  IF ~Counts(G, CommOf(b), Counted(G, A, P, d)) THEN "reject"  \* too little weight for the committee it names
  ELSE IF ~G.auth /\ Cardinality(Blk[b].heads) > 1 THEN "evidence"  \* RED: two heads, before anything is read
  ELSE IF d.kind = "fin" THEN                                \* the engine's certificate:
    (IF G.fbound /\ d.ns # Here THEN "reject"                \* signed for another log or epoch
     ELSE IF d.from # Root /\ d.from \notin S THEN "defer"   \* the block under its segment cannot be read yet
     ELSE IF ~SegOK(d) THEN "reject"                         \* its segment does not hang together
     ELSE "evidence")                                        \* kept, never built on
  ELSE IF G.chain /\ ~(Heads(b) \ {Root} \subseteq S) THEN "defer"  \* a head cannot be read yet
  ELSE IF G.chain /\ ~BaseOK(G.tbase, b) THEN "reject"       \* read against the parent: wrong epoch start
  ELSE IF ~BlockOK(G, b) THEN "evidence"                     \* certified by the committee in force, and breaks a rule
  ELSE IF ~G.pure /\ \E x \in S : ~OnChain(x, b) THEN "reject"  \* RED: it conflicts with a block I accepted
  ELSE IF ~G.anch /\ ~OnChain(a, b) THEN "reject"            \* RED: it is off my anchor's chain
  ELSE "accept"                                              \* a valid certified block
\* Judge every waiting document among D, again and again, until nothing
\* changes, with every rule on, no order, no anchor and no ACP. s holds
\* the accepted documents, the evidence and the rejected ones so far.
RECURSIVE Settle(_, _)                                       \* one more round per link of a waiting chain
Settle(s, D) ==
  LET wait == D \ (s.acc \cup s.brk \cup s.rej)              \* the documents with no verdict yet
      v(d) == Judge(Strict, CpBlocks(s.acc), s.acc, Root, Keys, d)  \* what the strict verdict says now
      t == [acc |-> s.acc \cup {d \in wait : v(d) = "accept"},   \* newly accepted
            brk |-> s.brk \cup {d \in wait : v(d) = "evidence"}, \* newly kept as evidence
            rej |-> s.rej \cup {d \in wait : v(d) = "reject"}]   \* newly rejected
  IN IF t = s THEN s ELSE Settle(t, D)                       \* stop when a round changes nothing
\* The verdicts on documents D worked out afresh, relative to entries
\* E taken as accepted to start with (none, or a joiner's anchor entry).
PureFrom(E, D) == Settle([acc |-> E, brk |-> {}, rej |-> {}], D)  \* valid relative to accepted entries
\* The same from nothing.
Pure(D) == PureFrom({}, D)                                   \* from the root alone
\* A document carries quorum weight of statements for the committee it names.
Certified(d) == Counts(Strict, CommOf(d.block), d.signers)   \* on its own bytes
\* The documents that are rejected whenever they are judged: too little
\* weight; a certificate naming the wrong epoch start; a finalization
\* document for another log or with a broken segment. The contract's Bad.
BadSet == {d \in AllDocs : \/ ~Certified(d)                  \* wrong on its own bytes
             \/ (d.kind = "cert" /\ ~BaseOK(TRUE, d.block))  \* or against its parent
             \/ (d.kind = "fin" /\ (d.ns # Here \/ ~SegOK(d)))}  \* or against what it hangs from

\* ---- The read ----

\* What tells two heads apart: the content, or (RED) content and slot.
Id(d) == [b |-> d.block, s |-> IF ByContent THEN NoSlot ELSE d.slot]  \* an address has the slot in it
\* The ends of the branches a node looks at, given what it accepted (A),
\* the evidence it keeps (K) and its anchor a: the anchor and every merged
\* block above it, keeping those with no other block above them.
TipIds(A, K, a) ==
  LET B == {[b |-> a, s |-> NoSlot]} \cup {Id(d) : d \in {e \in A \cup K : Anc(a, e.block)}}  \* the anchor and what is above
  IN {t \in B : \A u \in B : (Anc(t.b, u.b) /\ u.b # t.b) => FALSE}  \* nothing strictly above
\* The contents at those ends.
Tips(A, K, a) == {t.b : t \in TipIds(A, K, a)}               \* by content digest
\* The blocks among evidence K that break a rule.
BreakBlocks(K) ==
  {d.block : d \in {e \in K : IF e.kind = "fin" THEN \E x \in Seg(e) : ~BlockOK(Strict, x)  \* an invalid block in its segment
                                ELSE ~BlockOK(Strict, e.block)}}  \* or the certified block itself
\* The log is halted: more than one head, or a rule-break at the end.
Halted(A, K, a) ==
  \/ Cardinality(TipIds(A, K, a)) > 1                        \* two heads above the anchor
  \/ Tips(A, K, a) \cap BreakBlocks(K) # {}                  \* or the committee broke a rule
\* Block x is under end t. An end with several heads is evidence that
\* hangs from each of them: x must be under every one.
Below(x, t) == IF Cardinality(Heads(t)) > 1 THEN \A h \in Heads(t) : Anc(x, h) ELSE Anc(x, t)  \* under t, or under all its heads
\* The blocks the node reads: accepted blocks under every end.
ReadSet(A, K, a) ==
  LET shared == {x \in CpBlocks(A) : \A t \in Tips(A, K, a) : Below(x, t)}  \* accepted, and under every end
  IN IF BackwardLink THEN shared                             \* below the anchor: the anchor's own ancestors
     ELSE {x \in shared : Height(x) >= Height(a)}            \* RED: below the anchor, instead,
          \cup {x \in CpBlocks(A) : Height(x) < Height(a)}   \* any block a signature vouches for

\* ---- State ----

\* ecert: the finalization certificates the engine has produced.
\* fin[k]: the blocks the engine of honest key k has shown it as final
\*   and still holds; a crash empties it.
\* rec[k]: the blocks k has reserved, its durable record.
\* sigs: the checkpoint statements honest holders have released, each a
\*   pair of author and content (epoch and height are the content's).
\* stopped: pairs of honest key and epoch start where the seat was shown
\*   a block against its record and signs no more.
\* docs: every document that has been put together or published.
\* real: the blocks the engine finalized while their committee was within
\*   its bound, from the root on. broken: the keys anyone can sign with.
\*   No node sees either.
\* held[n], acc[n], brk[n], rej[n]: the documents node n holds, and those
\*   it accepted, keeps as evidence, rejected.
\* seen[n]: the contents node n's validator can read: accepted blocks
\*   that have landed. queue[n]: waiters to judge again.
\* anchor[n]: the block node n trusts. acp[n]: the keys its ACP lists.
\* given[n]: the anchor entry a joiner took on its inviter's word.
VARIABLES ecert, fin, rec, sigs, stopped, docs, real, broken,  \* seats and the world,
          held, acc, brk, rej, seen, queue, anchor, acp, given  \* and the nodes, as listed above
\* The variables in groups, to say briefly what a step leaves alone.
seat == <<fin, rec, sigs, stopped>>                          \* what seats change
world == <<ecert, docs, real, broken>>                       \* what exists
merge == <<held, acc, brk, rej, seen, queue>>                \* what merging changes
local == <<anchor, acp, given>>                              \* a node's own settings
vars == <<seat, world, merge, local>>                        \* all of it

\* The keys whose holders follow the rules.
Honest == Keys \ Liars                                       \* everyone who is not a liar

\* Every variable holds a value of the right kind.
TypeOK ==
  /\ ecert \subseteq FinMint                                 \* engine certificates of this run
  /\ fin \in [Honest -> SUBSET Blocks] /\ rec \in [Honest -> SUBSET Blocks]  \* per honest key
  /\ sigs \subseteq Honest \X Blocks                         \* released statements
  /\ stopped \subseteq Honest \X (Blocks \cup {Root})        \* a key and the start of an epoch
  /\ docs \subseteq AllDocs /\ real \subseteq Blocks /\ broken \subseteq Keys  \* documents, blocks, keys
  /\ held \in [Nodes -> SUBSET docs]                         \* a node holds only what exists
  /\ \A n \in Nodes : acc[n] \cup brk[n] \cup rej[n] \subseteq held[n]  \* verdicts on held documents
  /\ \A n \in Nodes : acc[n] \cap rej[n] = {} /\ brk[n] \cap (acc[n] \cup rej[n]) = {}  \* one verdict at most
  /\ \A n \in Nodes : seen[n] \subseteq CpBlocks(acc[n]) /\ queue[n] \subseteq held[n]  \* read and re-drive
  /\ anchor \in [Nodes -> Blocks \cup {Root}] /\ acp \in [Nodes -> SUBSET Keys]  \* a block; a set of keys
  /\ given \in [Nodes -> SUBSET docs] /\ \A n \in Nodes : given[n] \subseteq acc[n]  \* entries taken on trust

\* What node n reads, whether it is halted, and what has no verdict yet.
R(n) == ReadSet(acc[n], brk[n], anchor[n])                   \* the read
Hlt(n) == Halted(acc[n], brk[n], anchor[n])                  \* the halt
Waiting(n) == held[n] \ (acc[n] \cup brk[n] \cup rej[n])     \* documents with no verdict

\* The start: nothing is final, signed, put together, held or pinned.
Init ==
  /\ ecert = {} /\ fin = [k \in Honest |-> {}] /\ rec = [k \in Honest |-> {}]  \* nothing final or reserved
  /\ sigs = {} /\ stopped = {}                               \* nothing signed, nobody stopped
  /\ docs = {} /\ real = {} /\ broken = {}                   \* nothing exists, nothing is broken
  /\ held = [n \in Nodes |-> {}] /\ acc = [n \in Nodes |-> {}]  \* nodes hold nothing
  /\ brk = [n \in Nodes |-> {}] /\ rej = [n \in Nodes |-> {}]   \* and have judged nothing
  /\ seen = [n \in Nodes |-> {}] /\ queue = [n \in Nodes |-> {}]  \* nothing to read or judge again
  /\ anchor = [n \in Nodes |-> Root]                         \* everyone starts from the root
  /\ acp = [n \in Nodes |-> SeatSet(Genesis)]                \* ACP starts as a copy of the root's committee
  /\ given = [n \in Nodes |-> {}]                            \* nothing is taken on trust

\* ---- The engine ----

\* The epoch of block b has started: its starting block has a certificate.
Started(b) ==
  Base(b) = Root \/ \E d \in docs : d.kind = "cert" /\ d.block = Base(b) /\ Certified(d)  \* the handoff is certified
\* The blocks the engine has finalized.
Shown == CpBlocks(ecert)                                     \* one per engine certificate
\* The blocks the engine could finalize, for the RED that reserves on a vote.
Offered == CpBlocks(FinMint)                                 \* every proposal there can be
\* The engine can produce finalization certificate f. This is the whole
\* engine contract. A finalization of a block finalizes the blocks of
\* its epoch under it too, and the engine need never produce a
\* certificate of their own for those. Always: enough weight of the
\* block's committee signed, no unreachable seat did, and no honest seat
\* signed if the block or one under it is invalid. Within the bound
\* also: all of them are valid, and the block is on one chain with
\* everything finalized before in its epoch.
CanFinalize(f) ==
  /\ f \in FinMint \ ecert /\ Started(f.block)               \* new, in an epoch that has started
  /\ Certified(f) /\ f.signers \cap Offline = {}             \* quorum weight, from seats that can be reached
  /\ (\E x \in EpochAnc(f.block) : ~BlockOK(Strict, x)) => f.signers \cap Honest = {}  \* honest engines refuse invalid blocks
  /\ Sound(CommOf(f.block), broken) =>                       \* the contract, within the bound:
       /\ \A x \in EpochAnc(f.block) : BlockOK(Strict, x)    \* valid blocks,
       /\ \A c \in Shown : Base(c) = Base(f.block) => OnChain(c, f.block)  \* on one chain with what was final
\* The engine finalizes a block.
EngineFinalize(f) ==
  /\ CanFinalize(f)                                          \* the contract allows it
  /\ ecert' = ecert \cup {f}                                 \* the certificate exists
  /\ real' = IF Sound(CommOf(f.block), broken) /\ (Base(f.block) = Root \/ Base(f.block) \in real)  \* in the bound, on the real log:
               THEN real \cup EpochAnc(f.block) ELSE real    \* remember it, and what it finalizes under it
  /\ UNCHANGED <<seat, docs, broken, merge, local>>          \* nothing else moves

\* ---- The seats ----

\* Key k may act as a seat for block b: its holder is honest and
\* reachable, holds a seat in b's epoch, the epoch has started, and k is
\* in no other epoch of the same number.
SeatFor(k, b) ==
  /\ k \in Honest \ Offline /\ k \in SeatSet(CommOf(b))      \* an honest, reachable seat of the epoch
  /\ Started(b)                                              \* the epoch has started
  /\ \A c \in fin[k] \cup rec[k] : Blk[c].epoch = Blk[b].epoch => Base(c) = Base(b)  \* one epoch of each number
\* Block b goes against k's record: k reserved a block of the same epoch
\* that is not on one chain with it.
Against(k, b) == \E c \in rec[k] : Base(c) = Base(b) /\ ~OnChain(c, b)  \* a conflict it can verify by links
\* Block b conflicts with something seat k knows of in the epoch: a block
\* it reserved, or a finalization it holds, reserved or not. The RED
\* looks at the record only.
Rival(k, b) ==
  \/ Against(k, b)                                           \* against its record
  \/ StopOnSight /\ \E c \in fin[k] : Base(c) = Base(b) /\ ~OnChain(c, b)  \* or against a finalization it holds
\* Phase 1. The engine of seat k can show it block b as final. Blocks
\* come in any order, and a block's ancestors may never be shown.
CanPresent(k, b) == SeatFor(k, b) /\ b \in Shown \ fin[k]     \* finalized, and new to this seat
\* Block x is final for seat k: its engine showed it x or a block of the
\* same epoch above x. The seat is assumed to hold the bodies of these
\* blocks; a seat that cannot fetch one signs nothing above it.
Covered(k, x) == \E c \in fin[k] : x \in EpochAnc(c)           \* finalized directly or from above
\* The engine shows block b to seat k. The seat stops for the epoch if b
\* conflicts with a block it reserved or with a finalization it already
\* holds: two conflicting finalizations are the trigger by themselves,
\* in whichever order they and the reservation come. The stop is written
\* with the record in the same step.
Present(k, b) ==
  /\ CanPresent(k, b)                                        \* the engine has it
  /\ fin' = [fin EXCEPT ![k] = @ \cup {b}]                   \* the seat holds the finalization
  /\ stopped' = IF Rival(k, b) THEN stopped \cup {<<k, Base(b)>>} ELSE stopped  \* refuse, and stop for the epoch
  /\ UNCHANGED <<rec, sigs, world, merge, local>>            \* nothing else moves
\* Phase 2, first step. Seat k can reserve block b: the block is final
\* for it, follows the rules, and extends everything k reserved in this
\* epoch, one block at a time: so it signs bottom-up, an unsigned
\* ancestor before the block the engine showed.
CanReserve(k, b) ==
  /\ SeatFor(k, b) /\ b \notin rec[k]                        \* a seat, and a block not yet reserved
  /\ <<k, Base(b)>> \notin stopped                           \* it has not stopped in this epoch
  /\ IF SignAfterFinal THEN Covered(k, b) ELSE b \in Offered  \* RED: at vote time, before any finalization
  /\ SeatChecks => BlockOK(Strict, b)                        \* the seat checks the rules itself
  /\ \A h \in Heads(b) : h = Base(b) \/ h \in rec[k]         \* one block at a time
  /\ ~Against(k, b)                                          \* and nothing in its record conflicts
\* Seat k writes block b into its record.
Reserve(k, b) ==
  /\ CanReserve(k, b)                                        \* the seat may reserve it
  /\ rec' = [rec EXCEPT ![k] = @ \cup {b}]                   \* written before any statement leaves
  /\ UNCHANGED <<fin, sigs, stopped, world, merge, local>>   \* nothing else moves
\* Phase 2, second step. Seat k can release its statement for a reserved
\* block. After a crash this is the same step again, on the same block.
\* A stopped seat may still release what it reserved before it stopped:
\* the reservation is the promise, and the statement conflicts with
\* nothing the seat signed.
CanRelease(k, b) ==
  /\ k \in Honest \ Offline /\ b \in rec[k]                  \* reserved first
  /\ <<k, b>> \notin sigs                                    \* not out yet
\* Seat k lets its checkpoint statement for block b out.
Release(k, b) ==
  /\ CanRelease(k, b)                                        \* the seat may release it
  /\ sigs' = sigs \cup {<<k, b>>}                            \* the statement leaves the seat
  /\ UNCHANGED <<fin, rec, stopped, world, merge, local>>    \* nothing else moves
\* Seat k must publish finalization certificate f: its engine holds the
\* block, and the block or one of its epoch under it breaks a rule, or k
\* has stopped in that epoch. A stopped seat publishes EVERY finalization
\* it holds in the epoch, the one for the block it signed too: a reader
\* halts on the pair, and neither alone shows a conflict. It publishes
\* each certificate with the
\* bodies of the blocks from the last accepted block up (its segment).
MustPublish(k, f) ==
  /\ k \in Honest \ Offline /\ f \in ecert \ docs            \* a reachable seat, a certificate not yet out
  /\ f.block \in fin[k]                                      \* that its engine showed it
  /\ \/ \E x \in EpochAnc(f.block) : ~BlockOK(Strict, x)     \* it finalizes an invalid block,
     \/ <<k, Base(f.block)>> \in stopped                     \* or the seat has stopped in that epoch
\* Seat k publishes the engine's certificate as a document.
PublishFin(k, f) ==
  /\ MustPublish(k, f)                                       \* it refused this block
  /\ docs' = docs \cup {f}                                   \* the certificate is a document now
  /\ UNCHANGED <<seat, ecert, real, broken, merge, local>>   \* nothing else moves
\* Seat k crashes and restarts. The engine's finalizations are fetched
\* again later. The record is on disk, unless the RED says otherwise.
Crash(k) ==
  /\ k \in Crashers /\ fin[k] # {}                           \* something is lost
  /\ fin' = [fin EXCEPT ![k] = {}]                           \* what the engine held in memory
  /\ rec' = [rec EXCEPT ![k] = IF Record = "durable" THEN @ ELSE {}]  \* RED: the record too
  /\ stopped' = IF StopDurable THEN stopped ELSE {s \in stopped : s[1] # k}  \* RED: it forgets that it stopped
  /\ UNCHANGED <<sigs, world, merge, local>>                 \* released statements stay out
\* Phase 3. Document d can be put together. A certificate needs each
\* linked statement released, or its key a liar's or broken. Its slot is
\* whatever proposer signature the block came with: it is asked nothing.
\* A finalization document that is not the engine's own needs all its
\* signers faulty, unless it was signed for another log or epoch, where
\* honest seats sign freely.
CanAssemble(d) ==
  /\ d \in Mint \ docs                                       \* a new document of this run
  /\ IF d.kind = "cert"                                      \* a certificate:
       THEN \A k \in d.signers : <<k, d.block>> \in sigs \/ k \in Faulty(broken)  \* every statement can be had
       ELSE d.ns # Here \/ d.signers \subseteq Faulty(broken)  \* another log's; or made up by faulty keys
\* Document d is put together.
Assemble(d) ==
  /\ CanAssemble(d)                                          \* the signatures are there
  /\ docs' = docs \cup {d}                                   \* it exists from now on
  /\ UNCHANGED <<seat, ecert, real, broken, merge, local>>   \* no node has it yet
\* The keys of the committee that closed its epoch with terminal block t
\* become forgeable. The only condition is that the handoff is certified.
Break(t) ==
  /\ t \in BreakAt /\ t \in real                             \* this run breaks this committee, after its handoff
  /\ \E d \in docs : d.kind = "cert" /\ d.block = t /\ Certified(d)  \* which is certified
  /\ ~(SeatSet(CommOf(t)) \subseteq broken)                  \* it happens once
  /\ broken' = broken \cup SeatSet(CommOf(t))                \* anyone can sign with its keys now
  /\ UNCHANGED <<seat, ecert, docs, real, merge, local>>     \* nothing else moves

\* ---- The nodes ----

\* The keys the verdict is given as node n's ACP: all keys, so nothing is
\* read from ACP; under the RED, the node's own lagging copy.
AcpRead(n) == IF AcpIdle \/ n \notin AcpNodes THEN Keys ELSE acp[n]  \* RED: local, and changing with time
\* ACP at node n's door lets document d in: one of its signers is listed.
AcpAdmits(n, d) == n \notin AcpNodes \/ d.signers \cap acp[n] # {}  \* otherwise the document is parked
\* The verdict node n gives document d now.
JudgeAt(n, d) == Judge(Live, seen[n], acc[n], anchor[n], AcpRead(n), d)  \* with this node's rules
\* Node n records its verdict on d; a deferred document gets none.
Decide(n, d) ==
  LET v == JudgeAt(n, d) IN                                  \* the verdict
  /\ acc' = [acc EXCEPT ![n] = IF v = "accept" THEN @ \cup {d} ELSE @]    \* merged as a valid block
  /\ brk' = [brk EXCEPT ![n] = IF v = "evidence" THEN @ \cup {d} ELSE @]  \* merged as evidence
  /\ rej' = [rej EXCEPT ![n] = IF v = "reject" THEN @ \cup {d} ELSE @]    \* quarantined
\* Node n can be handed document d: it exists, can reach n, is new to n,
\* and ACP does not park it.
CanArrive(n, d) == d \in (docs \cap Sees[n]) \ held[n] /\ AcpAdmits(n, d)  \* through the door
\* Node n is handed document d and judges it once.
Arrive(n, d) ==
  /\ CanArrive(n, d)                                         \* it arrives
  /\ held' = [held EXCEPT ![n] = @ \cup {d}]                 \* it is held from now on
  /\ Decide(n, d)                                            \* judged against what can be read now
  /\ UNCHANGED <<seat, world, seen, queue, local>>           \* nothing else moves
\* Content c can land at node n: a block n accepted, not yet readable.
CanLand(n, c) == c \in CpBlocks(acc[n]) \ seen[n]            \* accepted, and new to the validator
\* An accepted block becomes readable by the validator, and every
\* document that waited for its content is queued to be judged again.
Land(n, c) ==
  /\ CanLand(n, c)                                           \* it landed
  /\ seen' = [seen EXCEPT ![n] = @ \cup {c}]                 \* the validator can read it
  /\ queue' = [queue EXCEPT ![n] = @ \cup {d \in Waiting(n) : c \in NeedsOf[d]}]  \* its waiters are re-driven
  /\ UNCHANGED <<seat, world, held, acc, brk, rej, local>>   \* nothing else moves
\* Node n judges a queued document again.
Drain(n, d) ==
  /\ d \in queue[n]                                          \* it is queued
  /\ queue' = [queue EXCEPT ![n] = @ \ {d}]                  \* it leaves the queue
  /\ IF d \in Waiting(n) THEN Decide(n, d) ELSE UNCHANGED <<acc, brk, rej>>  \* judged, unless settled already
  /\ UNCHANGED <<seat, world, held, seen, local>>            \* nothing else moves
\* The seats node n's ACP should list: the root's and those of every
\* handoff it accepted.
Projection(n) ==
  SeatSet(Genesis) \cup UNION {SeatSet(Comm(b)) : b \in {x \in CpBlocks(acc[n]) : IsHandoff(x)}}  \* from handoffs only
\* Node n's ACP catches up with the handoffs it accepted.
Project(n) ==
  /\ n \in AcpNodes /\ acp[n] # Projection(n)                \* its copy is behind
  /\ acp' = [acp EXCEPT ![n] = Projection(n)]                \* the copy is made
  /\ UNCHANGED <<seat, world, merge, anchor, given>>         \* no verdict moves
\* The terminal blocks node n may pin: read by n, above its anchor, and
\* buried under an accepted block of the next epoch built on them.
Pinnable(n) ==
  {t \in R(n) : /\ IsHandoff(t) /\ Height(t) > Height(anchor[n])  \* a terminal block above the anchor
                /\ \E c \in CpBlocks(acc[n]) : Base(c) = t}  \* with the new committee's certificate on top
\* A running node pins the highest such block as its anchor.
Advance(n) ==
  /\ n \in Advancers /\ ~Hlt(n) /\ Pinnable(n) # {}          \* it follows a log that is not halted
  /\ anchor' = [anchor EXCEPT ![n] =                         \* the new anchor is
                  CHOOSE t \in Pinnable(n) : \A u \in Pinnable(n) : Height(u) <= Height(t)]  \* the highest
  /\ UNCHANGED <<seat, world, merge, acp, given>>            \* nothing else moves
\* The certificate of its anchor block that node m hands to a joiner.
Entry(m) == CHOOSE d \in acc[m] : d.kind = "cert" /\ d.block = anchor[m]  \* one it accepted itself
\* A new node is invited by node m. The invitation carries m's anchor
\* and the accepted entry for the anchor block: the block and its
\* certificate. The joiner takes that entry as accepted without judging
\* it; everything else it judges as every node does, relative to an
\* accepted parent. It needs no block below the anchor.
Invite(n, m) ==
  /\ n \in Joiners /\ m \in Inviters /\ n # m                \* a joiner and its inviter
  /\ anchor[n] = Root /\ held[n] = {}                        \* the joiner is new
  /\ anchor[m] # Root /\ ~Hlt(m)                             \* the inviter has an anchor and reads a log
  /\ anchor' = [anchor EXCEPT ![n] = anchor[m]]              \* the invitation carries the anchor
  /\ given' = [given EXCEPT ![n] = {Entry(m)}]               \* and its entry, taken on the inviter's word
  /\ held' = [held EXCEPT ![n] = {Entry(m)}]                 \* the joiner holds it,
  /\ acc' = [acc EXCEPT ![n] = {Entry(m)}]                   \* counts it as accepted,
  /\ seen' = [seen EXCEPT ![n] = {anchor[m]}]                \* and its validator can read it
  /\ UNCHANGED <<seat, world, brk, rej, queue, acp>>         \* nothing else moves

\* One step of the system: any one of the actions above.
Next ==
  \/ \E f \in FinMint : EngineFinalize(f)                    \* the engine finalizes
  \/ \E k \in Honest, b \in Blocks : Present(k, b) \/ Reserve(k, b) \/ Release(k, b)  \* a seat's steps
  \/ \E k \in Honest, f \in FinMint : PublishFin(k, f)       \* a seat publishes what it refused
  \/ \E k \in Honest : Crash(k)                              \* a seat crashes
  \/ \E d \in Mint : Assemble(d)                             \* a document is put together
  \/ \E t \in Blocks : Break(t)                              \* keys break
  \/ \E n \in Nodes, d \in AllDocs : Arrive(n, d) \/ Drain(n, d)  \* a node is handed, or re-judges, a document
  \/ \E n \in Nodes, c \in Blocks : Land(n, c)               \* an accepted block becomes readable
  \/ \E n \in Nodes : Project(n) \/ Advance(n)               \* ACP catches up; a node pins a terminal block
  \/ \E n, m \in Nodes : Invite(n, m)                        \* a node is invited

\* What is reliable: delivery to a synced node (the explicit sync); every
\* node's own landing, re-drive and ACP copy; a reachable honest seat's
\* steps; and engine finalizations and certificates that need no liar.
Reliable ==
  \/ \E n \in Synced, d \in AllDocs : Arrive(n, d)           \* sync on connect
  \/ \E n \in Nodes, d \in AllDocs : Drain(n, d)             \* the host re-drives
  \/ \E n \in Nodes, c \in Blocks : Land(n, c)               \* a merge becomes readable
  \/ \E n \in Nodes : Project(n)                             \* ACP is derived
  \/ \E k \in Honest \ Offline, b \in Blocks :               \* each reachable honest seat
       Present(k, b) \/ Reserve(k, b) \/ Release(k, b)       \* is shown what is final, reserves, releases
  \/ \E k \in Honest, f \in FinMint : PublishFin(k, f)       \* and publishes what it refuses
  \/ \E f \in FinMint : f.signers \cap Liars = {} /\ EngineFinalize(f)  \* honest seats alone finalize
  \/ \E d \in Mint : d.signers \cap Liars = {} /\ Assemble(d)  \* honest statements are collected
\* Some reliable step is possible now.
Busy ==
  \/ \E n \in Synced, d \in AllDocs : CanArrive(n, d)        \* a delivery
  \/ \E n \in Nodes : queue[n] # {} \/ (\E c \in Blocks : CanLand(n, c))  \* a re-drive or a landing
  \/ \E n \in AcpNodes : acp[n] # Projection(n)              \* an ACP copy to make
  \/ \E k \in Honest \ Offline, b \in Blocks :               \* or a seat's step
       CanPresent(k, b) \/ CanReserve(k, b) \/ CanRelease(k, b)  \* of any of the three kinds
  \/ \E k \in Honest, f \in FinMint : MustPublish(k, f)      \* or a publication
  \/ \E f \in FinMint : f.signers \cap Liars = {} /\ CanFinalize(f)  \* or an honest finalization
  \/ \E d \in Mint : d.signers \cap Liars = {} /\ CanAssemble(d)  \* or putting honest statements together
\* Reliable steps are not put off for ever: again and again, either none
\* is possible or one is taken. This is weak fairness of Reliable, written
\* out. While no seat crashes there are finitely many such steps, so each
\* one that stays possible is taken. Nothing else is promised.
Fairness == []<>(~Busy) \/ []<><<Reliable>>_vars             \* idle again and again, or stepping again and again
\* The whole behaviour: the start, steps, and what is reliable.
Spec == Init /\ [][Next]_vars /\ Fairness                    \* start, steps, and what is reliable

\* ---- The contract this refines ----

\* The contract's state, read off this model's. A document that will be
\* rejected once its parent is read counts as not arrived until then.
LateBad(n) == Waiting(n) \cap BadSet                         \* waiting, and wrong against its parent
cArrived == [n \in Nodes |-> held[n] \ (LateBad(n) \cup given[n])]  \* the contract's arrived: not an entry taken on trust
cFinal == [n \in Nodes |-> [w \in AllDocs |->                \* the contract's final verdicts:
            IF w \in (acc[n] \cup brk[n]) \ given[n] THEN "Accept"  \* merged, as a block or as evidence
            ELSE IF w \in rej[n] THEN "Reject" ELSE "None"]] \* quarantined, or none yet
cAwait == [n \in Nodes |-> [w \in AllDocs |->                \* the contract's field-key index:
            IF w \in Waiting(n) \ BadSet THEN NeedsOf[w] ELSE {}]]  \* a waiter awaits its parent's content
cNoCids == [n \in Nodes |-> [w \in AllDocs |-> {}]]          \* nothing is awaited by address
cQueue == [n \in Nodes |-> queue[n] \ LateBad(n)]            \* the contract's re-drive queue
cNothing == [n \in Nodes |-> {}]                             \* nothing is ever forgotten
cJust == [n \in Nodes |-> [w \in AllDocs |-> TRUE]]          \* the store only grows
\* The contract, with this validator's facts as its constants. The
\* host's levers are set as the design note says they are in the code,
\* and its capacity, restarts and forgetting so that they never act.
Contract == INSTANCE GovernanceContract WITH                 \* the contract module itself, not a copy
  Replicas <- Nodes, Entries <- Blocks, Writes <- AllDocs, Logs <- Blocks,  \* nodes, contents, documents, field keys
  Needs <- NeedsOf, Self <- [w \in AllDocs |-> {}], Refs <- [e \in Blocks |-> {}],  \* one input, named by a field key
  Log <- [e \in Blocks |-> e], AwaitLogs <- NeedsOf, Bad <- BadSet, Deliverable <- Blocks,  \* the key is the content
  MaxIndexed <- Cardinality(AllDocs) + 1, MaxRestarts <- 0, Redrive <- TRUE, RetryClock <- TRUE,  \* never binding
  FieldAwait <- TRUE, Recovery <- FALSE, Repush <- FALSE, AbsenceReject <- FALSE,  \* as in the code today
  GC <- FALSE, GCFloor <- TRUE, MaxForgets <- 0,             \* nothing is forgotten
  held <- seen, arrived <- cArrived, final <- cFinal, awaiting <- cNoCids,  \* the mapping of
  awaitingLogs <- cAwait, queue <- cQueue, restarts <- 0, forgotten <- cNothing,  \* each of the contract's
  forgets <- 0, wasJust <- cJust                             \* variables
\* Every step here is a step of the contract, or leaves its state alone.
REFINES_Contract == Contract!Init /\ [][Contract!Next]_(Contract!vars)  \* safety only; see the header
\* The contract's own invariants, read through the instance.
REF_NoSplit == Contract!INV_NoSplit                          \* no node rejects what another merged
REF_RejectIntrinsic == Contract!INV_RejectIntrinsic          \* a reject never rests on something missing
REF_AwaitSound == Contract!INV_AwaitSound                    \* a waiter awaits only its one input
REF_AcceptHeld == Contract!INV_AcceptHeldNow                 \* a merge rests on an input that can be read

\* ---- Seat properties ----

\* No honest seat stops in a committee that is within its bound.
INV_NoHonestStopsInBound ==
  \A s \in stopped : ~Sound(Comm(s[2]), broken)              \* stopping means the bound was passed
\* An honest reachable seat that holds two conflicting finalizations of
\* one epoch has stopped in it, whatever it reserved and in what order.
INV_HeldConflictStops ==
  \A k \in Honest \ Offline : \A b \in fin[k] : \A c \in fin[k] :   \* any two it holds
    (Base(b) = Base(c) /\ ~OnChain(b, c)) => <<k, Base(b)>> \in stopped  \* conflicting: it has stopped
\* Key k signed for a block that breaks a rule, as a seat of its epoch:
\* a checkpoint statement or an engine finalization.
BreakSigner(k) ==
  \E d \in docs : /\ k \in d.signers \cap SeatSet(CommOf(d.block))  \* its name is on it, as a seat,
                  /\ d.block \in BreakBlocks({d})             \* the document is about an invalid block,
                  /\ IF d.kind = "fin" THEN d.ns = Here ELSE TRUE  \* and was signed for this log
\* Key k is in two finalization documents for conflicting blocks of one
\* epoch. This convicts nobody, unless the RED says it does.
FinFork(k) ==
  \E d1, d2 \in docs : /\ d1.kind = "fin" /\ d2.kind = "fin" /\ k \in d1.signers \cap d2.signers  \* in both
                       /\ Base(d1.block) = Base(d2.block) /\ ~OnChain(d1.block, d2.block)  \* and they conflict
\* Nothing convicts an honest holder of a good key, however many lie.
INV_NoHonestConvicted ==
  \A k \in Keys : (ForkProof(k, docs) \/ BreakSigner(k) \/ (~FinForkIdle /\ FinFork(k)))  \* every way to convict
                    => k \in Faulty(broken)                  \* hits only liars and broken keys

\* ---- Verdict properties ----

\* What a node recorded, in its own order and with its own anchor and
\* ACP, is what the documents it holds give when judged afresh.
INV_VerdictSound ==
  \A n \in Nodes : LET p == PureFrom(given[n], held[n]) IN   \* judged afresh, from its trusted entry if any
    acc[n] \subseteq p.acc /\ brk[n] \subseteq p.brk /\ rej[n] \subseteq p.rej  \* never a different verdict
\* An accepted block has quorum weight of statements from the committee
\* in force, and its parent could be read here.
INV_InForce ==
  \A n \in Nodes : \A d \in acc[n] \ given[n] :              \* every document it judged and accepted
    /\ Weight(CommOf(d.block), d.signers) >= Quorum(CommOf(d.block))  \* statements of seats in force
    /\ Heads(d.block) \ {Root} \subseteq CpBlocks(acc[n])     \* on an accepted parent
\* Every accepted block follows every rule and names its epoch rightly.
INV_BlocksValid ==
  \A n \in Nodes : \A d \in acc[n] :                         \* every accepted document
    BlockOK(Strict, d.block) /\ BaseOK(TRUE, d.block)        \* checked without the validator
\* Sibling heads both land. A valid certified block is never refused or
\* kept waiting because a sibling merged first, and two accepted siblings
\* are two heads while their parent is none.
INV_SiblingsBothLand ==
  \A n \in Nodes : \A d1 \in acc[n], d2 \in held[n] :        \* an accepted block and another document
    (/\ d2.kind = "cert" /\ d2 \notin BadSet /\ BlockOK(Strict, d2.block)  \* a valid certified block
     /\ d1.block # d2.block /\ Heads(d1.block) = Heads(d2.block)  \* with the same parent
     /\ d1.block \in seen[n] /\ queue[n] = {}) =>            \* once the store has caught up
      /\ d2 \in acc[n]                                       \* it merged too
      /\ Cardinality(Tips(acc[n], {}, Root)) >= 2            \* and the document has two heads

\* ---- Read properties ----

\* A halt has a cause in contents: two merged blocks not on one chain, or
\* a merged block that breaks a rule. Two addresses are not a cause.
INV_NoFalseHalt ==
  \A n \in Nodes : Hlt(n) =>                                 \* whenever a node is halted
    \/ \E d1, d2 \in acc[n] \cup brk[n] : ~OnChain(d1.block, d2.block)  \* it holds a fork of contents
    \/ BreakBlocks(brk[n]) # {}                              \* or a rule-breaking block
\* Every committee the read of node n rests on above its anchor is sound.
SafeAbove(n) ==
  \A x \in R(n) : ~Anc(x, anchor[n]) => Sound(CommOf(x), broken)  \* below the anchor nothing rests on signatures
\* Read agreement, under the bound and for anchors on one chain.
INV_ReadAgreement ==
  \A n, m \in Nodes :                                        \* any two nodes
    (~Hlt(n) /\ ~Hlt(m) /\ OnChain(anchor[n], anchor[m]) /\ SafeAbove(n) /\ SafeAbove(m)) =>  \* the premises
      \A x \in R(n), y \in R(m) : Height(x) = Height(y) => x = y  \* one block per height
\* Not a promise, a limit: read agreement with no premise but "not halted".
LIMIT_ReadAgreementAll ==
  \A n, m \in Nodes : (~Hlt(n) /\ ~Hlt(m)) =>                \* any two nodes that read a log
    \A x \in R(n), y \in R(m) : Height(x) = Height(y) => x = y  \* fails for a lying founder
\* Every block read is on the anchor's chain.
INV_ReadLinked == \A n \in Nodes : \A x \in R(n) : OnChain(x, anchor[n])  \* nothing from another branch
\* A read has no gap above the anchor: under every block read there, its
\* parent is read too. Below its anchor a node may hold nothing.
INV_ReadGapless ==
  \A n \in Nodes : \A x \in R(n) :                           \* every block read
    (Anc(anchor[n], x) /\ x # anchor[n]) => (Heads(x) \ {Root} \subseteq R(n))  \* down to the anchor
\* A document is authenticated for node n: it carries quorum weight of a
\* committee whose epoch start n accepted (or the root's), in an epoch
\* that starts at or after n's anchor, and was signed for this log.
Auth(n, d) ==
  /\ Certified(d) /\ (IF d.kind = "fin" THEN d.ns = Here ELSE TRUE)  \* weight, for this log
  /\ Base(d.block) = Root \/ Base(d.block) \in CpBlocks(acc[n])  \* of a committee on its accepted chain
  /\ Anc(anchor[n], Base(d.block))                           \* not of an epoch retired under its anchor
\* A node is halted only by authenticated documents: every head it
\* looks at, other than its anchor, comes from one.
INV_HaltAuthenticated ==
  \A n \in Nodes : Hlt(n) =>                                 \* whenever a node is halted
    LET tips == Tips(acc[n], brk[n], anchor[n]) \ {anchor[n]} IN  \* the ends it looks at, but for its anchor
    \A d \in acc[n] \cup brk[n] : d.block \in tips => Auth(n, d)  \* each document at an end is authenticated
\* An entry taken on trust is a certified terminal block.
INV_SpineLinks ==
  \A n \in Nodes : \A d \in given[n] : IsHandoff(d.block) /\ Certified(d) /\ d.block = anchor[n]  \* the anchor's own entry
\* For two conflicting blocks, the first block on the way to b1 that is
\* not also on the way to b2: where b1's chain leaves the other.
Leaves(b1, b2) ==
  CHOOSE x \in Blocks : /\ Anc(x, b1) /\ ~Anc(x, b2)         \* on b1's chain only
                        /\ \A h \in Heads(x) : Anc(h, b2)    \* and its parent is still shared (one such block on a chain)
\* A node that merged two conflicting blocks whose chains part in an
\* epoch that starts at or after its anchor is halted, and reads only
\* what the two share.
INV_ForkHalts ==
  \A n \in Nodes : \A d1, d2 \in acc[n] \cup brk[n] :        \* any two documents one node merged
    (~OnChain(d1.block, d2.block) /\ Anc(anchor[n], Base(Leaves(d1.block, d2.block)))) =>  \* a fork not retired
      Hlt(n) /\ \A x \in R(n) : Anc(x, d1.block) /\ Anc(x, d2.block)  \* halted from the fork point
\* Not a promise, a limit: the same for every fork a node holds.
LIMIT_HoldersHalt ==
  \A n \in Nodes : \A d1, d2 \in acc[n] : ~OnChain(d1.block, d2.block) => Hlt(n)  \* fails for a lie at the handoff
\* A node that merged, above its anchor, a document about a block that
\* breaks a rule is halted.
INV_RuleBreakHalts ==
  \A n \in Nodes : \A d \in brk[n] :                         \* every piece of evidence it keeps
    (d.block \in BreakBlocks({d}) /\ Anc(anchor[n], d.block)) => Hlt(n)  \* above the anchor: the read says so
\* More documents never lift a halt, and a halted node never reads past
\* the place it halted at. It may still fill in history under it.
PROP_HaltMonotone ==
  [][\A n \in Nodes : Hlt(n) =>                              \* in every step, for a halted node
       /\ Halted(acc'[n], brk'[n], anchor'[n])               \* still halted
       /\ \A x \in ReadSet(acc'[n], brk'[n], anchor'[n]) :   \* and every block read afterwards
            \A t \in Tips(acc[n], brk[n], anchor[n]) : Anc(x, t)]_vars  \* is under every head it had
\* In one step a node never reads a different block at a height.
PROP_ReadNeverRewrites ==
  [][\A n \in Nodes : \A x \in R(n), y \in ReadSet(acc'[n], brk'[n], anchor'[n]) :  \* before and after
       Height(x) = Height(y) => x = y]_vars                  \* a block may leave the read, not be replaced

\* ---- Accountability ----

\* Two accepted conflicting blocks are paid for where their chains part.
\* The two blocks there are siblings, so at one height. Each node holds a
\* certificate of its sibling, and any two such share statement signers
\* of weight at least 2 * quorum - total, each a liar or a broken key.
INV_Accountable ==
  \A n, m \in Nodes : \A d1 \in acc[n], d2 \in acc[m] :      \* one certificate from each of two nodes
    ~OnChain(d1.block, d2.block) =>                          \* that conflict
      LET l1 == Leaves(d1.block, d2.block)                   \* the sibling on the first chain
          l2 == Leaves(d2.block, d1.block)                   \* the sibling on the second
          C == CommOf(l1) IN                                 \* the forked epoch's committee
      /\ Height(l1) = Height(l2) /\ Base(l1) = Base(l2)      \* one height, one epoch
      /\ l1 \in CpBlocks(acc[n]) /\ l2 \in CpBlocks(acc[m])  \* both in hand
      /\ \A f1 \in acc[n], f2 \in acc[m] : (f1.block = l1 /\ f2.block = l2) =>  \* every pair of certificates
           LET shared == f1.signers \cap f2.signers \cap SeatSet(C) IN  \* seats with a statement in both
           /\ Weight(C, shared) + Total(C) >= 2 * Quorum(C)  \* enough weight is convicted
           /\ shared \subseteq Faulty(broken)                \* and no honest holder of a good key

\* ---- Broken keys ----

\* The committee in force right after block a.
After(a) == IF a = Root \/ IsHandoff(a) THEN Comm(a) ELSE CommOf(a)  \* a terminal block starts the next
\* From node n's anchor on, every committee that has taken office is sound.
SoundFrom(n) ==
  /\ Sound(After(anchor[n]), broken)                         \* the one in force at the anchor
  /\ \A d \in docs : (IsHandoff(d.block) /\ Certified(d) /\ Anc(anchor[n], d.block))  \* each certified handoff above
                       => Sound(Comm(d.block), broken)       \* names a committee within its bound
\* The anchor is the root or a block the engine really finalized.
RealAnchor(n) == anchor[n] = Root \/ anchor[n] \in real      \* not a forger's block
\* A node anchored on the real log, with sound committees from there on,
\* is not halted and reads no block the engine did not finalize.
INV_AnchoredUnaffected ==
  \A n \in Nodes : (RealAnchor(n) /\ SoundFrom(n)) => (~Hlt(n) /\ R(n) \subseteq real)  \* forgeries are ignored
\* Not a promise, a limit: an anchor on the real log is enough.
LIMIT_AnchorAlone ==
  \A n \in Nodes : (anchor[n] \in real) => (~Hlt(n) /\ R(n) \subseteq real)  \* fails when a broken key still sits
\* Not a promise, a limit: no node reads a block the engine did not finalize.
LIMIT_NoForgedRead == \A n \in Nodes : R(n) \subseteq real   \* fails for a node with no anchor
\* Not a promise, a limit: whenever a node is halted, somebody is convicted.
LIMIT_HaltConvicts ==
  (\E n \in Nodes : Hlt(n)) => \E k \in Keys : ForkProof(k, docs) \/ BreakSigner(k)  \* fails for conflicting finalizations
\* Once the engine finalized two conflicting blocks of an epoch that has
\* a reachable honest seat, every synced node is in time halted.
PROP_ConflictSeen ==
  (\E b \in Shown : \E c \in Shown : /\ Base(b) = Base(c) /\ ~OnChain(b, c)  \* two conflicting finalizations
        /\ \E k \in Honest \ Offline : k \in SeatSet(CommOf(b)))  \* and a seat that will be shown both
    ~> (\A n \in Synced : Hlt(n))                            \* published, delivered and read as a halt
\* A seat that stopped in an epoch stays stopped, across crashes.
PROP_StopIsForever == [][stopped \subseteq stopped']_vars     \* the stop is written with the record

\* ---- Progress ----

\* An accepted block, on one chain with a synced node's anchor, is in
\* time read by that node, unless it is halted or its anchor has moved
\* off that chain.
PROP_EventuallyRead ==
  \A n \in Synced, b \in Blocks :                            \* every synced node and block
    (b \in CpBlocks(Pure(docs).acc) /\ OnChain(anchor[n], b))  \* certified, and on the anchor's chain
      ~> (b \in R(n) \/ Hlt(n) \/ ~OnChain(anchor[n], b))    \* read, or halted, or no longer its chain
\* Every wanted block is in time certified.
PROP_Progress == \A b \in Wanted : <>(b \in CpBlocks(Pure(docs).acc))  \* claimed only where a config says
\* Once two conflicting blocks are certified, every node that has no
\* anchor is in time halted. True only for nodes that sync.
PROP_ForkSeen ==
  \A n \in Nodes :                                           \* every node, synced or not
    (\E d1, d2 \in Pure(docs).acc : ~OnChain(d1.block, d2.block))  \* a fork exists
      ~> (Hlt(n) \/ anchor[n] # Root)                        \* it is halted, or has pinned an anchor
\* Once the engine finalized a block that breaks a rule, or one on top of
\* such a block, every synced
\* node is in time halted. True only while an honest seat can be reached.
PROP_EngineBreakSeen ==
  (\E f \in ecert : \E x \in EpochAnc(f.block) : ~BlockOK(Strict, x)) ~> (\A n \in Synced : Hlt(n))  \* published and read
====
