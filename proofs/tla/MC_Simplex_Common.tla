---- MODULE MC_Simplex_Common ----
\* The values the Simplex configurations choose from, and why these sizes
\* are enough.
\*
\* Seats and weights. Most configurations give every seat weight 1. Four
\* equal seats, quorum 3, is the smallest equal committee that bears one
\* liar (4 + 1 < 2 * 3) and still moves with one seat silent. Five equal
\* seats, quorum 4, is the next size up and is checked twice: one view with
\* two rival blocks, two views with a chain of two. One, two and three equal
\* seats, where the quorum is everyone, each have their own configurations:
\* safe, also with one liar among two or three; live with everyone up;
\* stopped by one seat offline. Unequal weights are checked at 2, 1, 1
\* (quorum 3: the heavy seat with either light one) and at 3, 1 (quorum 3:
\* the heavy seat alone), and at 1, 2, 1 for one liveness check and for
\* safety with the lying light seat leading view 1. The quorum
\* rule set to a bare majority is the guard turned off (Red_LowQuorum).
\*
\* Views. One view is enough for two rival finalizations and for a view
\* that is both finalized and nullified. Two views are the first size at
\* which a proposal has a parent or skips a view, which is where every
\* chain rule and every fork across views lives. Three views are the first
\* size with a chain three deep and with two views skipped at once. With
\* four seats, three honest seats and three views are more states than the
\* time allowed searches, so three views are checked at three equal seats
\* (Green_ThreeViews): two honest seats and one liar, a committee that
\* stays safe with one liar (3 + 1 < 2 * 3). Four seats with three views is
\* not checked.
\*
\* Blocks. A configuration names a small tree of blocks. Two rival first
\* blocks (mcSiblings) are enough for a fork in one view or across two.
\* Two rival first blocks, each with a block on top (mcTree), let view 2
\* either build on whichever block view 1 notarized or start again from
\* the root; this is the base. A first block with one on top (mcLine) is
\* the smallest tree with a chain and no rival. In mcSiblings and mcTree
\* the two branches are interchangeable, and the configurations that check
\* invariants, or the one statement about single steps, tell TLC so; the
\* ones that check "eventually" do not.
\*
\* What a configuration cannot show it does not list. A tree with no rival
\* blocks (mcLine, mcOneBlock) cannot show two rivals final, so those
\* configurations leave agreement out and say so. One view has no parent
\* and skips nothing, so one-view configurations leave out the two rules
\* about parents and skipped views. Where no seat crashes, every vote that
\* is out is in the journal by the way a vote is cast, so that property
\* is listed only where seats crash.
\*
\* Nodes. Every honest seat is a node, and a node may act on any
\* certificate the votes that are out can make up, so no separate nodes
\* are needed for two nodes to see different things.
\*
\* Liars. In the configurations that check what only gets worse with more
\* votes, the liar has every vote it could sign out from the start, which
\* costs no states; Green_GradualLiar checks the same properties with the
\* liar signing one vote at a time. Where a configuration narrows what
\* liars may sign, the name below says what is left out.
\*
\* What is split across configurations instead of checked together, to
\* keep each one inside the time allowed. Crashes are checked at one view
\* with two rival blocks and at two views with a chain of two and with
\* rivals. Nodes that
\* record finalizations are checked at one view with rivals, at two views
\* with a chain of two, and at two views with rivals.
\* Applications that may refuse are checked at four seats for one view, at
\* three equal seats for two, and at two seats weighing 3 and 1 for two;
\* four equal seats over two views did not finish in the time allowed and
\* is not checked. Accountability with two liars of four is
\* checked directly at one view and by cases at two views (one liar
\* unrestricted and the other clean, each way round; both clean only at one
\* view, the two-view case being covered by the other two since an
\* unrestricted liar has every vote a clean one has). Accountability with
\* the quorum set too low is checked directly and by the clean case. Liveness with
\* a lying leader that splits the honest seats is checked at four equal
\* seats for one view, the network settling at any moment, and for two
\* views at three seats weighing 1, 2 and 1, settled from the start; four
\* equal seats over two views with rival blocks is too large for a
\* liveness check and is not checked.
EXTENDS Simplex, TLC   \* the model, and TLC's function-building operators

