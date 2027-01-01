---- MODULE SlotCertificate ----
\* The story. Some writes need exactly one winner: one runner for a job, one
\* holder of a grant. Call the thing being won a slot, and each rival attempt
\* to win it a claim. A claim names its claimant: the one node that is
\* entitled to run the job if that claim wins. Winning matters because of
\* what happens next: the claimant runs the job, and that cannot be taken
\* back. The whole purpose is that at most one instance ever runs a job, and
\* that exactly one does when a single claim is made. With rival claims
\* this model promises only the first: the slot can lock and nobody runs.
\*
\* Who decides. A committee of numbered seats, 0 up to Seats - 1, and a
\* number called the quorum. Every seat weighs 1 here, so counting seats is
\* weighing them: the design's quorum is a weight, the smallest above two
\* thirds of the total, and with equal seats that weight is this count
\* (Lean quorumOf_equal_seats). The committee in force is named by a number,
\* its epoch; a later committee has another epoch and may seat other people
\* under the same seat numbers. The holder of a seat is a witness. A witness
\* signs a vote that names one claim. A vote is a signed protocol statement
\* (Lean voteStatement): its author is the seat, its domain is this slot
\* under this committee epoch, its position is the one fixed place a seat
\* has for its vote, and what it says is the claim. So two votes by one seat
\* for two claims in one slot and epoch are a fork of that seat's statements
\* wherever it wrote them (Lean double_vote_is_fork), and nothing else about
\* a seat's writing is: a vote for another slot is in another domain (Lean
\* other_domain_is_no_fork) and a vote under another epoch is in another
\* epoch (Lean other_epoch_vote_is_no_fork).
\*
\* Who checks. Every node, for itself. Votes travel one at a time, so two
\* nodes can hold different votes at the same moment. A node's view is the
\* set of votes it holds. A vote counts only if its slot and its epoch are
\* the ones being decided. A claim is certified AT A NODE when the node's
\* own view holds counted votes for it from a quorum of different seats. A
\* certificate is that list of votes and nothing more: anyone can carry it,
\* every node counts it again, and the answer depends only on which votes
\* the node holds, never on the order they came in.
\*
\* Learning and running are two things. Any node LEARNS the winner the
\* moment its own view certifies a claim; learning is counting, not a step.
\* Only one node RUNS: the claimant of the certified claim, and only once
\* its own view certifies it. A node that learns that another node's claim
\* won does nothing.
\*
\* Who can go wrong. An honest witness can crash at any point and come back.
\* A lying seat signs a vote for every claim it likes and shows different
\* votes to different nodes. An outsider holds no seat and signs votes too.
\* Anyone can carry a vote that was honestly signed for another slot or
\* under another epoch to any node. Nobody can sign in another's name.
\*
\* What an honest witness does, one step at a time: it chooses a claim in
\* memory, writes that choice to disk (the reservation), and only then lets
\* the vote out. A crash wipes memory and keeps the disk. On coming back it
\* reads the reservation, and if the vote was not out yet it lets that same
\* vote out. If the vote was already out there is nothing to do: a vote is
\* its fields, so sending it again is the same vote and changes nothing.
\* The vote here is a one-shot statement, a seat's single promise for the
\* slot, like a checkpoint statement in the EpochLog model. It is not a
\* finalize vote of a consensus engine: an engine's vote is no promise, and
\* a seat there reserves only after its engine has finalized.
\*
\* What must never happen.
\*   Two nodes run for the slot, or one node runs twice.
\*   A node runs a claim it is not the claimant of, or one that is not
\*   certified in its own view.
\*   Two nodes learn different winners, or one node learns two.
\*   An honest seat's votes for two claims both exist in this slot and epoch.
\*   An honest seat's vote is out and its disk says something else.
\* What stays true however many seats lie: take two certified claims and the
\* two certificates for them. The seats with a vote in both certificates are
\* the ones convicted. There are at least 2 * Quorum - Seats of them, every
\* one is a lying seat, and no honest seat is among them.
\*
\* What must always happen, and what need not. With one claim, votes that
\* are out reaching every connected node, and a quorum of honest seats that
\* are up or keep coming back, every connected node ends up learning the
\* winner and its claimant ends up running; and a seat that crashed after
\* reserving and before its vote left gets that same vote out. Nothing more
\* is promised. This model has a single round of voting, and a single round
\* locks under any contention at all: as soon as two claims both get votes,
\* the honest seats can split so that no claim ever reaches a quorum, and a
\* seat that has voted never votes again. Four configurations show this and
\* are expected to fail; they are witnesses of a limit, not guards.
\*   Red_TwoClaimsLock    no liar: four honest seats split two and two over
\*                        two claims. Two claims are enough; no liar is needed.
\*   Red_ThreeClaimsLock  no liar: four honest seats split two, one and one
\*                        over three claims, so not even the most-voted claim wins.
\*   Red_SplitLocks       one liar: three honest seats split two and one and
\*                        the liar completes no quorum.
\*   Red_OfflineSeat      one claim: one honest seat offline for good and a
\*                        silent liar leave fewer than a quorum.
\* Unlocking a slot (a further round, with a rule for which votes carry
\* over) is the job of the Simplex model, not of this one.
\*
\* The sizes. Two quorums share at least 2 * Quorum - Seats seats. With at
\* most f lying seats and Seats + f < 2 * Quorum they share an honest seat,
\* which votes once, so the two claims are the same. Four seats with a
\* quorum of three bear one liar, and five with a quorum of four; both are
\* the policy's quorum. Three seats with a quorum of two are BELOW the
\* policy, which gives three equal seats a quorum of three, and bear no liar
\* (Red_LowQuorum). The quorum is at least one: with a quorum of zero every
\* claim would be certified by no votes at all (Lean
\* no_quorum_certifies_nothing).
\*
\* The four guards. Each has one configuration that turns it off.
\*   CertifiedRun   a node runs only on a certificate it counted itself.
\*   ClaimantOnly   only the claimant of the certified claim runs.
\*   DurableFirst   a vote leaves only after its reservation is on disk.
\*   DomainBound    a vote counts only for the slot and epoch it names.
\*
\* Where each decision comes from. The owner is proofs/lean/ProtocolStatement.lean.
\*   Vote                the record Vote and voteStatement: one seat, one
\*                       epoch, one slot, one claim, as in Lean's Vote.
\*   Voted               voted: same seat, same domain, same claim
\*   Voters              voters: only seats are walked, each once
\*   Certified           certified
\*   Equivocators        equivocators: the seats with votes for BOTH of two
\*                       named claims
\*   INV_Accountable     two_certificates_convict
\*   INV_OneWinner       one_winner
\*   INV_HonestNeverForks  honest_author_is_never_forked, with the disk as the
\*                       record of what the author said
\* The Lean functions take one list of votes. Here that list is a node's
\* view, or for accountability the two certificates put together. Lean has
\* no claimant: who may run is decided here and has no Lean owner yet.
\*
\* How this relates to Claim.tla. That model has contending instances that
\* each start work on the claim their own view ranks highest. Its variable
\* executed is the set of instances that started work, and its
\* INV_ExecutionUnique says that set has at most one member: it counts
\* executing instances. It fails there (MC_Claim_Unfiltered_Execution.cfg):
\* two instances start before either has seen the other's claim. Here the
\* instances are the nodes, an instance's claim is the claim it is the
\* claimant of, and INV_ExecutionUnique counts the same thing: the nodes
\* that have run. This model puts a certificate in front of the step. With
\* CertifiedRun off, a node runs its own claim with no certificate, and
\* Red_NoCertificate fails the way Claim.tla does, with two nodes running.
\* Three things that comparison does not give. Claim.tla's contending
\* instances all write under one identity, so a claim there cannot say
\* which instance made it; naming a claimant needs an identity for each
\* instance, which this model takes as given. Claim.tla fails in the same
\* way when replication is filtered (MC_Claim_Filtered_Execution.cfg), so
\* filtering is no cure. And two rival claims, the very case that fails
\* there, lock here (Red_TwoClaimsLock): the certificate gives at most one
\* runner under contention, not exactly one.
\*
\* What this does not cover. How a locked slot unlocks (the Simplex model).
\* Changing the committee: one committee epoch is in force here, and the
\* EpochLog model owns committee change. Who holds a seat under another
\* epoch: a vote from another epoch is simply a vote that exists and names
\* that epoch. What a fork proof against a seat does to later slots: here a
\* convicted seat's votes still count in this slot, so a certificate never
\* stops being one. The envelope a vote travels in: a vote is its seat, its
\* slot, its epoch and its claim, so the same vote wrapped twice is one vote
\* and a repeated vote counts once. How claims reach nodes and witnesses:
\* every claim is known to everyone from the start. Nodes passing votes to
\* each other: any vote that is out can already reach any node directly, so
\* relaying adds no view that is not already possible; but a liar's vote
\* shown to one node is not sure to reach another, so with a liar's vote in
\* the certificate one node can learn while the claimant never does. A node
\* that crashes while running and runs again after it restarts, and the
\* job's own protection against being done twice: a node here runs at most
\* once and does not crash.
\*
\* How this maps onto DefraDB. A seat is an entry of the committee that the
\* log's root names or that an accepted handoff names; access control is a
\* copy of that list and does not decide it. A vote is a signed statement checked by
\* verify_block_signature in crates/database/db/src/block/verify.rs. A node
\* is a DefraDB instance and its view is the statements it has stored.
\* Nothing in the code builds a vote, counts a certificate or gates an
\* effect on one yet; this model is ahead of the code.
EXTENDS Naturals, FiniteSets   \* numbers and set sizes

