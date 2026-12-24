---- MODULE MC_SlotCertificate_Common ----
\* The values the SlotCertificate configurations choose from, and why these
\* sizes are enough.
\*
\* Seats. Four seats with a quorum of three is the smallest committee that
\* bears one liar (4 + 1 < 2 * 3). Three seats with a quorum of two is
\* below the policy's quorum, which is three for three equal seats, and
\* bears none (Red_LowQuorum). Five seats with a quorum of four is the next
\* size up and is checked once (Green_FiveSeats). Every seat weighs 1, so
\* these counts are the weight quorum, the smallest above two thirds.
\*
\* Claims. Two claims are enough for two winners, and two claims are
\* enough to lock the slot with no liar: four honest seats split two and
\* two, and neither claim reaches three (Red_TwoClaimsLock). Three claims
\* are the first size at which a seat can vote twice without being in both
\* of two given certificates, so that is checked with three. Three claims
\* also lock, two, one and one (Red_ThreeClaimsLock); that adds only that
\* the most-voted claim does not win either.
\*
\* Claimants. With two claims each node is the claimant of one, so the two
\* nodes are rivals for the slot. With three claims and two nodes, node n1
\* is the claimant of two of them: a node that makes two rival claims
\* breaks no rule the committee enforces, and still at most one of its
\* claims is certified. With one claim node n1 is the claimant and node n2
\* only learns.
\*
\* Nodes. Two nodes are enough for views to differ: one holds a vote the
\* other does not. Every property here speaks of at most two nodes at a
\* time (two runners, two certificates), and a node acts only on its own
\* view, so a third node could only repeat what one of two already shows.
\*
\* Slot and epoch. Every configuration decides slot 1 under committee
\* epoch 1. The configurations named OtherDomain add two genuine votes for
\* claim k2 from elsewhere: seat number 0 under the earlier epoch 0, and
\* seat number 1 for slot 2. With one vote for k2 from this epoch they are
\* three seat numbers, a quorum if they were wrongly counted. Red_EpochUnbound
\* has three votes for k2 by seat numbers 0, 1 and 2 under epoch 0, a
\* quorum of seat numbers with no vote from this epoch at all.
\*
\* Liars and crashes multiply the states fastest, so the configurations
\* with three claims, five seats, an outsider or votes from elsewhere leave
\* out the crashes, which the four-seat, two-claim configurations cover.
\* The configurations with three liars and three claims limit nothing
\* about the liars but have one honest seat and ONE node: with two nodes
\* they have millions of states. One node is enough there because
\* accountability reads only the two certificates put together, which is
\* one list of votes, the shape the Lean theorem has; certificates held by
\* two different nodes are checked with two claims in Green_BeyondThreshold.
EXTENDS SlotCertificate, TLC   \* the model, and TLC's function operators

mcTwoClaims == {"k1", "k2"}          \* two rival claims
mcThreeClaims == {"k1", "k2", "k3"}  \* three rival claims
mcOneClaim == {"k1"}                 \* a slot nobody contests
mcTwoNodes == {"n1", "n2"}           \* two nodes whose views can differ
mcOneNode == {"n1"}                  \* one node, for the three-liar configurations only
mcClaimantOne == [c \in mcOneClaim |-> "n1"]                               \* node n1 made the only claim
mcClaimantTwo == [c \in mcTwoClaims |-> IF c = "k1" THEN "n1" ELSE "n2"]   \* n1 claims k1 and n2 claims k2
mcClaimantThree == [c \in mcThreeClaims |-> IF c = "k2" THEN "n2" ELSE "n1"]   \* n1 claims k1 and k3, n2 claims k2
mcClaimantAllN1 == [c \in mcThreeClaims |-> "n1"]                          \* the one node made every claim
mcNobody == {}                       \* no liar, no outsider, no offline seat, no vote from elsewhere
mcOneLiar == {0}                     \* seat 0 lies
mcTwoLiars == {0, 1}                 \* one more liar than four seats and a quorum of three bear
mcThreeLiars == {0, 1, 2}            \* two more than they bear
mcOutsider == {9}                    \* a signer with no seat, as in the Lean cases
mcSteady123 == {1, 2, 3}             \* seats 1, 2 and 3 never crash
mcSteady12 == {1, 2}                 \* seats 1 and 2 never crash; seat 3 is something else
mcSteady2 == {2}                     \* seat 2 never crashes; seat 3 crashes and comes back
mcSteady3 == {3}                     \* seat 3 never crashes
mcSteady0123 == {0, 1, 2, 3}         \* nobody lies and nobody crashes
mcSteady1234 == {1, 2, 3, 4}         \* the four honest seats of five never crash
mcOffline3 == {3}                    \* seat 3 is down for good
mcOldEpochVotes ==                   \* seat numbers 0, 1 and 2 voted for k2 in slot 1 under epoch 0
  {[witness |-> s, slot |-> 1, epoch |-> 0, claim |-> "k2"] : s \in {0, 1, 2}}   \* three votes, a quorum of seat numbers
mcElsewhereVotes ==                  \* votes for k2 from another epoch and from another slot
  {[witness |-> 0, slot |-> 1, epoch |-> 0, claim |-> "k2"],                     \* seat number 0 in slot 1 under epoch 0
   [witness |-> 1, slot |-> 2, epoch |-> 1, claim |-> "k2"]}                     \* seat number 1 for slot 2 under epoch 1
====
