---- MODULE ProximityLinkHandshake ----
\* The story, in plain words.
\*
\* Phones running DefraDB nodes link to each other over a local radio. A
\* link is a byte channel to whatever device answered, and that device may
\* be anyone. Before a link carries anything, each end says hello (a fresh
\* random number, its nonce, and which node it is) and then proves that node
\* by signing with its key. A node marks a link ready to a peer only once
\* the peer's proof checks.
\*
\* Here the device at the other end of every link is an attacker, M. M has
\* no node key, so it cannot sign as anyone. But it is in range of several
\* nodes at once, it sees every hello and every proof they send it, and it
\* can say any hello it likes and replay any proof it has seen, on any of
\* its links. It wants a node to mark a link ready to a peer when that peer
\* never took part in that link's handshake.
\*
\* What a proof signs is the whole handshake of the link: the opener's
\* nonce, the acceptor's nonce, the opener's node and the acceptor's node,
\* in that order. Both ends of one link compute the same bytes, so a proof
\* checks only where both nonces and both nodes are the same, which is that
\* link's handshake and no other. The position of the signer's node in
\* those bytes says whether it opened the link or accepted it.
\*
\* Two more rules:
\*   * the node that opened a link proves itself first, and only to the node
\*     the device advertised, the one it asked for the link to;
\*   * the node that accepted a link proves itself only after the opener's
\*     proof checked. Before that, it signs nothing for anyone.
\*
\* A tiny example of the attack the transcript stops. Node 1 opens a link
\* to M, which advertises node 3. M opens a link of its own to node 3 and
\* says hello there with node 1's nonce, naming node 1. If node 3 signed only
\* that nonce, M could carry node 3's signature back to node 1, and node 1
\* would take its link to M for a link to node 3, which knows nothing of it.
\* With the transcript, node 3's proof names node 3's own nonce as well, and
\* M has to give node 1 that same nonce: the two links then carry one
\* handshake, and M is only passing bytes between two nodes that each
\* proved themselves to the other.
\*
\* What must never happen:
\*   1. a node's link ready to a peer that holds no link with the same
\*      handshake, or has thrown that link out - INV_SameHandshake;
\*   2. an opener's link ready to a peer whose own link has not checked the
\*      opener - INV_OpenerReadyAfterPeer.
\*
\* Correspondence with the Rust code (crates/database/pinc/src/local_link/):
\*
\*   | Model            | Rust                                                     |
\*   |------------------|----------------------------------------------------------|
\*   | OpenOut          | LinkTable::pump, then LinkTable::opened for              |
\*   |                  | Opening::Asked; local_link/bridge.rs Node::link_opened   |
\*   |                  | sends the hello                                          |
\*   | OpenIn           | LinkTable::opened for Opening::Accepted; the same hello  |
\*   |                  | from Node::link_opened                                   |
\*   | Hello            | local_link/bridge.rs LinkBridge::hello, LinkTable::claimed          |
\*   | Proof            | local_link/bridge.rs Node::link_bytes (Message::Proof), local_link/proof.rs    |
\*   |                  | Handshake::check, Node::link_proved, LinkTable::proved   |
\*   | Tr, Signs        | local_link/proof.rs Handshake::transcript, Handshake::prove         |
\*   | Expects          | local_link/proof.rs Handshake::check                                |
\*   | TranscriptGuard  | the transcript holds both nonces and both nodes          |
\*   | OrderGuard       | an acceptor proves (LinkBridge::prove) in                |
\*   |                  | Node::link_proved, once the table made the link Ready    |
\*   | HintGuard        | LinkTable::claimed shuts an opened link whose hello      |
\*   |                  | names another node than the one it was asked for         |
\*
\* Gaps, explained:
\*   * Every link ends at M. A link between two honest nodes is a link where
\*     M passes every byte on unchanged, which M can do here.
\*   * A hello naming the node it reaches (its own hello sent back) is not
\*     delivered: LinkBridge::hello closes that link at once
\*     (LinkTable::claimed), before anything is signed.
\*   * Admission, the link limit and the tie-break are the table's, modeled
\*     in ProximityLinkTable.tla; here every node admits every other.
\*   * Signatures cannot be forged and nonces do not repeat: each link's
\*     nonce is its record number, and M has one nonce of its own.
\*   * Links do not drop; a dropped link only takes states away.

EXTENDS Naturals, FiniteSets
\* Naturals for the numbers; FiniteSets for set sizes.

CONSTANTS K, TranscriptGuard, OrderGuard, HintGuard
\* K is how many links a run opens. The three switches are guards in the
\* code: TRUE as written, and each RED turns one off.

