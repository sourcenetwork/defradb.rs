---- MODULE Simplex ----
\* The story. A committee has to put blocks in one order. The SlotCertificate
\* model shows that one round of voting can lock for good: the honest seats
\* split between two rivals and nobody may change a vote. Simplex is the
\* protocol that gets out of that lock. It is described here as the crate
\* commonware-consensus, version 2026.10.0, implements it in its module
\* simplex: the documentation at the top of that module ("Specification for
\* View v" and what follows it), and where that is silent the voter itself
\* (what it does with a finalization it receives, what it does when it
\* reads its journal back). The original is the paper Simplex Consensus,
\* eprint 2023/463.
\*
\* Who acts. A committee of numbered seats, 0 up to Seats - 1, for one
\* epoch. Each seat has a weight. Everything that is counted is counted by
\* weight, never by the number of seats. The quorum is worked out, not
\* chosen: the smallest weight strictly above two thirds of the total. So
\* one seat: 1. Two equal seats: 2. Three: 3. Four: 3. Five: 4. Weights 2,
\* 1, 1: 3. Weights 3, 1: 3, and the heavy seat is a quorum alone. Time is
\* cut into views, numbered from 1. Each view has one seat as its leader;
\* leaders go by seat, not by weight. View 0 is the start that everybody
\* agrees on and nobody votes for.
\*
\* Blocks. What is ordered is blocks. A block names the block before it by
\* digest, back to a root everybody agrees on, so a block fixes its whole
\* chain. Two different blocks with the same parent are rivals; neither is
\* on the other's chain.
\*
\* What is voted on. The leader of a view makes a proposal: the view, the
\* VIEW of the proposal it builds on (its parent), and the digest of its
\* block. The parent's digest is not in the proposal. It is the application
\* that checks, before a seat accepts the proposal, that the block links to
\* the block of the parent view. A seat signs three kinds of vote:
\*   notarize: "I accept this proposal for this view."
\*   nullify:  "I give up on this view."
\*   finalize: "I saw this proposal notarized, and did not give up."
\* What a vote says, without the seat that says it, is called a ballot here.
\* Seats with the same ballot that weigh a quorum together are a
\* certificate: a notarization, a nullification, a finalization. A
\* certificate is that list of votes and nothing more; signatures are one
\* per seat and name the seat.
\*
\* What an honest seat does.
\*   It works in one view at a time, its current view, and never goes back
\*   to an earlier one.
\*   It notarizes a proposal of its current view if the proposal comes from
\*   that view's leader, it has not notarized in this view, it has not given
\*   up on this view, the parent view is the start or holds a notarized
\*   proposal that its application certified, the block links to that
\*   proposal's block, and every view skipped between the parent and this
\*   view is nullified. A leader's own notarize vote is how it proposes.
\*   When it sees a notarization it asks its application to certify the
\*   proposal. Until the answer is yes it does not move on because of that
\*   notarization, does not build on it and does not vote to finalize it.
\*   It gives up on its current view when its timer fires, unless it has
\*   already voted to finalize in this view.
\*   It votes to finalize a notarized, certified proposal unless it has
\*   given up on that view, has already voted to finalize in it, or has
\*   itself notarized a different proposal there.
\*   It moves past a view once the view has a nullification, a finalization,
\*   or a notarization of a proposal its application certified.
\*   It writes every vote to its journal before the vote leaves it. After a
\*   crash it reads the journal back and takes every vote in it as cast. It
\*   does NOT send them again. Only a nullify vote is sent again, when the
\*   timer fires again. So a notarize or finalize vote caught by a crash
\*   between journal and send is lost, and the seat never casts another in
\*   its place.
\*   It holds the first finalization it receives for a view, after checking
\*   the certificate. It does NOT check that the block links back to the
\*   blocks of the finalizations it already holds.
\*
\* Who can go wrong. A lying seat signs any vote of its own, for any view,
\* and shows it to whichever nodes it likes. Nobody signs in another's name.
\* Messages arrive in any order or never, until the network settles. An
\* honest seat can crash and come back, or be offline throughout.
\*
\* What a node knows. A node acts on certificates and on the leader's
\* proposal. Any vote that exists can reach any node, and no node is made to
\* look, so a node may act on any certificate that the existing votes can
\* make up, and may equally not have seen it yet. That says the same as
\* giving each node its own bag of delivered votes, and it is far smaller.
\* A seat's current view is not written down for the same reason. Where
\* Observe is on, a node also records each finalization it receives, and
\* the two rules that read that record are in force; where it is off, nodes
\* are ones that have received none yet.
\*
\* Final. A proposal with a finalization is final, and so is every block
\* its block links back to. Not every proposal notarized in the parent view:
\* only the one block the link names.
\*
\* What must never happen, while the liars weigh F and Total + F < 2 * Quorum.
\*   Two final blocks that are not on one chain: in any certificates the
\*   votes can make up (INV_Agreement), so at any one node
\*   (INV_NoConflictHeld) and at any two (INV_NodesAgree).
\*   A view that is both finalized and nullified (INV_NotBoth), or holds two
\*   finalized proposals (INV_OneFinalization) or two notarized ones
\*   (INV_OneNotarization).
\*   A final proposal whose parent view holds no notarized proposal carrying
\*   the block it links to (INV_ParentNotarized), or that skips a view that
\*   is not nullified (INV_SkippedNullified).
\* What must never happen, however many seats lie.
\*   An honest seat's votes are evidence against it (INV_HonestNeverFaulty),
\*   also across a crash. A vote is out that is not in the journal
\*   (INV_SentIsJournaled). A lost notarize or finalize vote is sent after
\*   all (PROP_LostStaysLost).
\*
\* What a finalize vote is worth: the reason a checkpoint is signed after a
\* finalization and not with the finalize vote. Two findings, each a
\* configuration.
\*   Within the liar bound an honest seat votes to finalize two rival
\*   blocks (Red_ReachesHonestFinalizeVotesConflict; with no liar at all,
\*   Red_ReachesFinalizeVotesConflictNoLiar). It sees block A notarized in
\*   view 1 and votes to finalize it. The others time out and nullify view
\*   1, which they may, having only notarized. View 2 builds a rival block B
\*   on the start, and the same seat rightly votes to finalize B, which is
\*   finalized. Nobody did anything wrong. So if a seat promised with its
\*   finalize vote to stay on one chain, one slow view would make honest
\*   seats stop, inside the liar bound. Within the bound what never
\*   conflicts is finalizations, at any node (INV_NoConflictHeld, GREEN).
\*   Above the liar bound one honest node receives two finalizations of
\*   rival blocks and holds both (Red_ObserverHoldsTwoFinalizations): three
\*   liars of four finalize block A in view 1 and its rival B in view 2, the
\*   node checks both certificates, and nothing compares the second with
\*   the first. The engine hands both up. Whoever signs a checkpoint must
\*   make that comparison itself, and stop.
\*
\* Evidence. The implementation knows three kinds, each two votes by one
\* seat in one view: two notarize votes for different proposals, two finalize
\* votes for different proposals, a nullify vote and a finalize vote.
\* "In one view" is the whole of it. Two finalize votes by one seat for
\* rival blocks in one view convict that seat. Two finalize votes by one
\* seat for rival blocks in DIFFERENT views convict nobody: an honest seat
\* may cast them, with a liar present and with none
\* (Red_ReachesHonestFinalizeVotesConflict,
\* Red_ReachesFinalizeVotesConflictNoLiar). So two finalizations of rival
\* blocks in different views, and seats that signed both, are by themselves
\* evidence against no seat. That is the case the EpochLog model means by
\* "conflicting finalizations convict nobody". Two finalizations in one
\* view are the other case, and they do convict.
\*
\* Accountability, and where it stops. Asked for: whenever agreement is
\* broken, the votes hold evidence against seats weighing at least
\* 2 * Quorum - Total, all of them liars (INV_Accountable). Found, at the
\* sizes searched: that is TRUE while the liars weigh less than a quorum,
\* because then every certificate holds an honest vote and the honest voter
\* checked the parent and the skipped views. It is FALSE once the liars
\* weigh a quorum: they finalize one block in view 1 and its rival in view
\* 2, sign no nullify vote at all, and no seat has two votes that conflict
\* (Red_UnaccountableFork; the two blocks are different digests with the
\* same parent. In the version before this one the two proposals carried
\* the same payload, which showed a broken view rule and not two blocks).
\* What holds for every number of liars is weaker (INV_OnePlaceConvicts):
\* two finalizations in ONE view convict weight 2 * Quorum - Total (Lean
\* two_certificates_convict), and so do two notarizations in one view, and a
\* finalization and a nullification of one view. A second finding: when a
\* fork crosses views the evidence is in nullify votes and never in the
\* finalizations alone (Red_ReachesForkNeedsNullify). A third: a notarize
\* vote for one proposal and a finalize vote for another, by one seat in
\* one view, are none of the three kinds of evidence. Honest seats never do
\* it; liars here may. INV_Accountable counts evidence anywhere in the
\* votes, not only evidence that belongs to the fork at hand; the
\* configurations with clean liars, below, do not have that slack.
\*
\* What must always happen, and what need not. Nothing is promised before
\* the network settles. After it settles, seats that are up stay up, seats
\* that crashed come back, and an honest seat's timer fires only in a view
\* that cannot be relied on: one whose leader lies or is not up throughout,
\* that some honest seat has already given up on, or that lost a vote in a
\* crash. Then, with the honest seats that are not offline weighing a
\* quorum, no view stays open (PROP_Unlocks): a view whose honest seats are
\* split, whose leader says nothing, or that lost a notarize vote, gets
\* nullified. A view that can be relied on ends with a finalization of that
\* view or a later one (PROP_GoodViewFinalizes), a finalization that is out
\* reaches every honest node (PROP_FinalReachesNodes; see "What the engine
\* hands over" for why this is a property of the model's network and not of
\* the implementation), and a journaled nullify vote for a view the seat is
\* still in goes out (PROP_NullifyGoesOut). A nullify vote is retried only
\* in the seat's current view; one journaled and not sent for a view the
\* seat has left is lost like any other vote
\* (Red_ReachesNullifyLostForGood).
\*
\* Limits. These configurations are expected to fail; they are limits, not
\* guards.
\*   Before the network settles nobody need move (Red_NoProgressBeforeSettle).
\*   When every leader lies and says nothing, every view is nullified and
\*   nothing is ever final (Red_EveryLeaderLies).
\*   With one, two or three equal seats the quorum is everyone. One seat
\*   offline stops everything: not even a nullification forms
\*   (Red_Limit_OneSeatOffline, Red_Limit_TwoSeatsOneOffline,
\*   Red_Limit_ThreeSeatsOneOffline). Safety does not suffer: two or three
\*   equal seats stay safe with one liar among them.
\*   A vote lost between journal and send stays lost
\*   (Red_Limit_JournaledVoteLost). Where every seat must sign, a lost
\*   NOTARIZE vote stalls its view until the view is nullified, which it can
\*   be, the seat that lost the vote included
\*   (Red_ReachesLostNotarizeUnlocked). A lost FINALIZE vote cannot be
\*   answered that way: every seat has voted to finalize, so none may
\*   nullify, and the view has neither certificate for good
\*   (Red_Limit_LostFinalizeStalls, which fails PROP_NotarizedViewFinalizes;
\*   that property holds where no vote is lost). The seats still move on, because the
\*   view is notarized, and a later finalization makes its block final
\*   through the link (Red_ReachesLostFinalizeCovered). If that view carried
\*   the last block of the epoch there is no later one.
\*   A seat that weighs more than the bound and lies forks alone
\*   (Red_Limit_HeavyLiar211, Red_Limit_HeavyLiar31).
\*
\* The guards. Each is a constant, TRUE in every GREEN configuration, with
\* one RED configuration that turns it off: the quorum rule
\* (Red_LowQuorum), GuardOneNotarize, GuardNoFinalizeAfterNullify,
\* GuardNoNullifyAfterFinalize, GuardParent, GuardLink, GuardSkips,
\* DurableFirst.
\*
\* Where the implementation differs from the paper; the implementation is
\* what is written here.
\*   Notarize and nullify are two messages, not a vote for a block or for a
\*   dummy block. A seat may notarize and later nullify one view; it never
\*   notarizes after it nullified.
\*   A proposal names the VIEW of its parent and not the parent's digest.
\*   Which block the parent is, the node reads from the notarization in
\*   that view and hands to the application, and the application must check
\*   the link (GuardLink). Nothing in the engine does.
\*   A node does not get its history inside each proposal; it must hold the
\*   notarization and the nullifications itself, and fetches what it lacks.
\*   After a notarization the application is asked to certify the proposal
\*   before the node moves on, builds on it or votes to finalize it. In most
\*   configurations the answer is always yes. That is sound for everything
\*   checked about votes: a refusal only takes steps away from honest seats
\*   (finalizing, building, moving on) and adds none, since a seat may give
\*   up on its current view anyway, so every run with refusals is, vote for
\*   vote, a run without them. Green_AppRefuses checks it with each node's
\*   application answering yes or no. What refusals do to progress is not
\*   modelled.
\*   A seat that voted to finalize a view never nullifies it, and a seat that
\*   nullified a view never votes to finalize it. Both are rules.
\*   A node refuses a proposal whose parent is below the last finalization
\*   it holds. It does not apply that to a finalize vote.
\*   A finalize vote does not need the seat's own notarize vote, and it may
\*   be cast for a view the node has already left.
\*   A node keeps the first finalization per view and does not compare
\*   finalizations across views.
\*   After a crash journaled votes are not sent again, except a nullify
\*   vote, and that one only while its view is still the seat's current view.
\*   A node that has seen two proposals from one leader in a view votes to
\*   finalize neither. Here it may finalize one as long as it did not
\*   notarize the other: more runs than the implementation has, so what is
\*   safe here is safe there.
\*
\* Where the implementation counts seats and this model counts weight. The
\* implementation counts signers. This model is of the engine with every
\* count replaced by a sum of weights: certificates, tallies, the bound
\* 2 * Quorum - Total.
\*
\* One place where counting seats is an argument and not only a number.
\* The implementation lets a node's application certify a proposal without
\* that node having certified the parent. Its reason: seats other than the
\* proposer vote for a proposal only when they hold its parent as certified,
\* so a notarization holds the vote of an honest seat, not the proposer,
\* that checked the parent; "this assumes a committee of at least two
\* participants". What is modelled of this, and what is not:
\*   Modelled: an application may certify a proposal whatever it said about
\*   the parent, even after refusing it (Red_ReachesCertifiedOnRefusedParent).
\*   Modelled: the reason itself, as INV_ParentCheckedByAnother. It holds
\*   with equal seats (Green_AppRefuses). With weights 3 and 1 it is false:
\*   the heavy seat's vote alone is the notarization, and the light seat
\*   certifies a block whose parent no seat but the proposer has certified
\*   (Red_HeavyProposerVouchesAlone). The count of participants is the wrong
\*   test once seats have weight; "no seat weighs a quorum" is the right one.
\*   Checked: in that same committee no safety property here breaks
\*   (Green_Weights31AppRefuses). The heavy seat votes to finalize only
\*   what its own application certified, and nothing is final without it.
\*   So the false reason is a block certified at the light node too early,
\*   and is not, within these sizes, two rival blocks final.
\*   NOT modelled: the leader's early vote for its own proposal, cast
\*   before its own application has certified the parent. Here every seat,
\*   the leader too, votes only on a parent its application certified. So
\*   the stronger case, a light node certifying a block whose parent is
\*   certified NOWHERE, cannot happen here and nothing is claimed about it.
\*   Red_ReachesHeavyDecidesAlone is one view and shows only that a seat
\*   weighing a quorum notarizes and finalizes alone.
\*
\* What the engine hands over to whoever uses it. Stated here because the
\* EpochLog model builds on it.
\*   A finalization is a certificate for one proposal: a view, the view of
\*   the parent, and the digest of one block. It carries no block and not
\*   the digest of the parent. Which block the parent is comes from the
\*   blocks themselves, by the link.
\*   A block can be final and never have a finalization of its own: it is
\*   final because a later block that links back to it has one
\*   (Red_ReachesLostFinalizeCovered), and it can be two links down from
\*   that block (Red_ReachesCoveredTwoDown). Nothing ever makes the missing
\*   finalization appear.
\*   What always exists for such a block: it was notarized in some view
\*   (INV_CoveredWasNotarized), and each final proposal's parent view holds
\*   a notarized proposal carrying the block it links to
\*   (INV_ParentNotarized). So from any finalization a node can walk back,
\*   link by link, over blocks the engine certified. That a covered block
\*   is an ancestor by link of a block with its own finalization is what
\*   "final" means here, by definition, and is not a checked property.
\*   Finalizations reach a node in any order, and a node keeps the first it
\*   gets for a view. Here every finalization that is out can be seen by
\*   every node at any later time, which is what PROP_FinalReachesNodes
\*   rests on. The implementation is weaker: it does not take a certificate
\*   for a view outside the range it still keeps, and when its inbox is
\*   full it keeps only the newest finalization. So a node may never be
\*   handed a given finalization, and whoever uses the engine must not
\*   count on getting one per block, nor on getting them in order. Both
\*   facts were read in the source and are not modelled.
\*
\* What this does not cover. Leaders that keep their place for several
\* views (terms longer than one view, the same-term vote rule, optimistic
\* validation, pipelined handoff): every term here is one view. Skipping a
\* view early because its leader has been idle. Fetching missing
\* certificates: any certificate that can be made up can be seen. Dropping
\* old votes. Threshold and aggregate signatures and the random beacon:
\* signatures here are one per seat. More than one epoch and changing the
\* committee: the EpochLog model owns that; a vote for another epoch is a
\* vote in another domain and counts for nothing here. The checkpoint
\* signature a seat makes after a finalization: the EpochLog model owns
\* that too; this model supplies the two findings above. A forged signer
\* field: such a vote fails its signature check and never gets this far.
\* The number of views is bounded, so "eventually" is checked inside that
\* bound.
\*
\* The liars, and how the search is kept small. Every honest step is allowed
\* by certificates being there and never by their absence, and no step is
\* forced. So for the properties that only get worse with more votes, the
\* worst liar is one whose every vote exists from the start: seats in
\* Presigned. That reduction would hide accountability, which asks about
\* evidence that is NOT there, so other liars sign vote by vote. Evidence
\* against a seat is read from that seat's own votes only, so "fewer than
\* k seats convicted" says: all liars but fewer than k have signed nothing
\* that convicts them. A seat in Clean is such a liar at its worst: from
\* the start it has signed, in every view, one notarize vote and one of
\* nullify or one finalize vote, which is the most a seat can sign with no
\* evidence against it; every such choice is tried. So "agreement holds
\* with fewer than k liars unrestricted and the rest clean" says the same as
\* "a fork convicts at least k seats", and is checked that way where the
\* direct statement is too large to search. LiarMay is the set of votes
\* liars may sign at all; a configuration that narrows it says what it
\* leaves out.
\*
\* Where each decision comes from. The owner is proofs/lean/ProtocolStatement.lean.
\* A view has two places for a seat to speak. In the first it says which
\* proposal it accepts (notarize). In the second it says how the view ends
\* for it: "nothing" (nullify) or one proposal (finalize). Read each place as
\* a slot and each thing said as a claim, and a vote is Lean's Vote and
\* voteStatement: author the seat, domain the epoch, the view and the place,
\* the one fixed position, payload the claim. Then
\*   Notarized, Nullified, Finalized   certified, by weight
\*   ConflictingNotarize               IsFork, double_vote_is_fork, first place
\*   ConflictingFinalize               IsFork, double_vote_is_fork, second place
\*   NullifyFinalize                   IsFork, double_vote_is_fork, second place,
\*                                     the claims "nothing" and a proposal
\*   INV_NotBoth, INV_OneFinalization  one_winner, second place
\*   INV_OneNotarization               one_winner, first place
\*   two certificates in one place convict           two_certificates_convict
\*   INV_HonestNeverFaulty             honest_author_is_never_forked, with the
\*                                     journal as the record of what was said
\* With the domain cut any other way (one domain per kind of vote) a nullify
\* and a finalize are in different domains and are no fork (Lean
\* other_domain_is_no_fork), and Lean would need a second kind of evidence.
\* Nothing in Lean speaks of views, parents, links or chains; the rules that
\* tie views together are owned here until a Lean owner exists.
\*
\* How this maps onto DefraDB. The engine runs among the seats of one
\* committee for one epoch. Votes are passing messages. A finalization is
\* what the engine hands a seat; the seat then signs a checkpoint for the
\* block, and the checkpoint certificate, not the finalization, is what the
\* database judges (the EpochLog model). A view is not a place in the log:
\* nullified views leave gaps, so the place in the log is the block's depth
\* in its chain. The three kinds of evidence are fork proofs as above. A
\* vote kept as evidence is a signed statement checked by
\* verify_block_signature in crates/database/db/src/block/verify.rs. Nothing
\* in DefraDB runs the engine, stores a finalization or stores evidence
\* yet; this model is ahead of it.
EXTENDS Naturals, FiniteSets   \* numbers and set sizes

CONSTANTS   \* what a configuration fixes
  Seats,                         \* how many seats the committee has; they are numbered 0 .. Seats - 1
  Weight,                        \* the weight of each seat, as a table from seat to a number of at least 1
  QuorumRule,                    \* GREEN "two-thirds": the quorum is the smallest weight above two thirds of the total; Red_LowQuorum "majority"
  Liars,                         \* the seats whose holders lie
  Presigned,                     \* liars whose every allowed vote exists from the start
  Clean,                         \* liars that sign, from the start, as much as leaves no evidence against themselves
  LiarMay,                       \* the votes liars may sign at all, as pairs of a seat and a ballot
  Returning,                     \* honest seats that may crash and come back
  Offline,                       \* honest seats that are down from the start and never come back
  BlockParent,                   \* the blocks a proposal can carry, as a table from each block to the block it links to
  MaxView,                       \* the last view; views are 1 .. MaxView
  Leader,                        \* the leader of each view, as a table from view to seat
  Observe,                       \* whether nodes record the finalizations they see; FALSE where only the votes are checked
  Certify,                       \* "yes": the application certifies every notarized proposal; "any": each node's application answers yes or no
  Settling,                      \* when the network settles: "never" (only safety is checked), "later" (at any moment) or "start"
  GuardOneNotarize,              \* GREEN TRUE; Red_NotarizeTwice FALSE: a seat notarizes twice in a view
  GuardNoFinalizeAfterNullify,   \* GREEN TRUE; Red_FinalizeAfterNullify FALSE: a seat finalizes a view it gave up on
  GuardNoNullifyAfterFinalize,   \* GREEN TRUE; Red_NullifyAfterFinalize FALSE: a seat gives up on a view it finalized
  GuardParent,                   \* GREEN TRUE; Red_ParentNotNotarized FALSE: a proposal is accepted on a parent view with nothing notarized
  GuardLink,                     \* GREEN TRUE; Red_LinkUnchecked FALSE: the application does not check that a block links to the parent view's block
  GuardSkips,                    \* GREEN TRUE; Red_SkippedNotNullified FALSE: a proposal is accepted that skips a view not nullified
  DurableFirst                   \* GREEN TRUE; Red_VoteBeforeDurable FALSE: a vote leaves before it is in the journal

SeatSet == 0..(Seats - 1)        \* the seats, as in Lean's List.range seats
Honest == SeatSet \ Liars        \* the seats whose holders follow the rules; each is also a node
Steady == Honest \ (Returning \cup Offline)   \* honest seats that are up from start to end
Views == 1..MaxView              \* the views that are voted in
Blocks == DOMAIN BlockParent     \* the blocks; a block is known by its digest, and that is all a proposal carries of it
Root == "root"                   \* what the first block of the epoch links to; everybody agrees on it
None == "none"                   \* stands for "no block": what a nullify vote carries

ASSUME Seats \in Nat /\ Seats >= 1                               \* there is a committee
ASSUME DOMAIN Weight = SeatSet                                   \* every seat has a weight
ASSUME \A s \in SeatSet : Weight[s] \in Nat /\ Weight[s] >= 1    \* and it is at least 1
ASSUME QuorumRule \in {"two-thirds", "majority"}                 \* one of the two
ASSUME MaxView \in Nat /\ MaxView >= 1                           \* there is at least one view
ASSUME Liars \subseteq SeatSet                                   \* liars hold seats
ASSUME Presigned \subseteq Liars /\ Clean \subseteq Liars        \* both kinds are liars
ASSUME Presigned \cap Clean = {}                                 \* signing everything is not clean
ASSUME Returning \subseteq Honest /\ Offline \subseteq Honest    \* only honest seats are modelled as down
ASSUME Returning \cap Offline = {}                               \* a seat comes back or it does not
ASSUME Root \notin Blocks /\ None \notin Blocks                  \* neither stand-in is a block
ASSUME \A x \in Blocks : BlockParent[x] \in Blocks \cup {Root}   \* a block links to a block or to the root
ASSUME \A v \in Views : Leader[v] \in SeatSet                    \* every view has a seat as leader
ASSUME Observe \in BOOLEAN                                       \* nodes record what they see or they do not
ASSUME Certify \in {"yes", "any"}                                \* one of the two
ASSUME Settling \in {"never", "later", "start"}                  \* one of the three
ASSUME GuardOneNotarize \in BOOLEAN                              \* each guard is on or off
ASSUME GuardNoFinalizeAfterNullify \in BOOLEAN                   \* each guard is on or off
ASSUME GuardNoNullifyAfterFinalize \in BOOLEAN                   \* each guard is on or off
ASSUME GuardParent \in BOOLEAN /\ GuardSkips \in BOOLEAN         \* each guard is on or off
ASSUME GuardLink \in BOOLEAN /\ DurableFirst \in BOOLEAN         \* each guard is on or off

\* The weight of a set of seats: the weights of its seats added up.
RECURSIVE SumW(_)   \* defined by taking one seat out at a time
SumW(X) ==   \* the sum over the seats of X
  IF X = {} THEN 0                                               \* no seats weigh nothing
  ELSE LET s == CHOOSE s \in X : TRUE                            \* take any one seat
       IN Weight[s] + SumW(X \ {s})                              \* its weight and the weight of the rest

\* The same, worked out once for every set of seats.
WeightOf == [X \in SUBSET SeatSet |-> SumW(X)]

\* The weight of the whole committee.
Total == WeightOf[SeatSet]

\* The quorum: the weight a certificate needs. It is worked out from the
\* total by one formula for every committee, never chosen: the smallest
\* weight strictly above two thirds of the total. Lean: the committee's
\* quorum. The other rule, a bare majority, is the guard turned off.
Quorum ==   \* a number of weight
  IF QuorumRule = "two-thirds" THEN (2 * Total) \div 3 + 1       \* the rule
  ELSE Total \div 2 + 1                                          \* the guard off: too low to bear a liar

\* The sets of seats that weigh a quorum together, worked out once.
QuorumSets == {X \in SUBSET SeatSet : Quorum <= WeightOf[X]}

\* The blocks a block links back to, all the way to the root. A block names
\* its parent by digest, so this is fixed by the block itself.
Ancestors[x \in Blocks] ==   \* worked out down the links
  IF BlockParent[x] = Root THEN {}                               \* the first block has none
  ELSE {BlockParent[x]} \cup Ancestors[BlockParent[x]]           \* its parent and its parent's

\* Whether two blocks are on one chain: the same block, or one links back to
\* the other. Two blocks that are not are rivals, such as two different
\* blocks with the same parent.
Comparable(x, y) == x = y \/ x \in Ancestors[y] \/ y \in Ancestors[x]

\* A proposal as it is signed: its view, the VIEW of its parent, and the
\* digest of its block. The parent's view is below its own. The parent's
\* digest is not in it; the block carries that.
Proposals ==   \* every proposal there can be
  {P \in [view : Views, parent : 0..(MaxView - 1), payload : Blocks] :   \* a view, a parent view and a block
     P.parent < P.view}                                                  \* with the parent earlier

\* A ballot is what a vote says, without who says it. All three kinds have
\* the same four fields: a nullify ballot names no proposal, so its parent
\* is 0 and its payload "none". A vote is a ballot and the seat that signed it.
NotarizeB(P) ==   \* "I accept proposal P"
  [kind |-> "notarize", view |-> P.view, parent |-> P.parent, payload |-> P.payload]   \* the ballot
\* "I give up on view v."
NullifyB(v) == [kind |-> "nullify", view |-> v, parent |-> 0, payload |-> None]
\* "Proposal P is final."
FinalizeB(P) ==   \* the finalize ballot
  [kind |-> "finalize", view |-> P.view, parent |-> P.parent, payload |-> P.payload]   \* the ballot

\* The proposal a notarize or finalize ballot names.
ProposalOf(b) == [view |-> b.view, parent |-> b.parent, payload |-> b.payload]

\* Every ballot there can be.
Ballots ==   \* three kinds
  {NotarizeB(P) : P \in Proposals}                \* a notarize ballot for any proposal
    \cup {FinalizeB(P) : P \in Proposals}         \* a finalize ballot for any proposal
    \cup {NullifyB(v) : v \in Views}              \* a nullify ballot for any view

\* The proposals of each view, worked out once. View 0, the start, has none.
ProposalsAt == [v \in 0..MaxView |-> {P \in Proposals : P.view = v}]

ASSUME LiarMay \subseteq Liars \X Ballots   \* liars are allowed only votes of their own

\* The most a seat can sign in view v with no two of its votes being
\* evidence against it: one notarize ballot, and one way for the view to
\* end, which is the nullify ballot or one finalize ballot. The proposal it
\* notarizes and the one it finalizes need not be the same.
CleanPairsAt ==   \* for each view, the pairs of a notarize ballot and an ending
  [v \in Views |->                                               \* in view v
     {NotarizeB(P) : P \in ProposalsAt[v]}                       \* any one notarize ballot
       \X ({NullifyB(v)} \cup {FinalizeB(P) : P \in ProposalsAt[v]})]   \* with nullify or any one finalize ballot

\* Every way a clean liar can fill all the views: a pair for each view.
CleanPlans ==   \* tables from view to pair
  {plan \in [Views -> UNION {CleanPairsAt[v] : v \in Views}] :  \* a pair for each view,
     \A v \in Views : plan[v] \in CleanPairsAt[v]}                \* each one a pair of that view

\* signed[b]:   the seats whose vote with ballot b is out: sent by an honest
\*              seat or signed by a liar. All the votes there are.
\* mem[n]:      the ballots honest seat n knows it has cast; what its rules read.
\* disk[n]:     the ballots in the journal of honest seat n; survives a crash.
\* up[n]:       whether honest seat n is running.
\* final[n]:    the proposals node n holds a finalization for. It only grows.
\* okd[n]:      the notarized proposals the application at node n certified.
\* refused[n]:  the notarized proposals the application at node n refused.
\* settled:     whether the network has settled.
VARIABLES signed, mem, disk, up, final, okd, refused, settled   \* the state, as described above
vars == <<signed, mem, disk, up, final, okd, refused, settled>>   \* all of the state

TypeOK ==   \* every variable has the shape described above
  /\ signed \in [Ballots -> SUBSET SeatSet]                      \* each ballot has a set of seats
  /\ mem \in [Honest -> SUBSET Ballots]                          \* a seat remembers ballots
  /\ disk \in [Honest -> SUBSET Ballots]                         \* a journal holds ballots
  /\ up \in [Honest -> BOOLEAN]                                  \* running or not
  /\ final \in [Honest -> SUBSET Proposals]                      \* a node holds finalizations of proposals
  /\ okd \in [Honest -> SUBSET Proposals]                        \* an application certified proposals
  /\ refused \in [Honest -> SUBSET Proposals]                    \* an application refused proposals
  /\ settled \in BOOLEAN                                         \* settled or not

\* Whether the votes S hold a certificate for ballot b: the seats that
\* signed it weigh a quorum together. Seats are counted by weight, never by
\* number. Lean: certified.
Certified(S, b) == S[b] \in QuorumSets

\* A notarization of proposal P. Lean: certified, in the first place.
Notarized(S, P) == Certified(S, NotarizeB(P))

\* A nullification of view v. Lean: certified, in the second place, for the
\* claim "nothing".
Nullified(S, v) == Certified(S, NullifyB(v))

\* A finalization of proposal P. Lean: certified, in the second place, for
\* the claim P.
Finalized(S, P) == Certified(S, FinalizeB(P))

\* The proposals the votes S notarize.
NotarizedSet(S) == {P \in Proposals : Notarized(S, P)}

\* The proposals the votes S finalize.
FinalizedSet(S) == {P \in Proposals : Finalized(S, P)}

\* Whether view v has any certificate in the votes S: a notarization, a
\* nullification or a finalization. View 0, the start, needs none.
Closed(S, v) ==   \* the start, or one of three
  IF v = 0 THEN TRUE                                             \* the start is behind everybody
  ELSE \/ Nullified(S, v)                                        \* the view is nullified,
       \/ \E P \in ProposalsAt[v] : Notarized(S, P) \/ Finalized(S, P)   \* or a proposal in it is notarized or finalized

\* The first kind of evidence against seat s in the votes S: two notarize
\* votes in one view for different proposals. Lean: IsFork in the first place.
ConflictingNotarize(S, s) ==   \* some pair of proposals
  \E P \in Proposals :                                           \* a proposal
    /\ s \in S[NotarizeB(P)]                                     \* that s voted to notarize,
    /\ \E Q \in ProposalsAt[P.view] :                            \* and another of the same view
         Q # P /\ s \in S[NotarizeB(Q)]                          \* that s voted to notarize too

\* The second kind: two finalize votes in one view for different proposals.
\* Lean: IsFork in the second place.
ConflictingFinalize(S, s) ==   \* some pair of proposals
  \E P \in Proposals :                                           \* a proposal
    /\ s \in S[FinalizeB(P)]                                     \* that s voted to finalize,
    /\ \E Q \in ProposalsAt[P.view] :                            \* and another of the same view
         Q # P /\ s \in S[FinalizeB(Q)]                          \* that s voted to finalize too

\* The third kind: a nullify vote and a finalize vote in one view. Lean:
\* IsFork in the second place, between "nothing" and a proposal.
NullifyFinalize(S, s) ==   \* some proposal
  \E P \in Proposals :                                           \* a proposal
    s \in S[NullifyB(P.view)] /\ s \in S[FinalizeB(P)]           \* s gave up on its view and finalized it

\* Whether the votes S hold any evidence against seat s.
Faulty(S, s) == ConflictingNotarize(S, s) \/ ConflictingFinalize(S, s) \/ NullifyFinalize(S, s)

\* The seats the votes S hold evidence against.
Convicted(S) == {s \in SeatSet : Faulty(S, s)}

\* What a finalization makes final: its block, and the blocks that block
\* links back to. Nothing else: a different block notarized in the parent
\* view is not made final by it.
FinalBlocks(S) ==   \* every block made final by the votes S
  UNION {{P.payload} \cup Ancestors[P.payload] : P \in FinalizedSet(S)}   \* each finalized block and its ancestors

\* The proposals that carried those blocks. Start from the proposals F and
\* add, k times over, each notarized proposal (one of N) that sits in the
\* parent view of a proposal already in AND carries the block that proposal's
\* block links to. Parents are in earlier views, so MaxView times is enough.
RECURSIVE WithAncestors(_, _, _)   \* defined by counting k down
WithAncestors(F, N, k) ==   \* F and its ancestors among N, k levels down
  IF k = 0 THEN F                                                \* no levels left: done
  ELSE WithAncestors(                                            \* otherwise go one level down, with
         F \cup {Q \in N : \E P \in F :                          \* every notarized proposal that, for one already in,
                   Q.view = P.parent /\ Q.payload = BlockParent[P.payload]},   \* is in its parent view with its parent block
         N, k - 1)                                               \* against the same notarized proposals

\* The finalized proposals and the notarized proposals their blocks build on.
FinalProposals(S) == WithAncestors(FinalizedSet(S), NotarizedSet(S), MaxView)

\* The highest view node n holds a finalization for, or 0.
LastFinal(n) ==   \* read from what the node holds
  LET seen == {P.view : P \in final[n]}                          \* the views it holds a finalization for
  IN IF seen = {} THEN 0                                         \* none yet: the start
     ELSE CHOOSE v \in seen : \A w \in seen : w <= v             \* otherwise the highest

\* Whether honest seat n remembers giving up on view v.
GaveUp(n, v) == NullifyB(v) \in mem[n]

\* Whether honest seat n remembers a finalize vote in view v.
VotedFinal(n, v) == \E P \in ProposalsAt[v] : FinalizeB(P) \in mem[n]

\* The proposals of view v that honest seat n remembers notarizing.
MyNotarized(n, v) == {P \in ProposalsAt[v] : NotarizeB(P) \in mem[n]}

\* Whether the application at node n has certified proposal P. Where the
\* application certifies everything this asks nothing.
AppOK(n, P) == IF Certify = "yes" THEN TRUE ELSE P \in okd[n]

\* Whether node n may build on proposal P or move on because of it: P is
\* notarized and its own application certified it, or P is finalized, which
\* overrides what its application said.
Usable(n, P) ==   \* one of two
  \/ Notarized(signed, P) /\ AppOK(n, P)                         \* notarized, and certified here
  \/ Finalized(signed, P)                                        \* or finalized

\* Whether view v can be the current view of honest seat n. A seat's current
\* view is not written down. It has entered v if the view before is the
\* start, is nullified, or holds a proposal it can move on from; a seat that
\* fell behind catches up the same way. It has not left v for good as long
\* as it holds no finalization at v or later and has cast no notarize or
\* nullify vote in a later view. A seat that could move on and has not
\* looked yet is still in v.
MayBeIn(n, v) ==   \* every line is one condition
  /\ IF v = 1 THEN TRUE                                          \* the first view follows the start;
     ELSE \/ Nullified(signed, v - 1)                            \* otherwise the view before is nullified,
          \/ \E P \in ProposalsAt[v - 1] : Usable(n, P)          \* or holds a proposal it can move on from
  /\ v > LastFinal(n)                                            \* nothing it holds a finalization for is at v or later
  /\ \A b \in mem[n] : b.kind # "finalize" => b.view <= v        \* it never goes back to an earlier view

\* A view that can be relied on once the network has settled: its leader is
\* an honest seat that is up throughout, no honest seat has given up on it,
\* no vote of it was lost in a crash, and no application refused a proposal
\* of it.
GoodView(v) ==   \* used only to say when timers fire after the network settles
  /\ Leader[v] \in Steady                                        \* an honest leader that is up throughout
  /\ \A h \in Honest : h \notin signed[NullifyB(v)] /\ NullifyB(v) \notin disk[h]   \* nobody honest has given up on it
  /\ \A h \in Honest : \A b \in disk[h] : b.view = v => h \in signed[b]   \* every journaled vote of it is out
  /\ \A h \in Honest : \A P \in ProposalsAt[v] : P \notin refused[h]   \* no application refused a proposal of it

\* The rule for a notarize vote of honest seat n for proposal P.
MayNotarize(n, P) ==   \* every line is one condition
  /\ GuardOneNotarize => MyNotarized(n, P.view) = {}             \* the guard: one notarize vote per view
  /\ ~GaveUp(n, P.view)                                          \* never after giving up on the view
  /\ P.parent >= LastFinal(n)                                    \* the parent is not below the last finalization it holds
  /\ IF P.parent = 0                                             \* the parent is the start:
     THEN GuardLink => BlockParent[P.payload] = Root             \* the guard: the block links to the root
     ELSE \E Q \in ProposalsAt[P.parent] :                       \* otherwise some proposal of the parent view
            /\ GuardParent => Usable(n, Q)                       \* the guard: that the seat may build on,
            /\ GuardLink => Q.payload = BlockParent[P.payload]   \* the guard: and whose block this block links to
  /\ GuardSkips =>                                               \* the guard: nothing skipped was left open
       \A u \in (P.parent + 1)..(P.view - 1) : Nullified(signed, u)   \* each skipped view is nullified
  /\ Leader[P.view] = n \/ Leader[P.view] \in signed[NotarizeB(P)]   \* its own proposal as leader, or the leader's
  /\ MayBeIn(n, P.view)                                          \* and it votes in its current view only

\* The rule for a nullify vote of honest seat n for view v: its timer fires.
MayNullify(n, v) ==   \* every line is one condition
  /\ MayBeIn(n, v)                                               \* it gives up on its current view only
  /\ GuardNoNullifyAfterFinalize => ~VotedFinal(n, v)            \* the guard: not after a finalize vote in it
  /\ settled => ~GoodView(v)                                     \* after settling, timers spare a good view

\* The rule for a finalize vote of honest seat n for proposal P. The view
\* need not be its current one, and the seat's own notarize vote is not
\* needed. Nothing here compares P with a finalization the seat already
\* holds in an earlier view.
MayFinalize(n, P) ==   \* every line is one condition
  /\ Notarized(signed, P)                                        \* the proposal is notarized
  /\ AppOK(n, P)                                                 \* and its application certified it
  /\ P.view > LastFinal(n)                                       \* the view is above the last finalization it holds
  /\ GuardNoFinalizeAfterNullify => ~GaveUp(n, P.view)           \* the guard: not after giving up on the view
  /\ ~VotedFinal(n, P.view)                                      \* one finalize vote per view
  /\ MyNotarized(n, P.view) \subseteq {P}                        \* it notarized nothing else in that view

\* The rule for any ballot b of honest seat n, by the kind of vote.
MayCast(n, b) ==   \* pick the rule
  CASE b.kind = "notarize" -> MayNotarize(n, ProposalOf(b))      \* a notarize vote
    [] b.kind = "nullify" -> MayNullify(n, b.view)               \* a nullify vote
    [] b.kind = "finalize" -> MayFinalize(n, ProposalOf(b))      \* a finalize vote

Init ==   \* the start
  /\ \E plans \in [Clean -> CleanPlans] :                         \* each clean liar picks one plan
       signed = [b \in Ballots |->                               \* and the votes that are out are,
         {l \in Presigned : <<l, b>> \in LiarMay}                \* all that presigned liars may sign,
           \cup {l \in Clean : <<l, b>> \in LiarMay /\ \E v \in Views : b \in {plans[l][v][1], plans[l][v][2]}}]   \* and each clean liar's plan
  /\ mem = [n \in Honest |-> {}]                                 \* no honest seat has voted
  /\ disk = [n \in Honest |-> {}]                                \* every journal is empty
  /\ up = [n \in Honest |-> n \notin Offline]                    \* everyone is running but the offline seats
  /\ final = [n \in Honest |-> {}]                               \* nobody holds a finalization
  /\ okd = [n \in Honest |-> {}]                                 \* no application has answered
  /\ refused = [n \in Honest |-> {}]                             \* no application has answered
  /\ settled = (Settling = "start")                              \* the network has not settled, unless it starts settled

\* Honest seat n casts a vote with ballot b: it writes the vote to its
\* journal and sends it, in that order, as one step. With DurableFirst off
\* the vote is sent and only remembered.
Vote(n, b) ==
  /\ up[n]                                                       \* it is running
  /\ b \notin mem[n]                                             \* it has not cast this vote
  /\ MayCast(n, b)                                               \* its rules allow the vote
  /\ mem' = [mem EXCEPT ![n] = @ \cup {b}]                       \* it remembers the vote
  /\ disk' = IF DurableFirst THEN [disk EXCEPT ![n] = @ \cup {b}] ELSE disk   \* the guard: journal first
  /\ signed' = [signed EXCEPT ![b] = @ \cup {n}]                 \* the vote is out
  /\ UNCHANGED <<up, final, okd, refused, settled>>              \* nothing else changes

\* A returning seat crashes between writing a vote to its journal and
\* sending it: the vote is in the journal and not out. Seats crash only
\* before the network settles.
CrashMidVote(n, b) ==
  /\ n \in Returning /\ DurableFirst /\ ~settled                 \* a seat that crashes, journal first, not yet settled
  /\ up[n]                                                       \* it is running
  /\ b \notin mem[n]                                             \* it has not cast this vote
  /\ MayCast(n, b)                                               \* its rules allow the vote
  /\ disk' = [disk EXCEPT ![n] = @ \cup {b}]                     \* the vote reaches the journal
  /\ mem' = [mem EXCEPT ![n] = disk[n] \cup {b}]                 \* what it will know is what the journal holds
  /\ up' = [up EXCEPT ![n] = FALSE]                              \* it stops before sending
  /\ UNCHANGED <<signed, final, okd, refused, settled>>          \* nothing else changes

\* A returning seat crashes. It loses what it only remembered; the journal
\* stays. Certificates it acted on and its application's answers are in the
\* journal too, so those are kept.
Crash(n) ==
  /\ n \in Returning /\ ~settled                                 \* a seat that crashes, not yet settled
  /\ up[n]                                                       \* it is running
  /\ up' = [up EXCEPT ![n] = FALSE]                              \* it stops
  /\ mem' = [mem EXCEPT ![n] = disk[n]]                          \* what it will know is what the journal holds
  /\ UNCHANGED <<signed, disk, final, okd, refused, settled>>    \* nothing else changes

\* The seat comes back and reads its journal. It sends nothing: it takes
\* every journaled vote as cast. A notarize or finalize vote that was
\* journaled and not sent is never sent.
Recover(n) ==
  /\ n \in Returning /\ ~up[n]                                   \* a seat that comes back, and is down
  /\ up' = [up EXCEPT ![n] = TRUE]                               \* it runs again
  /\ UNCHANGED <<signed, mem, disk, final, okd, refused, settled>>   \* nothing else changes, and nothing is sent

\* The one vote a seat does send again: its nullify vote, each time its
\* timer fires again, and only while that view is still its current view.
\* Once it has moved on, a nullify vote that never went out stays lost.
RetryNullify(n, v) ==
  /\ up[n]                                                       \* it is running
  /\ MayBeIn(n, v)                                               \* the view is still its current view
  /\ NullifyB(v) \in mem[n]                                      \* it has given up on the view
  /\ n \notin signed[NullifyB(v)]                                \* and that vote is not out
  /\ signed' = [signed EXCEPT ![NullifyB(v)] = @ \cup {n}]       \* now it is
  /\ UNCHANGED <<mem, disk, up, final, okd, refused, settled>>   \* nothing else changes

\* Node n receives a finalization of proposal P and holds it. It checks the
\* certificate. It keeps the first one it gets for a view. It does NOT
\* check that P's block links back to the blocks of the finalizations it
\* already holds.
SeeFinal(n, P) ==
  /\ Observe /\ up[n]                                            \* nodes record what they see, and it is running
  /\ \A Q \in final[n] : Q.view # P.view                         \* it holds no finalization for this view yet
  /\ Finalized(signed, P)                                        \* the votes that are out finalize P
  /\ final' = [final EXCEPT ![n] = @ \cup {P}]                   \* now it holds one
  /\ UNCHANGED <<signed, mem, disk, up, okd, refused, settled>>  \* nothing else changes

\* The application at node n answers whether it certifies notarized
\* proposal P. It answers once, yes or no, and each node's application
\* answers for itself.
AppAnswers(n, P, yes) ==
  /\ Certify = "any" /\ up[n]                                    \* applications may refuse, and the node is running
  /\ Notarized(signed, P)                                        \* the proposal is notarized
  /\ P \notin okd[n] \cup refused[n]                             \* and not answered yet
  /\ okd' = IF yes THEN [okd EXCEPT ![n] = @ \cup {P}] ELSE okd  \* yes: certified here
  /\ refused' = IF yes THEN refused ELSE [refused EXCEPT ![n] = @ \cup {P}]   \* no: refused here
  /\ UNCHANGED <<signed, mem, disk, up, final, settled>>         \* nothing else changes

\* A liar that is neither presigned nor clean signs one of the votes it
\* may. Any node may then count the vote or not, which is how a liar shows
\* different votes to different nodes.
Lie(l, b) ==
  /\ l \notin Presigned \cup Clean                                \* those two kinds signed at the start
  /\ l \notin signed[b]                                          \* not signed yet
  /\ signed' = [signed EXCEPT ![b] = @ \cup {l}]                 \* the vote is out
  /\ UNCHANGED <<mem, disk, up, final, okd, refused, settled>>   \* nothing else changes

\* The network settles: from here on what is out arrives, seats that are up
\* stay up and returning seats that are down come back.
Settle ==
  /\ Settling = "later" /\ ~settled                              \* it can, and has not yet
  /\ settled' = TRUE                                             \* now it has, for good
  /\ UNCHANGED <<signed, mem, disk, up, final, okd, refused>>    \* nothing else changes

\* Everything honest seat n does that is relied on after the network settles.
NodeStep(n) ==   \* one of four
  \/ \E b \in Ballots : Vote(n, b)                               \* it casts a vote
  \/ \E v \in Views : RetryNullify(n, v)                         \* it sends a nullify vote again
  \/ \E P \in Proposals : SeeFinal(n, P)                         \* it receives a finalization
  \/ Recover(n)                                                  \* it comes back

Next ==   \* one step is one of these
  \/ \E n \in Honest : NodeStep(n)                               \* an honest seat votes, retries, receives or comes back
  \/ \E n \in Returning, b \in Ballots : CrashMidVote(n, b)      \* a seat crashes between journal and send
  \/ \E n \in Returning : Crash(n)                               \* a seat crashes
  \/ \E n \in Honest, P \in Proposals, yes \in BOOLEAN : AppAnswers(n, P, yes)   \* an application answers
  \/ \E pair \in LiarMay : Lie(pair[1], pair[2])                 \* a liar signs a vote
  \/ Settle                                                      \* the network settles

\* What is relied on to happen. Before the network settles, nothing. After
\* it settles: as long as some honest seat that is not offline can take a
\* step, one of them does. The steps are: come back if down, cast a vote
\* the rules allow, send a nullify vote that is not out, receive a
\* finalization that is out. Each can be taken only once, so this is enough
\* for every such seat to take every step that stays open to it, and it
\* asks for less than relying on each seat by itself. Liars, offline seats,
\* applications and the moment of settling are relied on for nothing.
Fairness == WF_vars(settled /\ \E n \in Honest \ Offline : NodeStep(n))

Spec == Init /\ [][Next]_vars /\ Fairness   \* start, then steps, with the reliance above

\* Agreement over certificates: any two blocks the votes that are out make
\* final are on one chain. Any node could hold these certificates, so this
\* covers every pair of nodes there could be, and every one node.
INV_Agreement ==   \* stated over every pair of finalized proposals
  \A P, Q \in FinalizedSet(signed) : Comparable(P.payload, Q.payload)   \* their blocks are on one chain

\* No honest node holds two finalizations whose blocks are rivals. This is
\* what a seat's checkpoint signature relies on: within the liar bound the
\* engine never hands it two finalized blocks that are not on one chain.
INV_NoConflictHeld ==   \* stated for each node by itself
  \A n \in Honest : \A P, Q \in final[n] : Comparable(P.payload, Q.payload)   \* what one node holds is on one chain

\* Agreement between nodes: what any two honest nodes hold is on one chain.
INV_NodesAgree ==   \* stated over what all the nodes hold together
  \A P, Q \in UNION {final[n] : n \in Honest} : Comparable(P.payload, Q.payload)   \* on one chain

\* A node holds a finalization only for what the votes that are out finalize.
INV_FinalIsCertified == \A n \in Honest : final[n] \subseteq FinalizedSet(signed)

\* No view is both finalized and nullified. Lean: one_winner in the second place.
INV_NotBoth == \A P \in FinalizedSet(signed) : ~Nullified(signed, P.view)

\* No two proposals are finalized in one view. Lean: one_winner in the second place.
INV_OneFinalization ==   \* stated over every pair
  \A P, Q \in FinalizedSet(signed) : P.view = Q.view => P = Q    \* same view means same proposal

\* No two proposals are notarized in one view. Lean: one_winner in the first place.
INV_OneNotarization ==   \* stated over every pair
  \A P, Q \in NotarizedSet(signed) : P.view = Q.view => P = Q    \* same view means same proposal

\* Every final proposal builds on the start with a block that links to the
\* root, or on a view that holds a notarized proposal carrying the block its
\* own block links to. So the views and the links tell one story.
INV_ParentNotarized ==   \* stated over everything final
  \A P \in FinalProposals(signed) :                              \* any final proposal
    IF P.parent = 0 THEN BlockParent[P.payload] = Root           \* on the start: its block is a first block
    ELSE \E Q \in ProposalsAt[P.parent] :                        \* otherwise the parent view holds a proposal
           Notarized(signed, Q) /\ Q.payload = BlockParent[P.payload]   \* that is notarized and carries the parent block

\* Every final block was notarized in some view, also a block that is
\* final only because a later block links back to it and has no
\* finalization of its own. So whoever holds a finalization can walk the
\* links back and never meets a block the engine did not certify. (That a
\* covered block is an ancestor by link of a finalized block needs no
\* check: it is what "final" means here.)
INV_CoveredWasNotarized ==   \* stated over every final block
  \A x \in FinalBlocks(signed) :                                 \* any final block
    \E P \in NotarizedSet(signed) : P.payload = x                \* some notarized proposal carried it

\* Wherever a node's application certified a proposal that builds on an
\* earlier view, an honest seat other than that view's leader holds the
\* parent as certified or finalized. This is what the implementation relies
\* on when it lets a node certify a proposal without having certified the
\* parent itself: "some validator other than the proposer checked the
\* parent". TRUE while no seat weighs a quorum. FALSE where one does
\* (Red_HeavyProposerVouchesAlone). Says something only where applications
\* may refuse.
INV_ParentCheckedByAnother ==   \* stated over every certified proposal
  \A n \in Honest : \A P \in okd[n] :                            \* any proposal certified at any node
    \/ P.parent = 0                                              \* builds on the start,
    \/ \E h \in Honest \ {Leader[P.view]} :                      \* or some honest seat that is not its proposer
         \E Q \in ProposalsAt[P.parent] :                        \* holds a proposal of the parent view
           /\ Q.payload = BlockParent[P.payload]                 \* that carries the parent block
           /\ Q \in okd[h] \/ Finalized(signed, Q)               \* as certified, or it is finalized

\* Every view a final proposal skips is nullified.
INV_SkippedNullified ==   \* stated over everything final
  \A P \in FinalProposals(signed) :                              \* any final proposal
    \A u \in (P.parent + 1)..(P.view - 1) : Nullified(signed, u) \* each view it skips is nullified

\* No honest seat's votes are evidence against it, whatever else happens.
\* Lean: honest_author_is_never_forked.
INV_HonestNeverFaulty == \A h \in Honest : ~Faulty(signed, h)

\* An honest seat's vote that is out is in its journal.
INV_SentIsJournaled == \A n \in Honest : \A b \in Ballots : n \in signed[b] => b \in disk[n]

\* A journaled notarize or finalize vote that is not out never goes out: no
\* step sends it. A statement about steps. This is the implementation's
\* behaviour after a crash, kept here so that a change to it is noticed.
PROP_LostStaysLost ==   \* stated for every step
  [][\A n \in Honest : \A b \in disk[n] :                        \* in every step, for every journaled vote
       (b.kind # "nullify" /\ n \notin signed[b]) => n \notin signed'[b]]_vars   \* not out before means not out after

\* Accountability as asked for: whenever agreement is broken, the votes
\* that are out hold evidence, of the three kinds, against seats that weigh
\* at least 2 * Quorum - Total together, and every convicted seat is a liar.
\* It holds while the liars weigh less than a quorum and fails beyond that.
\* It counts evidence anywhere in the votes, not only evidence that belongs
\* to this fork; the configurations with clean liars do not have that slack.
INV_Accountable ==   \* stated over the votes that are out
  ~INV_Agreement =>                                              \* if agreement is broken
    /\ WeightOf[Convicted(signed)] + Total >= 2 * Quorum         \* the convicted seats weigh at least 2 * Quorum - Total
    /\ Convicted(signed) \subseteq Liars                         \* and each of them is a liar

\* What holds however many seats lie: two rival certificates in one place
\* of one view share seats that weigh at least 2 * Quorum - Total, and each
\* shared seat signed both, which is evidence against it. The rivals are
\* two notarizations in a view, two finalizations in a view, and a
\* finalization and a nullification of a view. Lean: two_certificates_convict.
INV_OnePlaceConvicts ==   \* stated over every pair of proposals
  \A P, Q \in Proposals :                                        \* any two proposals
    /\ (P.view = Q.view /\ P # Q /\ Notarized(signed, P) /\ Notarized(signed, Q)) =>   \* two notarizations in a view
         WeightOf[signed[NotarizeB(P)] \cap signed[NotarizeB(Q)]] + Total >= 2 * Quorum   \* share that much weight
    /\ (P.view = Q.view /\ P # Q /\ Finalized(signed, P) /\ Finalized(signed, Q)) =>   \* two finalizations in a view
         WeightOf[signed[FinalizeB(P)] \cap signed[FinalizeB(Q)]] + Total >= 2 * Quorum   \* share that much weight
    /\ (Finalized(signed, P) /\ Nullified(signed, P.view)) =>    \* a finalization and a nullification of its view
         WeightOf[signed[FinalizeB(P)] \cap signed[NullifyB(P.view)]] + Total >= 2 * Quorum   \* share that much weight

\* After the network settles no view stays open: a view whose honest seats
\* are split, whose leader says nothing, or that lost a notarize vote in a
\* crash, is nullified, and the next view can be entered. This is the unlock
\* the SlotCertificate model lacks.
PROP_Unlocks ==   \* a closed view stays closed, so all of them can be asked for at once
  settled ~> (\A v \in Views : Closed(signed, v))                \* settled leads to every view closed

\* After the network settles, a view that can be relied on ends with a
\* finalization of a proposal of that view or a later one.
PROP_GoodViewFinalizes ==   \* stated for each view
  \A v \in Views :                                               \* any view
    (settled /\ GoodView(v)) ~>                                  \* settled and good leads to
      (\E P \in Proposals : P.view >= v /\ Finalized(signed, P))   \* a finalization from that view on

\* After the network settles, a view with a finalization that is out is a
\* view every steady honest node holds a finalization for. Checked where
\* nodes record what they see.
PROP_FinalReachesNodes ==   \* stated for each view
  \A v \in Views :                                               \* any view
    (settled /\ \E P \in ProposalsAt[v] : Finalized(signed, P)) ~>   \* settled and finalized leads to
      (\A n \in Steady : \E Q \in final[n] : Q.view = v)          \* every steady node holding a finalization for it

\* After the network settles, a view that holds a notarized proposal and
\* that no honest seat has given up on gets a finalization, or some honest
\* seat gives up on it after all. TRUE where no vote is lost
\* (Green_Live_ThreeSeats). FALSE where every seat must sign and one
\* finalize vote was lost in a crash (Red_Limit_LostFinalizeStalls): the
\* view keeps its notarization and gets neither a finalization nor a
\* nullification.
PROP_NotarizedViewFinalizes ==   \* stated for each view
  \A v \in Views :                                               \* any view
    (/\ settled /\ \E P \in ProposalsAt[v] : Notarized(signed, P)   \* settled, and something in it notarized,
     /\ \A h \in Honest : NullifyB(v) \notin disk[h])            \* and nobody honest has given up on it
      ~> (\/ \E P \in ProposalsAt[v] : Finalized(signed, P)       \* leads to a finalization in it,
          \/ \E h \in Honest : NullifyB(v) \in disk[h])          \* or to somebody giving up

\* After the network settles, a nullify vote that is in the journal of a
\* seat that is not offline, for a view that is still the seat's current
\* view, is out: that one vote is retried, in that one case. No vote is
\* journaled without being sent once the network has settled, so all of
\* them can be asked for at once. Without the retry step this fails.
PROP_NullifyGoesOut ==   \* stated for all seats and views together
  settled ~> (\A n \in Honest \ Offline, v \in Views :           \* settled leads to: for any such seat and view,
                (NullifyB(v) \in disk[n] /\ MayBeIn(n, v))        \* a journaled nullify vote of its current view
                  => n \in signed[NullifyB(v)])                   \* is out

\* The same as PROP_Unlocks without waiting for the network to settle. It
\* is false, and the configurations that list it show limits: before the
\* network settles no seat need move, and where every seat must sign, one
\* seat that is offline stops every view.
PROP_UnlocksAlways == <>(\A v \in Views : Closed(signed, v))

\* "Once the network has settled something becomes final." False when
\* every leader lies and says nothing; the configuration that lists it
\* shows that limit.
PROP_SettledFinalizes == settled ~> (\E P \in Proposals : Finalized(signed, P))

\* "Once the network has settled, every vote in a journal goes out." False:
\* a notarize or finalize vote caught by a crash between journal and send
\* is never sent. The configuration that lists it shows that limit.
PROP_JournaledGoesOut ==   \* false on purpose
  settled ~> (\A n \in Honest \ Offline : \A b \in disk[n] : n \in signed[b])   \* settled leads to every journaled vote out

\* The statements below are false on purpose. Each says that something
\* never happens; a configuration that lists one is expected to fail, and
\* the failing run shows that the thing does happen, so the checks above are
\* not passing for lack of anything to check.

\* "No proposal is ever finalized."
NEVER_Finalization == FinalizedSet(signed) = {}

\* "No node ever holds a finalization."
NEVER_NodeFinal == \A n \in Honest : final[n] = {}

\* "Nothing finalized ever builds on another proposal." False: a proposal
\* whose block links to the block notarized in its parent view is finalized,
\* and that block is final with it.
NEVER_ChainOfTwo == \A P \in FinalizedSet(signed) : P.parent = 0

\* "No honest seat ever votes in a view that follows a nullified view with
\* nothing notarized in it."
NEVER_NullifiedAdvance ==   \* false on purpose
  \A n \in Honest, v \in Views :                                 \* any seat, any view
    ~ /\ \E b \in mem[n] : b.view > v                            \* it voted in a later view
      /\ Nullified(signed, v)                                    \* the view is nullified
      /\ \A P \in ProposalsAt[v] : ~Notarized(signed, P)         \* and nothing in it is notarized

\* "No proposal that skips a nullified view is ever finalized."
NEVER_FinalAfterNullified ==   \* false on purpose
  \A P \in FinalizedSet(signed) :                                \* anything finalized
    \A u \in (P.parent + 1)..(P.view - 1) : ~Nullified(signed, u)   \* skips no nullified view

\* "Two honest seats never notarize the two different proposals a lying
\* leader signed for one view."
NEVER_BothFacesSeen ==   \* false on purpose
  \A x, y \in Honest : \A P, Q \in Proposals :                   \* two honest seats, two proposals
    ~ /\ P.view = Q.view /\ P # Q                                \* of one view, and different
      /\ Leader[P.view] \in Liars                                \* whose leader lies
      /\ x \in signed[NotarizeB(P)] /\ y \in signed[NotarizeB(Q)]   \* one seat took each

\* "No seat is ever convicted."
NEVER_Convicted == Convicted(signed) = {}

\* "Agreement is never broken." True within the weights the quorum was
\* worked out for; false with more lying weight than that.
NEVER_Fork == INV_Agreement

\* "Whenever agreement is broken, the finalize votes alone convict enough
\* weight." False: a fork across views is proved by nullify votes.
NEVER_ForkNeedsNullify ==   \* false on purpose
  ~INV_Agreement =>                                              \* if agreement is broken
    WeightOf[{s \in SeatSet : ConflictingFinalize(signed, s)}] + Total >= 2 * Quorum   \* finalize votes convict enough

\* "An honest seat never votes to finalize two rival blocks." False, with
\* nobody convicted of anything and one of the two really finalized: a
\* finalize vote says "I saw a notarization", and the view it was cast in
\* can still be nullified by the others. So a seat's finalize vote cannot be
\* the promise to stay on one chain; only a finalization can carry that.
NEVER_HonestFinalizeVotesConflict ==   \* false on purpose
  \A n \in Honest : \A P, Q \in Proposals :                      \* an honest seat, two proposals
    ~ /\ n \in signed[FinalizeB(P)] /\ n \in signed[FinalizeB(Q)]   \* it voted to finalize both
      /\ ~Comparable(P.payload, Q.payload)                       \* their blocks are rivals
      /\ Finalized(signed, Q)                                    \* one of them is finalized
      /\ Convicted(signed) \cap Honest = {}                      \* and no honest seat is convicted

\* The same with nobody at all convicted, for the configuration with no liar.
NEVER_FinalizeVotesConflictNoFault ==   \* false on purpose
  \A n \in Honest : \A P, Q \in Proposals :                      \* an honest seat, two proposals
    ~ /\ n \in signed[FinalizeB(P)] /\ n \in signed[FinalizeB(Q)]   \* it voted to finalize both
      /\ ~Comparable(P.payload, Q.payload)                       \* their blocks are rivals
      /\ Finalized(signed, Q)                                    \* one of them is finalized
      /\ Convicted(signed) = {}                                  \* and nobody is convicted

\* "A journal never holds a vote that is not out." False while a seat is
\* down after crashing between journal and send.
NEVER_JournaledUnsent == \A n \in Honest : \A b \in disk[n] : n \in signed[b]

\* "A running seat never holds a journaled notarize or finalize vote that
\* is not out." False: the seat came back, and that vote is lost for good.
NEVER_VoteLost ==   \* false on purpose
  \A n \in Honest : \A b \in disk[n] :                           \* any journaled vote
    (up[n] /\ b.kind # "nullify") => n \in signed[b]             \* of a running seat, not a nullify vote, is out

\* "No seat ever sends a journaled nullify vote that was not out." A
\* statement about steps. False: that is the one vote that is retried.
NEVER_NullifyRetried ==   \* false on purpose
  [][\A n \in Honest, v \in Views :                              \* in every step, for every seat and view
       ~(NullifyB(v) \in disk[n] /\ n \notin signed[NullifyB(v)] /\ n \in signed'[NullifyB(v)])]_vars   \* no journaled nullify vote goes out

\* "A running seat never holds a journaled nullify vote that is not out for
\* a view it has left." False: it crashed between journal and send, came
\* back, and moved on because the view got a certificate without it. That
\* nullify vote is lost for good, like any other vote.
NEVER_NullifyLostForGood ==   \* false on purpose
  \A n \in Honest, v \in Views :                                 \* any seat, any view
    ~ /\ up[n] /\ NullifyB(v) \in disk[n]                        \* it is running with a journaled nullify vote
      /\ n \notin signed[NullifyB(v)]                            \* that is not out
      /\ ~MayBeIn(n, v)                                          \* for a view it has left

\* "A view that lost a notarize vote in a crash is never nullified."
\* False: the seat that lost the vote can still give up on the view.
NEVER_LostNotarizeUnlocked ==   \* false on purpose
  \A n \in Honest : \A b \in disk[n] :                           \* any journaled vote
    ~(b.kind = "notarize" /\ n \notin signed[b] /\ Nullified(signed, b.view))   \* that is a lost notarize vote of a nullified view

\* "A block is never final without a finalization of its own while a
\* finalize vote for it sits unsent in a journal." False: the next view's
\* finalization makes it final through the link.
NEVER_LostFinalizeCovered ==   \* false on purpose
  \A n \in Honest : \A b \in disk[n] :                           \* any journaled vote
    ~ /\ b.kind = "finalize" /\ n \notin signed[b]               \* that is a lost finalize vote
      /\ ~Finalized(signed, ProposalOf(b))                       \* whose proposal has no finalization
      /\ b.payload \in FinalBlocks(signed)                       \* and whose block is final all the same

\* "A final block always has a finalization of its own or a child that
\* has one." False: over three views a chain of three is final through the
\* finalization of its last block alone.
NEVER_CoveredTwoDown ==   \* false on purpose
  \A x \in FinalBlocks(signed) :                                 \* any final block
    \E P \in FinalizedSet(signed) :                              \* is carried by a finalized proposal,
      P.payload = x \/ BlockParent[P.payload] = x                \* or is the parent of a block that is

\* "No node's application ever certifies a proposal whose parent that same
\* application refused." False: nothing asks a node to have certified the
\* parent before it certifies the child.
NEVER_CertifiedOnRefusedParent ==   \* false on purpose
  \A n \in Honest : \A P \in okd[n] : \A Q \in refused[n] :      \* a certified and a refused proposal at one node
    ~(Q.view = P.parent /\ Q.payload = BlockParent[P.payload])   \* are never child and parent

\* "A certificate always has at least two signers." False where one seat
\* weighs a quorum by itself: it decides alone.
NEVER_OneSignerCertificate ==   \* false on purpose
  \A P \in FinalizedSet(signed) : Cardinality(signed[FinalizeB(P)]) >= 2   \* every finalization has two signers

\* "Every finalization is signed by every seat." False with weights 2, 1, 1:
\* the heavy seat and one light seat weigh a quorum, and the other light
\* seat is not needed. Seats are weighed, not counted.
NEVER_FinalizedWithoutEverySeat ==   \* false on purpose
  \A P \in FinalizedSet(signed) : signed[FinalizeB(P)] = SeatSet   \* every seat signed

\* "No block is ever finalized after an application refused a rival block
\* that was notarized." False: the refusing nodes give up on the view, it is
\* nullified, and a later view finalizes.
NEVER_RefusedThenFinal ==   \* false on purpose
  \A n \in Honest : \A P \in refused[n] : \A Q \in FinalizedSet(signed) :   \* a refused proposal and a finalized one
    Comparable(P.payload, Q.payload)                             \* are on one chain

\* "After the network settles there is never a good view still waiting for
\* a finalization." False, so PROP_GoodViewFinalizes has something to do.
NEVER_GoodViewPending ==   \* false on purpose
  \A v \in Views :                                               \* any view
    ~ /\ settled /\ GoodView(v)                                  \* settled and good
      /\ \A P \in Proposals : P.view >= v => ~Finalized(signed, P)   \* and nothing finalized from it on

\* "Honest seats are never split in one view with a later view finalized."
\* False: the split view is nullified and a later view finalizes.
NEVER_SplitThenFinal ==   \* false on purpose
  \A v \in Views :                                               \* any view
    ~ /\ Nullified(signed, v)                                    \* that was nullified,
      /\ \E P, Q \in ProposalsAt[v] :                            \* with two of its proposals,
           /\ P # Q                                              \* different ones,
           /\ signed[NotarizeB(P)] \cap Honest # {}              \* one notarized by an honest seat
           /\ signed[NotarizeB(Q)] \cap Honest # {}              \* and the other by an honest seat,
      /\ \E R \in FinalizedSet(signed) : R.view > v              \* and a later proposal finalized
====