CONSTANTS   \* what a configuration fixes
  Seats,              \* how many seats the committee has; they are numbered 0 .. Seats - 1
  Quorum,             \* how many different seats certify a claim
  Slot,               \* the number of the slot being decided
  Epoch,              \* the number of the committee epoch in force
  Elsewhere,          \* votes that exist for another slot or under another epoch
  Liars,              \* the seats whose holders lie
  Outsiders,          \* signers that hold no seat
  Steady,             \* honest seats that never crash
  Offline,            \* honest seats that are down from the start and never come back
  Claims,             \* the rival claims for the slot
  Nodes,              \* the nodes that hold votes, count certificates and run
  Claimant,           \* for each claim, the one node entitled to run if it wins
  Connected,          \* the nodes that every published vote is sure to reach
  CertifiedRun,       \* GREEN TRUE; Red_NoCertificate FALSE: a node runs its claim without a certificate
  ClaimantOnly,       \* GREEN TRUE; Red_AnyNodeRuns FALSE: any node that holds the certificate runs
  DurableFirst,       \* GREEN TRUE; Red_VoteBeforeDurable FALSE: a vote leaves before its reservation is on disk
  DomainBound         \* GREEN TRUE; Red_EpochUnbound FALSE: a vote counts whatever slot and epoch it names