Nodes == {1, 2, 3}
\* The honest nodes, each with a key only it can sign with.
\* Each number stands for a complete NodeId (algorithm and bytes). Hybrid
\* transcripts encode both algorithm tags as well as both node byte arrays;
\* the all-Ed25519 transcript retains its original encoding and context.
\* Handshake::check binds a carried hybrid key to that complete NodeId and
\* verifies both halves, modeled separately in PincHybridIdentity.tla.

NoNode == 0
\* The node a link names before its hello arrives.

Links == 1..K
\* The link records, by number. A record's number is also its own nonce.

MNonce == K + 1
\* The one nonce M makes up itself.

NoNonce == 0
\* The other side's nonce before its hello arrives.

ASSUME K \in 1..4 /\ \A b \in {TranscriptGuard, OrderGuard, HintGuard} : b \in BOOLEAN
\* A small run, and every switch on or off.

VARIABLES lk, sigs
\* lk: each link record, held by the honest node at its end. sigs: every
\* proof an honest node has sent, all of which M has seen.

vars == <<lk, sigs>>
\* Every variable, for the stuttering steps.

Link == [st : {"free", "open", "ready", "shut"}, at : Nodes \cup {NoNode},
         dir : {"out", "in"}, hint : Nodes \cup {NoNode},
         pn : (0..MNonce), cl : Nodes \cup {NoNode}]
\* One link record: its state (unused, in its handshake, ready, or closed),
\* the node that holds it, whether that node opened it or accepted it, the
\* node the device advertised (for a link it opened), the nonce and node the
\* other side's hello gave.

Content == [on : 0..MNonce, an : 0..MNonce, o : Nodes \cup {NoNode}, a : Nodes \cup {NoNode}]
\* What a proof signs: two nonces and two nodes.

Sig == [by : Nodes, c : Content]
\* A proof: the node whose key signed it, and what it signed.

TypeOK ==
  \* Every variable holds a value of its kind.
  /\ lk \in [Links -> Link]
  \* the records;
  /\ sigs \subseteq Sig
  \* and the proofs sent.

Init ==
  \* No link exists and nothing is signed.
  /\ lk = [l \in Links |-> [st |-> "free", at |-> NoNode, dir |-> "out", hint |-> NoNode,
                            pn |-> NoNonce, cl |-> NoNode]]
  \* every record unused;
  /\ sigs = {}
  \* and no proof sent.

FreeRecord == {l \in Links : lk[l].st = "free"}
\* The records not used yet.

Next1 == CHOOSE l \in FreeRecord : \A m \in FreeRecord : l <= m
\* The lowest unused record, the next link to open.

Known == {MNonce} \cup {l \in Links : lk[l].st # "free"}
\* The nonces M knows: its own, and every hello it was sent.

Tr(l) ==
  \* Link l's handshake, as the node at its end sees it: the opener's nonce
  \* and node first, then the acceptor's.
  IF lk[l].dir = "out"
  THEN [on |-> l, an |-> lk[l].pn, o |-> lk[l].at, a |-> lk[l].cl]
  \* this node opened it: its own nonce and node come first;
  ELSE [on |-> lk[l].pn, an |-> l, o |-> lk[l].cl, a |-> lk[l].at]
  \* else the other side's come first.

Signs(l) ==
  \* What the node at link l's end signs to prove itself there: the whole
  \* handshake (RED TranscriptGuard: the other side's nonce, then itself,
  \* then the node it proves to, as before the fix).
  IF TranscriptGuard THEN Tr(l)
  ELSE [on |-> lk[l].pn, an |-> NoNonce, o |-> lk[l].at, a |-> lk[l].cl]

Expects(l) ==
  \* What the node at link l's end needs the other side to have signed: the
  \* same handshake (RED TranscriptGuard: its own nonce, then the other side,
  \* then itself).
  IF TranscriptGuard THEN Tr(l)
  ELSE [on |-> l, an |-> NoNonce, o |-> lk[l].cl, a |-> lk[l].at]

Prove(l) == sigs' = sigs \cup {[by |-> lk[l].at, c |-> Signs(l)]}
\* The node at link l's end sends its proof there, and M sees it.

OpenOut(h, t) ==
  \* Node h opens a link to M's device, which advertises node t. Its hello
  \* goes out with the link's nonce.
  /\ FreeRecord # {}
  \* a record is left in this run;
  /\ h # t
  \* a node does not ask for a link to itself;
  /\ lk' = [lk EXCEPT ![Next1] = [st |-> "open", at |-> h, dir |-> "out", hint |-> t,
                                  pn |-> NoNonce, cl |-> NoNode]]
  \* the record is a link h opened, asked for to t;
  /\ UNCHANGED sigs
  \* and nothing is signed yet.

