---- MODULE ViewHistoryFetch ----
\* The story. A node receives a new version of a group and holds an older one. To
\* see whether the new one replaces the old one, it walks back from the new version,
\* parent by parent, and it lacks the headers in between. So it asks its connected
\* peers for them, one peer after another, starting with the one that sent the
\* version. A header names its parents, so the next one to ask for is known only once
\* the last one is here.
\*
\* What can go wrong: a peer does not hold a header. Or a peer forges history: it
\* answers with blocks that are not headers, without end, and each of them is as
\* large as a message may be.
\*
\* What must never happen:
\*   - the node takes more bytes of history from one peer than the limit, or holds
\*     more than the limit in memory (INV_TakenBounded, INV_HeldBounded);
\*   - the version is admitted without its history although a connected peer holds all
\*     of it, and the limit is not reached (INV_Compared);
\*   - the version waits for good for history that no peer gives (PROP_Admitted). The
\*     node admits it anyway: a version carries its group's whole output.
\*
\* Bytes are counted in replies here: one reply is one unit, and the limits are a few
\* units. The code can pass a limit by the rest of one reply, as it learns a reply's
\* size only once the reply is here.
\*
\* Code it models:
\*   crates/surfaces/p2p-adapter/src/view_pull/history.rs  History::fetch_from (Take, Junk),
\*                                                         History::is_full, Comparison::missing
\*   crates/surfaces/p2p-adapter/src/view_pull/puller.rs   Run::admit, Run::ask_others (NextPeer,
\*                                                         Admit) for a pull
\*   crates/surfaces/p2p-adapter/src/view_push/intake.rs   PushIntake::ancestors (the same) for a push
\* The limit on rounds and on time, which end a peer's turn too, are not modeled: they
\* only end it sooner.
EXTENDS Naturals, FiniteSets

CONSTANTS
  Need,     \* how many headers lie between the two versions
  Peers,    \* the connected peers, asked in the order 1, 2, ...
  Holds,    \* Holds[p]: how many of the headers, counted from the new version, peer p has
  Forges,   \* the peers that answer with junk instead of saying they have nothing
  Limit,    \* how many replies the node takes from one peer, and how many headers it holds
  Bounded,  \* TRUE: the limit is kept | FALSE (bug): there is none
  DropJunk, \* TRUE: a block that is no header is dropped as it arrives | FALSE (bug): it is held until the end
  AskAll,   \* TRUE: every connected peer is asked | FALSE (bug): only the first one
  GiveUp    \* TRUE: after the last peer the version is admitted without the rest | FALSE (bug): the node starts over

\* Three peers: the first lacks everything, the second has one header, the third has all.
HoldsLast == <<0, 1, 9>>
\* Three peers: no peer has more than the first header.
HoldsNone == <<0, 1, 1>>

\* Peers are numbered from 1.
ASSUME Peers = 1..Cardinality(Peers) /\ Forges \subseteq Peers

VARIABLES
  have,    \* how many of the headers are here
  peer,    \* the peer that is asked now
  taken,   \* how many replies that peer has sent
  held,    \* how many blocks the node holds in memory for this comparison
  admitted \* the version is admitted

\* Every value a step may change.
vars == <<have, peer, taken, held, admitted>>

\* More replies than this never arrive in the model: enough to pass every limit.
Most == Limit + 2

\* Every variable holds a value of its kind.
TypeOK ==
  \* Headers come in order, so a count says which are here.
  /\ have \in 0..Need
  \* One of the peers is asked.
  /\ peer \in Peers
  \* Two counts.
  /\ taken \in 0..Most /\ held \in 0..(Need + Most * Cardinality(Peers))
  \* Admitted or not.
  /\ admitted \in BOOLEAN

\* Nothing is here, and the sender is asked first.
Init == have = 0 /\ peer = 1 /\ taken = 0 /\ held = 0 /\ admitted = FALSE

\* No more is taken from this peer: it sent up to the limit, or the node holds up to it.
Full == Bounded /\ (taken >= Limit \/ held >= Limit)

\* The peer can still be asked for a header that is missing.
Asking == ~admitted /\ have < Need /\ ~Full /\ taken < Most

\* The peer sends the next header.
Take ==
  \* It has it.
  /\ Asking /\ Holds[peer] > have
  \* The header is here, and held until the version is admitted.
  /\ have' = have + 1 /\ held' = held + 1 /\ taken' = taken + 1
  \* The same peer is asked on.
  /\ UNCHANGED <<peer, admitted>>

\* The peer sends a block that is no header.
Junk ==
  \* It forges, and has no header left to send.
  /\ Asking /\ peer \in Forges /\ Holds[peer] <= have
  \* The bytes count as taken, and are gone unless the bug keeps them.
  /\ taken' = taken + 1 /\ held' = IF DropJunk THEN held ELSE held + 1
  \* No header came.
  /\ UNCHANGED <<have, peer, admitted>>

\* This peer's turn is over: it has nothing more, or a limit is reached.
TurnOver == Full \/ taken >= Most \/ (Holds[peer] <= have /\ peer \notin Forges)

\* The next peer is asked.
NextPeer ==
  \* Something is missing, and this peer cannot help, or may not any more.
  /\ ~admitted /\ have < Need /\ TurnOver
  \* The node has room for more, and there is a next peer to ask.
  /\ ~(Bounded /\ held >= Limit) /\ AskAll /\ peer + 1 \in Peers
  \* It starts with a count of its own.
  /\ peer' = peer + 1 /\ taken' = 0
  \* What is here stays.
  /\ UNCHANGED <<have, held, admitted>>

\* Whether there is nobody left to ask.
NobodyLeft == TurnOver /\ (peer + 1 \notin Peers \/ ~AskAll \/ (Bounded /\ held >= Limit))

\* The version is admitted: compared, or without the history that nobody gave.
Admit ==
  \* All of it is here, or nobody is left to ask and the node does not insist.
  /\ ~admitted /\ (have = Need \/ (NobodyLeft /\ GiveUp))
  \* It is done, and the memory is free.
  /\ admitted' = TRUE /\ held' = 0
  \* The rest stays as it was.
  /\ UNCHANGED <<have, peer, taken>>

\* The bug: nobody is left to ask, so the node asks the first peer again.
StartOver ==
  \* Something is still missing.
  /\ ~admitted /\ have < Need /\ NobodyLeft /\ ~GiveUp
  \* Back to the first peer, for good if nobody ever has it.
  /\ peer' = 1 /\ taken' = 0
  \* Nothing else changes.
  /\ UNCHANGED <<have, held, admitted>>

\* Any one of the steps above.
Next == Take \/ Junk \/ NextPeer \/ Admit \/ StartOver

\* Start as Init says, take only those steps, and never stop while a step is possible.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* The node takes at most the limit from one peer.
INV_TakenBounded == taken <= Limit
\* The node holds at most the limit.
INV_HeldBounded == held <= Limit
\* A version admitted without part of its history: no connected peer holds all of it, or the
\* history is longer than the limit.
INV_Compared ==
  (admitted /\ have < Need) => (Need > Limit \/ \A p \in Peers : Holds[p] < Need)
\* Every version is admitted in the end.
PROP_Admitted == <>admitted
====