SeatSet == 0..(Seats - 1)                        \* the seats, as in Lean's List.range seats
Honest == SeatSet \ Liars                        \* the seats whose holders follow the rules
Returning == Honest \ (Steady \cup Offline)      \* honest seats that may crash and always come back
Signers == SeatSet \cup Outsiders                \* everyone who can sign a vote
None == "none"                                   \* stands for "no claim chosen" and "nothing on disk"
SlotSet == {Slot} \cup {v.slot : v \in Elsewhere}       \* every slot number a vote here names
EpochSet == {Epoch} \cup {v.epoch : v \in Elsewhere}    \* every epoch number a vote here names

ASSUME Seats \in Nat /\ Seats >= 1                           \* there is a committee
ASSUME Quorum \in Nat /\ Quorum >= 1                         \* at least one vote is needed: never a quorum of zero
ASSUME Quorum <= Seats                                       \* a quorum that can be met
ASSUME Slot \in Nat /\ Epoch \in Nat                         \* the slot and the epoch are numbers
ASSUME Liars \subseteq SeatSet                               \* liars hold seats
ASSUME Outsiders \cap SeatSet = {}                           \* outsiders hold none
ASSUME Steady \subseteq Honest /\ Offline \subseteq Honest   \* both kinds are honest seats
ASSUME Steady \cap Offline = {}                              \* a seat is not both
ASSUME Connected \subseteq Nodes                             \* connected nodes are nodes
ASSUME None \notin Claims                                    \* "none" is not a claim
ASSUME Claimant \in [Claims -> Nodes]                        \* every claim names one node as its claimant
ASSUME Elsewhere \subseteq [witness : SeatSet, slot : Nat, epoch : Nat, claim : Claims]   \* votes from elsewhere carry seat numbers too
ASSUME \A v \in Elsewhere : v.slot # Slot \/ v.epoch # Epoch \* and each names another slot or another epoch
ASSUME CertifiedRun \in BOOLEAN                              \* the first guard is on or off
ASSUME ClaimantOnly \in BOOLEAN                              \* the second guard is on or off
ASSUME DurableFirst \in BOOLEAN                              \* the third guard is on or off
ASSUME DomainBound \in BOOLEAN                               \* the fourth guard is on or off