OpenIn(h) ==
  \* M opens a link to node h, which accepts it and says hello.
  /\ FreeRecord # {}
  \* a record is left in this run;
  /\ lk' = [lk EXCEPT ![Next1] = [st |-> "open", at |-> h, dir |-> "in", hint |-> NoNode,
                                  pn |-> NoNonce, cl |-> NoNode]]
  \* the record is a link h accepted;
  /\ UNCHANGED sigs
  \* and nothing is signed yet.

Hello(l, n, c) ==
  \* M says hello on link l, with a nonce n it knows and naming node c.
  /\ lk[l].st = "open" /\ lk[l].cl = NoNode
  \* the link waits for the other side's first hello;
  /\ c # lk[l].at
  \* a hello naming the node it reaches is closed before this (Gaps);
  /\ IF HintGuard /\ lk[l].dir = "out" /\ c # lk[l].hint
     \* a link this node opened names another node than it asked for:
     THEN /\ lk' = [lk EXCEPT ![l].st = "shut"]
          \* it closes, and nothing is signed;
          /\ UNCHANGED sigs
     ELSE LET r == [lk[l] EXCEPT !.pn = n, !.cl = c]
              \* the record with the other side's hello
          IN /\ lk' = [lk EXCEPT ![l] = r]
             \* is kept;
             /\ IF lk[l].dir = "out" \/ ~OrderGuard
                \* and an opener proves itself at once (RED OrderGuard: so
                \* does an acceptor, before anything checked):
                THEN sigs' = sigs \cup {[by |-> lk[l].at, c |-> Signs(l)']}
                ELSE UNCHANGED sigs

Proof(l) ==
  \* M hands link l a proof it has seen, and the proof checks: it was
  \* signed by the node the hello named, over what this end expects.
  /\ lk[l].st = "open" /\ lk[l].cl # NoNode
  \* the link has its hello and waits for a proof;
  /\ [by |-> lk[l].cl, c |-> Expects(l)] \in sigs
  \* a proof that checks exists (one that does not check closes the link,
  \* which only takes states away);
  /\ IF lk[l].dir = "out" /\ lk[l].cl # lk[l].hint
     \* the table's own check: a link this node opened proved another node
     \* than it asked for (reached only with RED HintGuard):
     THEN /\ lk' = [lk EXCEPT ![l].st = "shut"]
          \* it closes;
          /\ UNCHANGED sigs
     ELSE /\ lk' = [lk EXCEPT ![l].st = "ready"]
          \* else the link is ready to the node its hello named;
          /\ IF lk[l].dir = "in" /\ OrderGuard
             \* and an acceptor now proves itself in turn;
             THEN Prove(l)
             ELSE UNCHANGED sigs

Next ==
  \* One step: a node opens a link, M opens one, says hello, or hands a proof.
  \/ \E h, t \in Nodes : OpenOut(h, t)
  \* a node opens a link to M's device;
  \/ \E h \in Nodes : OpenIn(h)
  \* M opens a link to a node;
  \/ \E l \in Links, n \in Known, c \in Nodes : Hello(l, n, c)
  \* M says a hello of its choosing;
  \/ \E l \in Links : Proof(l)
  \* or M hands over a proof it has seen.

Spec == Init /\ [][Next]_vars
\* Start with nothing, and take steps.

Session(l, m) ==
  \* Link m is the other end of link l's handshake: held by the node l's
  \* hello named, naming l's node, the other way round, with both nonces
  \* the same.
  /\ lk[m].st # "free"
  \* m is a link;
  /\ lk[m].at = lk[l].cl /\ lk[m].cl = lk[l].at
  \* its node is l's peer, and it names l's node;
  /\ lk[m].dir # lk[l].dir
  \* one end opened and the other accepted;
  /\ Tr(m) = Tr(l)
  \* and both see the same nonces and nodes.

INV_SameHandshake ==
  \* A link is ready to a peer only if that peer holds a link with the same
  \* handshake, and has not thrown it out.
  \A l \in Links : lk[l].st = "ready" =>
    \E m \in Links : Session(l, m) /\ lk[m].st # "shut"

INV_OpenerReadyAfterPeer ==
  \* A link the node opened is ready only once the peer's end of the same
  \* handshake checked the node's proof and is ready too.
  \A l \in Links : (lk[l].st = "ready" /\ lk[l].dir = "out") =>
    \E m \in Links : Session(l, m) /\ lk[m].st = "ready"

====