CONSTANTS A, B, C, D, E   \* five block digests; a configuration uses the ones its tree names

mcNobody == {}                               \* no seat of that kind
mcLiar0 == {0}                               \* seat 0 lies
mcLiar1 == {1}                               \* seat 1 lies
mcLiar2 == {2}                               \* seat 2 lies
mcLiars01 == {0, 1}                          \* seats 0 and 1 lie: more than four equal seats bear
mcLiars012 == {0, 1, 2}                      \* seats 0, 1 and 2 lie: a whole quorum of four equal seats
mcLastSeat == {Seats - 1}                    \* the seat with the highest number: the one that crashes, or is offline
mcEqual == [s \in SeatSet |-> 1]             \* every seat weighs 1
mcHeavy211 == (0 :> 2 @@ 1 :> 1 @@ 2 :> 1)   \* three seats weighing 2, 1 and 1: total 4, quorum 3
mcHeavy31 == (0 :> 3 @@ 1 :> 1)              \* two seats weighing 3 and 1: total 4, quorum 3, so seat 0 is a quorum alone
mcLight121 == (0 :> 1 @@ 1 :> 2 @@ 2 :> 1)   \* three seats weighing 1, 2 and 1: total 4, quorum 3
mcOneBlock == (A :> Root)                    \* one block
mcSiblings == (A :> Root @@ B :> Root)       \* two rival first blocks
mcLine == (A :> Root @@ C :> A)              \* a first block and a block that links to it
mcTree ==                                    \* two rival first blocks, each with a block that links to it
  (A :> Root @@ B :> Root @@ C :> A @@ D :> B)             \* C on A, D on B
mcThreeDeep ==                               \* two rival first blocks and a chain three deep on one of them
  (A :> Root @@ B :> Root @@ C :> A @@ E :> C)             \* E on C on A, and B beside A
mcLiarAnything == Liars \X Ballots           \* liars may sign every vote of their own
mcLiarNothing == {}                          \* liars sign nothing at all
mcLiarSplitsViewOne ==                       \* seat 0 signs only notarize votes for view 1, one per block
  {<<0, NotarizeB(P)>> : P \in ProposalsAt[1]}             \* everything else it could sign is left out
mcLiarFinalizesOnly ==                       \* liars sign only finalize votes: no notarize vote and no nullify vote
  Liars \X {FinalizeB(P) : P \in Proposals}                   \* any liar, any proposal
mcLiarEndsOnly ==                            \* liars sign only nullify and finalize votes: no notarize vote
  Liars \X {b \in Ballots : b.kind # "notarize"}            \* any liar, any ballot of those two kinds
mcLiarLinkedOnly ==                          \* liars sign no vote for a proposal whose block does not link to its parent view
  Liars \X {b \in Ballots : b.kind = "nullify" \/ (b.parent = 0 /\ BlockParent[b.payload] = Root)}   \* nullify votes, and votes for first blocks on the start
mcFromSeat0 == [v \in Views |-> (v - 1) % Seats]   \* leaders in turn: seat 0 leads view 1, seat 1 view 2, ...
mcFromSeat1 == [v \in Views |-> v % Seats]         \* leaders in turn: seat 1 leads view 1, seat 2 view 2, ...
mcAlwaysSeat0 == [v \in Views |-> 0]               \* seat 0 leads every view
\* The ways of renaming blocks that leave the tree as it is: every first
\* block goes to a first block, and every other block goes to the block
\* that links to where its parent went. For mcSiblings and mcTree that is
\* "leave everything" and "swap the two branches"; for a tree with no two
\* like branches it is "leave everything" alone. No rule, liar or leader
\* table names a block, so two states that differ only by such a renaming
\* behave alike, and TLC need look at one of them. TLC wants the whole
\* set, "leave everything" included, taken out of Permutations: a set with
\* the swap alone, or one written out by hand, it accepts and ignores.
mcBlockSymmetry ==                                 \* used only where no "eventually" is checked
  {p \in Permutations(Blocks) :                    \* every renaming of the blocks
     \A x \in Blocks :                             \* under which each block
       IF BlockParent[x] = Root THEN BlockParent[p[x]] = Root   \* that is a first block stays a first block,
       ELSE BlockParent[p[x]] = p[BlockParent[x]]}             \* and any other keeps its link
====