\* A vote: the signer, the slot and committee epoch it votes in, and the
\* claim it names. The position is the same for every vote, so it is left out.
Vote == [witness : Signers, slot : SlotSet, epoch : EpochSet, claim : Claims]

\* The vote of signer w for claim c in the slot and epoch being decided.
VoteOf(w, c) == [witness |-> w, slot |-> Slot, epoch |-> Epoch, claim |-> c]

\* Whether a vote counts here. With DomainBound it must name the slot and
\* the epoch being decided. Without it every vote counts.
Counts(v) == DomainBound => (v.slot = Slot /\ v.epoch = Epoch)

\* mem[s]:    the claim honest seat s has chosen, as held in memory; lost in a crash.
\* disk[s]:   the reservation of honest seat s on disk; survives a crash.
\* up[s]:     whether honest seat s is running.
\* stranded:  honest seats that crashed with a reservation on disk and the
\*            vote not yet out. Only the properties read it; no step does.
\* published: the honest votes that have left their witness and can reach any node.
\* view[n]:   the votes node n holds.
\* ran[n]:    the claims node n has run. It only grows: a run is not undone.
VARIABLES mem, disk, up, stranded, published, view, ran   \* the state, as described above
vars == <<mem, disk, up, stranded, published, view, ran>>   \* all of the state

TypeOK ==   \* every variable has the shape described above
  /\ mem \in [Honest -> Claims \cup {None}]                \* a chosen claim or nothing
  /\ disk \in [Honest -> Claims \cup {None}]               \* a reserved claim or nothing
  /\ up \in [Honest -> BOOLEAN]                            \* running or not
  /\ stranded \subseteq Honest                             \* only honest seats are tracked
  /\ published \subseteq {VoteOf(s, c) : s \in Honest, c \in Claims}   \* only honest votes for this slot and epoch go out this way
  /\ \A n \in Nodes : view[n] \subseteq Vote               \* a node holds only well-formed votes
  /\ \A n \in Nodes : ran[n] \subseteq Claims              \* a node runs only claims
  /\ DOMAIN view = Nodes /\ DOMAIN ran = Nodes             \* one view and one record per node

\* Whether seat w has a counted vote for claim c among the votes V. Lean: voted.
Voted(V, c, w) == \E v \in V : v.witness = w /\ v.claim = c /\ Counts(v)

\* The seats with a counted vote for claim c among the votes V. Only seats
\* are walked, so an outsider's vote counts for nothing, and each seat is
\* one element however many copies of its vote arrive. Lean: voters.
Voters(V, c) == {w \in SeatSet : Voted(V, c, w)}

\* Whether the votes V certify claim c: a quorum of different seats voted
\* for it. Lean: certified.
Certified(V, c) == Quorum <= Cardinality(Voters(V, c))

\* Whether node n has learned that claim c won: its own view certifies c.
\* Learning is counting. It is not a step and nothing is written down.
Learned(n, c) == Certified(view[n], c)

\* The seats with counted votes for both of two named claims among the
\* votes V. Lean: equivocators.
Equivocators(V, c1, c2) == {w \in SeatSet : Voted(V, c1, w) /\ Voted(V, c2, w)}

\* The certificate node n can show for claim c: the counted seat votes for c it holds.
CertificateOf(n, c) == {v \in view[n] : v.claim = c /\ v.witness \in SeatSet /\ Counts(v)}

\* Every vote that exists anywhere.
AllVotes == published \cup UNION {view[n] : n \in Nodes}

\* The nodes that have run.
Runners == {n \in Nodes : ran[n] # {}}

Init ==   \* the start
  /\ mem = [s \in Honest |-> None]             \* nobody has chosen
  /\ disk = [s \in Honest |-> None]            \* nothing is reserved
  /\ up = [s \in Honest |-> s \notin Offline]  \* everyone runs except the offline seats
  /\ stranded = {}                             \* nobody has crashed
  /\ published = {}                            \* no vote is out
  /\ view = [n \in Nodes |-> {}]               \* no node holds a vote
  /\ ran = [n \in Nodes |-> {}]                \* no node has run

\* An honest witness that is up and has no choice in memory chooses a claim.
\* After a restart memory holds the reservation, so a witness with a
\* reservation never gets here.
Choose(s, c) ==
  /\ up[s]                                     \* it is running
  /\ mem[s] = None                             \* it has not chosen
  /\ mem' = [mem EXCEPT ![s] = c]              \* it chooses c, in memory only
  /\ UNCHANGED <<disk, up, stranded, published, view, ran>>        \* nothing else changes

\* The witness writes its choice to disk. This is the reservation.
Persist(s) ==
  /\ up[s]                                     \* it is running
  /\ mem[s] # None                             \* it has chosen
  /\ disk[s] = None                            \* nothing is reserved yet
  /\ disk' = [disk EXCEPT ![s] = mem[s]]       \* the choice is now on disk
  /\ UNCHANGED <<mem, up, stranded, published, view, ran>>         \* nothing else changes

\* The witness lets its vote out. With DurableFirst the vote it lets out is
\* the one on disk. Letting out a vote that is already out changes nothing,
\* so that case is not a step.
Publish(s) ==
  /\ up[s]                                     \* it is running
  /\ mem[s] # None                             \* it has chosen
  /\ DurableFirst => disk[s] = mem[s]          \* the guard: reserved on disk first
  /\ VoteOf(s, mem[s]) \notin published        \* the vote is not out yet
  /\ published' = published \cup {VoteOf(s, mem[s])}               \* now it is
  /\ UNCHANGED <<mem, disk, up, stranded, view, ran>>              \* nothing else changes

\* The witness crashes. Memory is lost, the disk is kept. If it had a
\* reservation and the vote was not out, the seat is noted as stranded.
Crash(s) ==
  /\ s \in Returning                           \* steady seats never crash
  /\ up[s]                                     \* it is running
  /\ up' = [up EXCEPT ![s] = FALSE]            \* it stops
  /\ mem' = [mem EXCEPT ![s] = None]           \* memory is gone
  /\ stranded' = IF disk[s] # None /\ VoteOf(s, disk[s]) \notin published   \* reserved and the vote not out?
                 THEN stranded \cup {s}        \* then note the seat
                 ELSE stranded                 \* otherwise note nothing
  /\ UNCHANGED <<disk, published, view, ran>>                      \* nothing else changes

\* The witness comes back and reads its reservation into memory.
Recover(s) ==
  /\ s \in Returning                           \* offline seats never come back
  /\ ~up[s]                                    \* it is down
  /\ up' = [up EXCEPT ![s] = TRUE]             \* it runs again
  /\ mem' = [mem EXCEPT ![s] = disk[s]]        \* and knows what it reserved, if anything
  /\ UNCHANGED <<disk, stranded, published, view, ran>>            \* nothing else changes

\* A published vote reaches a node.
Deliver(v, n) ==
  /\ v \in published                           \* the vote is out
  /\ v \notin view[n]                          \* the node does not hold it yet
  /\ view' = [view EXCEPT ![n] = @ \cup {v}]   \* now it does
  /\ UNCHANGED <<mem, disk, up, stranded, published, ran>>         \* nothing else changes

\* A lying seat or an outsider signs a vote for any claim, in this slot and
\* epoch, and shows it to one node. It can show another node a different
\* vote, or nothing.
Show(a, c, n) ==
  /\ a \in Liars \cup Outsiders                \* only they act outside the rules
  /\ VoteOf(a, c) \notin view[n]               \* the node does not hold this vote yet
  /\ view' = [view EXCEPT ![n] = @ \cup {VoteOf(a, c)}]            \* now it does
  /\ UNCHANGED <<mem, disk, up, stranded, published, ran>>         \* nothing else changes

\* Someone carries a vote from another slot or another epoch to a node.
\* The vote is genuine; it was signed for somewhere else.
Replay(v, n) ==
  /\ v \in Elsewhere                           \* a vote from elsewhere
  /\ v \notin view[n]                          \* the node does not hold it yet
  /\ view' = [view EXCEPT ![n] = @ \cup {v}]   \* now it does
  /\ UNCHANGED <<mem, disk, up, stranded, published, ran>>         \* nothing else changes

\* A node runs a claim: it runs the job or applies the grant. With
\* CertifiedRun it does so only when its own view certifies the claim.
\* With ClaimantOnly it does so only if it is that claim's claimant. Nothing
\* else holds it back: a second claim is not run because a second claim is
\* never certified, so the certificate and the claimant are the only fence.
\* Without CertifiedRun a node acts once, with no certificate, as each
\* instance in Claim.tla acts once on the claim its own view prefers.
Run(n, c) ==
  /\ c \notin ran[n]                           \* it has not run this claim
  /\ IF CertifiedRun                           \* the first guard
     THEN Learned(n, c)                        \* on: certified in its own view
     ELSE ran[n] = {}                          \* off: no certificate, the first time
  /\ ClaimantOnly => Claimant[c] = n           \* the second guard: only the claimant
  /\ ran' = [ran EXCEPT ![n] = @ \cup {c}]     \* the job runs
  /\ UNCHANGED <<mem, disk, up, stranded, published, view>>        \* nothing else changes

Next ==   \* one step is one of these
  \/ \E s \in Honest, c \in Claims : Choose(s, c)                  \* a witness chooses
  \/ \E s \in Honest : Persist(s)                                  \* a witness reserves
  \/ \E s \in Honest : Publish(s)                                  \* a witness lets its vote out
  \/ \E s \in Honest : Crash(s)                                    \* a witness crashes
  \/ \E s \in Honest : Recover(s)                                  \* a witness comes back
  \/ \E v \in published, n \in Nodes : Deliver(v, n)               \* a vote reaches a node
  \/ \E a \in Signers, c \in Claims, n \in Nodes : Show(a, c, n)   \* a liar or outsider shows a vote
  \/ \E v \in Elsewhere, n \in Nodes : Replay(v, n)                \* a vote from elsewhere is carried in
  \/ \E n \in Nodes, c \in Claims : Run(n, c)                      \* a node runs

\* What is relied on to happen.
\* A steady seat takes each of its steps once the step stays possible.
\* A returning seat comes back after every crash, and takes each of its
\* steps if the step is possible again and again: it is up long enough,
\* sooner or later. Which claim a seat chooses is not up to this rule.
\* A published vote reaches every connected node. A connected node runs a
\* claim once it is allowed to. Liars, outsiders, offline seats, carriers
\* of votes from elsewhere and nodes that are not connected are relied on
\* for nothing.
Fairness ==   \* the reliance, clause by clause
  /\ \A s \in Steady : WF_vars(\E c \in Claims : Choose(s, c))     \* a steady seat chooses
  /\ \A s \in Steady : WF_vars(Persist(s))                         \* a steady seat reserves
  /\ \A s \in Steady : WF_vars(Publish(s))                         \* a steady seat publishes
  /\ \A s \in Returning : WF_vars(Recover(s))                      \* a returning seat comes back
  /\ \A s \in Returning : SF_vars(\E c \in Claims : Choose(s, c))  \* and sooner or later chooses
  /\ \A s \in Returning : SF_vars(Persist(s))                      \* and sooner or later reserves
  /\ \A s \in Returning : SF_vars(Publish(s))                      \* and sooner or later publishes
  /\ \A n \in Connected, s \in Honest, c \in Claims : WF_vars(Deliver(VoteOf(s, c), n))   \* published votes arrive
  /\ \A n \in Connected, c \in Claims : WF_vars(Run(n, c))         \* a connected node runs what it may run

Spec == Init /\ [][Next]_vars /\ Fairness   \* start, then steps, with the reliance above

\* The headline. At most one node ever runs for the slot, and that node
\* runs once. This counts the nodes that have run, as INV_ExecutionUnique in
\* Claim.tla counts the instances that have started work. Two nodes running
\* the SAME claim break it just as two nodes running rival claims do.
INV_ExecutionUnique ==   \* stated over the nodes and what each has run
  /\ Cardinality(Runners) <= 1                                     \* at most one node has run
  /\ \A n \in Nodes : Cardinality(ran[n]) <= 1                     \* and it has run one claim, not two

\* The other half of the headline. A node that has run a claim is that
\* claim's claimant, and its own view certifies the claim.
INV_RunnerIsCertifiedClaimant ==   \* stated over everything that was run
  \A n \in Nodes : \A c \in ran[n] : Claimant[c] = n /\ Learned(n, c)   \* the claimant, on its own certificate

\* No two nodes learn different winners, and no node learns two. Lean: one_winner.
INV_OneWinner ==   \* stated over every pair of views
  \A a, b \in Nodes : \A c1, c2 \in Claims :                       \* any two nodes, any two claims
    (Learned(a, c1) /\ Learned(b, c2)) => c1 = c2                  \* both learned means the same claim

\* No honest seat's counted votes for two different claims both exist
\* anywhere. Lean: honest_author_is_never_forked.
INV_HonestNeverForks ==   \* stated over every vote that exists
  \A c1, c2 \in Claims :                                           \* any two claims
    c1 # c2 => Equivocators(AllVotes, c1, c2) \cap Honest = {}     \* no honest seat voted for both

\* An honest seat's vote that is out is the vote reserved on its disk.
INV_PublishedIsReserved ==   \* stated over the votes that are out
  \A v \in published : disk[v.witness] = v.claim   \* each vote that is out matches its seat's disk

\* Accountability. Take two different claims certified at two nodes (or at
\* one) and put the two certificates together. The seats with a vote for
\* both of those two claims are convicted. There are at least
\* 2 * Quorum - Seats of them, and every one is a liar, never an honest
\* seat. A seat that voted twice for some other pair of claims is not
\* counted. This says something only where two rival claims can both be
\* certified, so only the configurations with more liars than the quorum
\* bears list it. Lean: two_certificates_convict.
INV_Accountable ==   \* stated over every pair of rival certificates
  \A a, b \in Nodes : \A c1, c2 \in Claims :                       \* any two nodes, any two claims
    (c1 # c2 /\ Learned(a, c1) /\ Learned(b, c2)) =>               \* two rival certificates
      LET both == CertificateOf(a, c1) \cup CertificateOf(b, c2)   \* the two certificates together
          convicted == Equivocators(both, c1, c2)                  \* the seats in both
      IN /\ Cardinality(convicted) + Seats >= 2 * Quorum           \* at least 2 * Quorum - Seats of them
         /\ convicted \subseteq Liars                              \* each one is a liar
         /\ convicted \cap Honest = {}                             \* and none is honest

\* With one claim and enough honest seats, every connected node ends up
\* learning the winner.
PROP_EveryNodeLearns == \A n \in Connected : <>(\E c \in Claims : Learned(n, c))

\* With one claim and enough honest seats, the claimant, if it is
\* connected, ends up running its claim.
PROP_ClaimantRuns ==   \* stated for each claim; meant for one claim
  \A c \in Claims : Claimant[c] \in Connected => <>(c \in ran[Claimant[c]])   \* a connected claimant runs

\* Every claim has an honest vote that is out: the slot is as contested as
\* it will get.
EveryClaimVoted == \A c \in Claims : \E s \in Honest : VoteOf(s, c) \in published

\* The least that deciding could mean: once every claim has an honest vote
\* out, some connected node ends up learning a winner. True with one claim
\* and enough honest seats. The four limit configurations fail even this,
\* so their failing runs are ones in which every claim named there really
\* was voted for and still nobody ever learns a winner.
PROP_VotedSlotDecides ==   \* true uncontended, false in the limits
  EveryClaimVoted ~> (\E n \in Connected, c \in Claims : Learned(n, c))   \* all voted leads to a winner learned

\* A seat that crashed after reserving and before its vote left gets that
\* same vote out in the end.
PROP_StrandedVoteGetsOut ==   \* stated for each honest seat
  \A s \in Honest : (s \in stranded) ~> (VoteOf(s, disk[s]) \in published)   \* stranded leads to published

\* The statements below are false on purpose. Each says that something
\* never happens; a configuration that lists one is expected to fail, and
\* the failing run shows that the thing does happen, so the checks above are
\* not passing for lack of anything to check.

\* "No claim is ever certified at any node."
NEVER_Certified == \A n \in Nodes, c \in Claims : ~Learned(n, c)

\* "Once a node has run, no other node ever learns the winner." False: the
\* claimant runs, another node holds the same certificate, knows who won,
\* and has not run.
NEVER_LearnsAndDoesNotRun ==   \* false on purpose
  \A n, m \in Nodes, c \in Claims :                                \* a runner, another node, a claim
    ~ /\ c \in ran[n]                                              \* n has run c
      /\ m # n /\ Claimant[c] # m                                  \* m is another node and not the claimant
      /\ Learned(m, c)                                             \* m has learned that c won
      /\ ran[m] = {}                                               \* and m has not run

\* "A stranded seat never gets its reserved vote out."
NEVER_Republished == \A s \in stranded : VoteOf(s, disk[s]) \notin published

\* "A claim certified at one node is certified at every node."
NEVER_ViewsDiffer ==   \* false on purpose
  \A a, b \in Nodes, c \in Claims : Learned(a, c) => Learned(b, c)   \* any two nodes agree on every claim

\* "A liar never shows two nodes two different votes."
NEVER_TwoFaces ==   \* false on purpose
  \A l \in Liars, a, b \in Nodes, c1, c2 \in Claims :              \* any liar, two nodes, two claims
    ~ /\ c1 # c2                                                   \* different claims
      /\ VoteOf(l, c1) \in view[a] /\ VoteOf(l, c1) \notin view[b] \* one vote shown only to a
      /\ VoteOf(l, c2) \in view[b] /\ VoteOf(l, c2) \notin view[a] \* the other shown only to b

\* "Two different claims are never both certified." True within the sizes
\* the quorum was chosen for; false with more liars than that.
NEVER_TwoCertificates == INV_OneWinner

\* "Two nodes never both run." True within the sizes the quorum was chosen
\* for; false with more liars than that: each claimant runs on its own
\* certificate.
NEVER_TwoRunners == Cardinality(Runners) <= 1

\* "A node never holds enough signers for a claim that is still not
\* certified." False once an outsider's vote or nothing but outsiders make
\* up the number: the signers are there and the seats are not.
NEVER_OutsiderIgnored ==   \* false on purpose
  \A n \in Nodes, c \in Claims :                                   \* any node, any claim
    ~ /\ ~Learned(n, c)                                            \* not certified
      /\ Cardinality({w \in Signers : Voted(view[n], c, w)}) >= Quorum   \* though a quorum of signers voted

\* "A node never holds votes for a claim from a quorum of seat numbers,
\* counting every vote from elsewhere it holds, with the claim still not
\* certified." False: a node holds every vote from elsewhere, one for
\* another epoch and one for another slot where the configuration has both;
\* with the votes of this slot and epoch the seat numbers add up to a
\* quorum, and the claim is not certified.
NEVER_ElsewhereIgnored ==   \* false on purpose
  \A n \in Nodes, c \in Claims :                                   \* any node, any claim
    ~ /\ ~Learned(n, c)                                            \* not certified
      /\ Elsewhere \subseteq view[n]                               \* though it holds every vote from elsewhere
      /\ Cardinality({w \in SeatSet : \E v \in view[n] : v.witness = w /\ v.claim = c}) >= Quorum   \* and the seat numbers reach a quorum

\* "With two rival certificates, the convicted seats are never fewer than
\* every seat that voted twice." False with three claims: a seat that voted
\* for one certified claim and for a third claim voted twice, is not in both
\* certificates, and is not counted, while the count is exactly
\* 2 * Quorum - Seats.
NEVER_UnrelatedDoubleVoter ==   \* false on purpose
  \A a, b \in Nodes : \A c1, c2, c3 \in Claims :                   \* two nodes, three claims
    ~ /\ c1 # c2 /\ c3 # c1 /\ c3 # c2                             \* all different
      /\ Learned(a, c1) /\ Learned(b, c2)                          \* two rival certificates
      /\ LET both == CertificateOf(a, c1) \cup CertificateOf(b, c2)    \* the two certificates together
             convicted == Equivocators(both, c1, c2)               \* the seats in both
         IN /\ Cardinality(convicted) + Seats = 2 * Quorum         \* exactly the least number
            /\ Equivocators(AllVotes, c1, c3) \ convicted # {}     \* and another double voter is left out
====
