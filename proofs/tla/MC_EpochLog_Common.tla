---- MODULE MC_EpochLog_Common ----
EXTENDS EpochLog, TLC                                        \* the model, and TLC for writing tables
\* The story of the sizes. Each run is given a small table of block
\* contents, the finalization certificates the engine can produce, a list
\* of the other documents that can be put together, and who lies, is
\* unreachable or may crash. The tables are small on purpose. A rule in
\* EpochLog looks at one block, its parent and the block that started its
\* epoch, and a seat at one block and its own record, so one fork, one or
\* two handoffs, one or two blocks per epoch and one or two nodes show
\* every rule. The committee sizes are the product's: one seat, two,
\* three, four, seven, and three committees with unequal weights. No
\* table sets a quorum: it is always floor(2W/3) + 1. Keys: "a" is the
\* founder, "b" to "g" join later, "x" belongs to an outsider. A block
\* name is a content digest; one ending in "x" is a rival of the block
\* without it. Most lists of documents hold a set of statements too small
\* to count, so that partial sets are judged.

\* A plain block: its one head (none on the root), priority, epoch, the
\* start of its epoch, and no handoff.
P(par, h, e, base) == [heads |-> IF par = Root THEN {} ELSE {par}, priority |-> h, epoch |-> e,  \* a block record with
                       base |-> base, seats |-> <<>>, weight |-> <<>>, approve |-> 0, approvals |-> {}]  \* empty handoff fields
\* A terminal block: it also names the next seats, their weights and the
\* approval weight, and carries the keys that approved.
Hd(par, h, e, base, s, w, ap, by) == [heads |-> IF par = Root THEN {} ELSE {par}, priority |-> h, epoch |-> e,  \* a block record with
                                      base |-> base, seats |-> s, weight |-> w, approve |-> ap, approvals |-> by]  \* a handoff
\* A block that names two heads: a merge of a fork, which the log forbids.
J2(h1, h2, h, e, base) == [heads |-> {h1, h2}, priority |-> h, epoch |-> e, base |-> base,  \* two parents
                           seats |-> <<>>, weight |-> <<>>, approve |-> 0, approvals |-> {}]  \* and no handoff
\* A committee.
Cm(s, w, ap) == [seats |-> s, weight |-> w, approve |-> ap]  \* seats, weights, approval weight
\* A certificate of content b linking the checkpoint statements of the
\* keys S, the block arriving with no proposer signature in its slot.
Cp(b, S) == [kind |-> "cert", block |-> b, signers |-> S, slot |-> NoSlot]  \* a certificate document
\* The same, the block arriving under another address: slot signed by k.
CpAt(b, S, k) == [kind |-> "cert", block |-> b, signers |-> S, slot |-> k]  \* same content, another address
\* The parent of a block with at most one head; fixtures only.
Parent(b) == CHOOSE h \in Heads(b) : TRUE                    \* its one head, or the root
\* The engine's finalization certificate of content b, signed by S for
\* this log, with the segment of blocks above the accepted block f.
FinFrom(b, S, f) == [kind |-> "fin", block |-> b, signers |-> S, slot |-> NoSlot,  \* a finalization document
                     from |-> f, ns |-> Here]                \* hanging from f, in this log's namespace
\* The usual case: the segment is the block alone, on its parent.
Fin(b, S) == FinFrom(b, S, Parent(b))                        \* nothing unsigned under it
\* A finalization certificate signed for another log or epoch.
FinOther(b, S) == [kind |-> "fin", block |-> b, signers |-> S, slot |-> NoSlot,  \* the same shape,
                   from |-> Parent(b), ns |-> "other"]       \* another namespace

\* ---- Sets used by many runs ----
mcNone == {}                                                 \* nobody, nothing
mcN1 == {"n1"}                                               \* one node
mcN2 == {"n2"}                                               \* the other node
mcTwo == {"n1", "n2"}                                        \* two nodes
mcA == {"a"}                                                 \* key a alone
mcB == {"b"}                                                 \* key b alone
mcC == {"c"}                                                 \* key c alone
mcD == {"d"}                                                 \* key d alone
mcX == {"x"}                                                 \* the outsider alone
mcCD == {"c", "d"}                                           \* two keys
mcFG == {"f", "g"}                                           \* two keys
mcBCD == {"b", "c", "d"}                                     \* three keys
mcAX == {"a", "x"}                                           \* the founder and the outsider
mcABX == {"a", "b", "x"}                                     \* two members and the outsider
mcAB == {"a", "b"}                                           \* two members
mcABC == {"a", "b", "c"}                                     \* three members
mcABCD == {"a", "b", "c", "d"}                               \* four members
mcSevenKeys == {"a", "b", "c", "d", "e", "f", "g"}           \* seven members
mcAllBlocks == Blocks                                        \* every block of the run
mcSeesAll == [n \in Nodes |-> AllDocs]                       \* every node can be handed every document

\* ---- Committees ----
mcFounder == Cm(<<"a">>, <<1>>, 1)                           \* one seat: quorum 1
mcThree == Cm(<<"a", "b", "c">>, <<1, 1, 1>>, 3)             \* three equal seats: quorum 3, everyone
mcFour == Cm(<<"a", "b", "c", "d">>, <<1, 1, 1, 1>>, 3)      \* four equal seats: quorum 3
mcSeven == Cm(<<"a", "b", "c", "d", "e", "f", "g">>, <<1, 1, 1, 1, 1, 1, 1>>, 5)  \* seven equal seats: quorum 5
mcHeavyPair == Cm(<<"a", "b">>, <<3, 1>>, 3)                 \* weights 3 and 1: quorum 3, the heavy seat alone
mcHeavyFour == Cm(<<"a", "b", "c", "d">>, <<3, 1, 1, 1>>, 5) \* weights 3,1,1,1: quorum 5, never without the heavy seat

\* ---- The founder alone: two blocks ----
mcBlkFounder == ("B1" :> P(Root, 1, 0, Root)) @@ ("B2" :> P("B1", 2, 0, Root))  \* two blocks of epoch 0
mcMintFounder == {Cp("B1", {"a"}), Cp("B2", {"a"}), Cp("B1", {"x"})}  \* the two checkpoints, and one by an outsider
mcWantFounder == {"B1", "B2"}                                \* progress: both blocks checkpointed
mcWantB1 == {"B1"}                                           \* progress: the first block checkpointed
mcFinFounder == {Fin("B1", {"a"}), Fin("B2", {"a"})}        \* the engine finalizes both blocks

\* ---- Two seats, everyone needed ----
\* The founder hands off to itself and b with approval weight 1, then one
\* block of the pair's epoch. Left out: a third party.
mcBlkPair == ("T0" :> Hd(Root, 1, 0, Root, <<"a", "b">>, <<1, 1>>, 1, {"a"}))  \* the founder brings in b
          @@ ("B1" :> P("T0", 2, 1, "T0"))                   \* the pair's first block
mcMintPair == {Cp("T0", {"a"}), Cp("B1", {"a", "b"}), Cp("B1", {"a"})}  \* the last has half the weight
mcWantT0 == {"T0"}                                           \* progress: the handoff checkpointed
mcFinPair == {Fin("T0", {"a"}), Fin("B1", {"a", "b"})}      \* the founder alone; then both of the pair
mcMintPairAcp == {Cp("T0", {"a"}), Cp("B1", {"a", "b"}), Cp("B1", {"b"})}  \* the pair's block; and b's statement alone
mcWantPair == {"T0", "B1"}                                   \* progress: the handoff and the pair's block
mcMintPairSlot == {Cp("T0", {"a"}), CpAt("B1", {"a"}, "b")}  \* a's statement alone, in a block b proposed
\* The same pair, and a handoff that removes b, approved by a, which is
\* enough approval weight. Left out: anything after it.
mcBlkPairRemove == ("T0" :> Hd(Root, 1, 0, Root, <<"a", "b">>, <<1, 1>>, 1, {"a"}))  \* the founder brings in b
                @@ ("T1" :> Hd("T0", 2, 1, "T0", <<"a">>, <<1>>, 1, {"a"}))  \* a hands the log back to itself
mcMintPairRemove == {Cp("T0", {"a"}), Cp("T1", {"a"}), Cp("T1", {"a", "b"})}  \* the removal with and without b
mcWantT1 == {"T1"}                                           \* progress: the removal checkpointed
mcFinPairRemove == {Fin("T0", {"a"}), Fin("T1", {"a", "b"})}  \* the removal needs b's vote too

\* ---- Three equal seats from the root: one block ----
mcBlkOne == ("B1" :> P(Root, 1, 0, Root))                    \* one block of epoch 0
mcMintThree == {Cp("B1", {"a", "b", "c"}), Cp("B1", {"a", "b"})}  \* all three, and two of three

mcFinThree == {Fin("B1", {"a", "b", "c"})}                  \* all three finalize
\* One seat, one block, arriving under two addresses.
mcMintAddr == {Cp("B1", {"a"}), CpAt("B1", {"a"}, "a")}      \* one content, with and without a slot signature
mcFinOne == {Fin("B1", {"a"})}                               \* the founder finalizes it

\* ---- Weights 3 and 1 from the root ----
\* One block, then a handoff by which the heavy seat removes the light one.
mcBlkHeavyPair == ("B1" :> P(Root, 1, 0, Root))              \* one block
               @@ ("T" :> Hd("B1", 2, 0, Root, <<"a">>, <<1>>, 1, {"a"}))  \* a alone approves with weight 3
mcMintHeavyPair == {Cp("B1", {"a"}), Cp("T", {"a"}), Cp("B1", {"b"})}  \* the heavy seat alone; the light seat alone
mcWantHeavy == {"B1", "T"}                                   \* progress: both checkpointed
mcFinHeavyPair == {Fin("B1", {"a"}), Fin("T", {"a"})}       \* the heavy seat finalizes alone

\* ---- Four equal seats from the root, two rival first blocks ----
\* The engine may finalize either block. Left out: a second height.
mcBlkVote == ("P1" :> P(Root, 1, 0, Root)) @@ ("P2" :> P(Root, 1, 0, Root))  \* two proposals for height 1
mcMintVote == {Cp("P1", {"a", "b", "c"}), Cp("P2", {"a", "b", "c"}), Cp("P1", {"a", "d"})}  \* either, by the honest three

\* Four equal seats, two blocks in a row; the engine only ever produces
\* a finalization of the second, which finalizes the first with it.
mcMintIndirect == {Cp("B1", {"a", "b", "c"}), Cp("B2", {"a", "b", "c"}), Cp("B2", {"a", "d"})}  \* by the honest three
mcFinIndirect == {Fin("B2", {"a", "b", "c"})}                \* none for B1, ever
mcFinVote == {Fin("P1", {"a", "b", "c"}), Fin("P2", {"a", "b", "c"})}  \* either proposal, never both in the bound

\* ---- Growth: one seat, then two, then four ----
mcBlkGrow == ("T0" :> Hd(Root, 1, 0, Root, <<"a", "b">>, <<1, 1>>, 2, {"a"}))  \* the founder brings in b
          @@ ("T1" :> Hd("T0", 2, 1, "T0", <<"a", "b", "c", "d">>, <<1, 1, 1, 1>>, 3, {"a", "b"}))  \* the pair brings in c and d
          @@ ("C1" :> P("T1", 3, 2, "T1"))                   \* the four's first block
mcMintGrow == {Cp("T0", {"a"}), Cp("T1", {"a", "b"}), Cp("T1", {"a"}),  \* two handoffs, and half a pair
               Cp("C1", {"a", "b", "c"}), Cp("C1", {"a", "b", "d"})}  \* three of four, with or without the liar
mcWantGrow == {"T0", "T1"}                                   \* progress: both handoffs checkpointed
mcFinGrow == {Fin("T0", {"a"}), Fin("T1", {"a", "b"}), Fin("C1", {"a", "b", "d"})}  \* one per block

\* ---- Seven equal seats from the root: one block, two liars ----
mcMintSeven == {Cp("B1", {"a", "b", "c", "d", "e"}), Cp("B1", {"a", "b", "c", "f", "g"}),  \* five of seven, twice
                Cp("B1", {"a", "b", "f", "g"})}              \* and four of seven

mcFinSeven == {Fin("B1", {"a", "b", "c", "d", "e"})}        \* the five honest seats finalize

\* ---- Forced removal: four seats hand off to three ----
mcBlkRemoval == ("T" :> Hd(Root, 1, 0, Root, <<"a", "b", "c">>, <<1, 1, 1>>, 3, {"a", "b", "c"}))  \* d is dropped, unasked
             @@ ("B" :> P("T", 2, 1, "T"))                   \* the three's first block
mcMintRemoval == {Cp("T", {"a", "b", "c"}), Cp("B", {"a", "b", "c"}), Cp("B", {"a", "b", "d"})}  \* d adds nothing now

mcFinRemoval == {Fin("T", {"a", "b", "c"}), Fin("B", {"a", "b", "c"})}  \* the honest three

\* ---- A lying founder forks at the handoff ----
\* Two rival terminal blocks, each handing the log to the founder again,
\* and one block on each. Nobody here is honest, so no seat takes steps.
mcBlkFork == ("T" :> Hd(Root, 1, 0, Root, <<"a">>, <<1>>, 1, {"a"}))  \* one handoff
          @@ ("Tx" :> Hd(Root, 1, 0, Root, <<"a">>, <<1>>, 1, {"a"}))  \* and its rival
          @@ ("B" :> P("T", 2, 1, "T")) @@ ("Bx" :> P("Tx", 2, 1, "Tx"))  \* a block on each
mcMintFork == {Cp("T", {"a"}), Cp("Tx", {"a"}), Cp("B", {"a"}), Cp("Bx", {"a"})}  \* all four certificates
mcMintForkTwo == {Cp("T", {"a"}), Cp("Tx", {"a"})}           \* the two heads alone
\* The same founder forks inside the epoch after its handoff instead.
mcBlkInEpoch == ("T" :> Hd(Root, 1, 0, Root, <<"a">>, <<1>>, 1, {"a"}))  \* the handoff
             @@ ("B" :> P("T", 2, 1, "T"))                   \* the block that buries it
             @@ ("C" :> P("B", 3, 1, "T")) @@ ("Cx" :> P("B", 3, 1, "T"))  \* two rival blocks of the new epoch
mcMintInEpoch == {Cp("T", {"a"}), Cp("B", {"a"}), Cp("C", {"a"}), Cp("Cx", {"a"})}  \* all four checkpoints
\* The same founder goes on in the old epoch after its handoff.
mcBlkTerm == ("T" :> Hd(Root, 1, 0, Root, <<"a">>, <<1>>, 1, {"a"}))  \* the handoff
          @@ ("X" :> P("T", 2, 0, "T"))                      \* a block that keeps epoch number 0 on top of it
mcMintTerm == {Cp("T", {"a"}), Cp("X", {"a"})}               \* both certified by the founder

\* ---- Retirement ----
\* Honest founder a hands off to honest b; b adds a block. Then a's key
\* breaks, and a forger makes a rival handoff to the outsider x, who adds
\* a block of its own. The engine finalizes only T and B.
mcBlkRetire == ("T" :> Hd(Root, 1, 0, Root, <<"b">>, <<1>>, 1, {"a"}))  \* the real handoff
            @@ ("B" :> P("T", 2, 1, "T"))                    \* the real next block
            @@ ("F" :> Hd(Root, 1, 0, Root, <<"x">>, <<1>>, 1, {"a"}))  \* the forged handoff
            @@ ("G" :> P("F", 2, 1, "F"))                    \* what the made-up committee builds on it
mcMintRetire == {Cp("T", {"a"}), Cp("B", {"b"}), Cp("F", {"a"}), Cp("G", {"x"})}  \* real and forged
\* The invited node is handed the real log and the forged handoff only.
mcSeesJoiner == [n \in Nodes |-> IF n = "n1" THEN AllDocs  \* the inviter can be handed everything
                                ELSE {Cp("T", {"a"}), Cp("B", {"b"}), Cp("F", {"a"})}]  \* the joiner: three documents
mcBreakT == {"T"}                                            \* the founder's key breaks after its handoff
mcFinRetire == {Fin("T", {"a"}), Fin("B", {"b"})}           \* what the engine finalizes: the real log
mcWantTB == {"T", "B"}                                       \* progress: the real log
\* The broken founder key tries every kind of document on a node anchored
\* at the handoff T: a block on T that stays in the old epoch, the same
\* as a made-up finalization, and a block with two heads.
mcBlkRetAll == ("T" :> Hd(Root, 1, 0, Root, <<"b">>, <<1>>, 1, {"a"}))  \* the real handoff
            @@ ("B" :> P("T", 2, 1, "T"))                    \* the real next block
            @@ ("X" :> P("T", 2, 0, Root))                   \* on T, claiming the retired committee
            @@ ("J" :> J2("T", "X", 3, 0, Root))             \* two heads, claiming the retired committee
mcMintRetAll == {Cp("T", {"a"}), Cp("B", {"b"}), Cp("X", {"a"}), Fin("X", {"a"}), Cp("J", {"a"})}  \* real, then forged
\* A real log with an interior block, for a joiner that holds no history.
mcBlkSpine == ("B0" :> P(Root, 1, 0, Root))                  \* an interior block of epoch 0
           @@ ("T" :> Hd("B0", 2, 0, Root, <<"b">>, <<1>>, 1, {"a"}))  \* the terminal block: the spine
           @@ ("B" :> P("T", 3, 1, "T"))                     \* the next epoch's block
mcMintSpine == {Cp("B0", {"a"}), Cp("T", {"a"}), Cp("B", {"b"})}  \* one certificate each
mcSeesPruned == [n \in Nodes |-> IF n = "n1" THEN AllDocs    \* the inviter holds everything
                                ELSE {Cp("B", {"b"})}]       \* the joiner is never handed epoch 0
\* A longer real log, and a forged block below the handoff.
mcBlkBelow == ("B0" :> P(Root, 1, 0, Root))                  \* the founder's first block
           @@ ("T" :> Hd("B0", 2, 0, Root, <<"b">>, <<1>>, 1, {"a"}))  \* the handoff, at height 2
           @@ ("B" :> P("T", 3, 1, "T"))                     \* the next epoch's block
           @@ ("F0" :> P(Root, 1, 0, Root))                  \* a forged rival of the first block
mcMintBelow == {Cp("B0", {"a"}), Cp("T", {"a"}), Cp("B", {"b"}), Cp("F0", {"a"})}  \* real and forged
mcFinBelow == {Fin("B0", {"a"}), Fin("T", {"a"}), Fin("B", {"b"})}  \* the real log
\* The founder hands off to itself, so its broken key keeps the only seat.
mcBlkSeated == ("T" :> Hd(Root, 1, 0, Root, <<"a">>, <<1>>, 1, {"a"}))  \* a new epoch, the same key
            @@ ("B" :> P("T", 2, 1, "T")) @@ ("Bx" :> P("T", 2, 1, "T"))  \* the real block and a forged rival
mcMintSeated == {Cp("T", {"a"}), Cp("B", {"a"}), Cp("Bx", {"a"})}  \* all by the one key

mcFinSeated == {Fin("T", {"a"}), Fin("B", {"a"})}           \* the real log

\* ---- A committee nobody appointed ----
\* M is a handoff to the outsider that the founder never signs; N is the
\* outsider's block on it.
mcBlkSelf == ("M" :> Hd(Root, 1, 0, Root, <<"x">>, <<1>>, 1, {"a"}))  \* a made-up handoff
          @@ ("N" :> P("M", 2, 1, "M"))                      \* a block of the made-up epoch
mcMintSelf == {Cp("N", {"x"}), Cp("M", {"x"})}               \* the outsider signs both

\* A block that names an epoch start it does not have: the outsider puts
\* L on the founder's block B1 and says its epoch began at the made-up
\* handoff M.
mcBlkLie == ("B1" :> P(Root, 1, 0, Root))                    \* the founder's block
         @@ ("M" :> Hd(Root, 1, 0, Root, <<"x">>, <<1>>, 1, {"a"}))  \* a made-up handoff nobody certified
         @@ ("L" :> P("B1", 2, 1, "M"))                      \* on B1, claiming M's committee
mcMintLie == {Cp("B1", {"a"}), Cp("L", {"x"}), Cp("M", {"x"})}  \* the outsider certifies under its own claim
\* The outsider names two heads, the founder's block and its made-up
\* handoff, and the made-up committee.
mcBlkOutsider == ("B1" :> P(Root, 1, 0, Root))               \* the founder's block
              @@ ("M" :> Hd(Root, 1, 0, Root, <<"x">>, <<1>>, 1, {"a"}))  \* a made-up handoff nobody certified
              @@ ("J" :> J2("B1", "M", 2, 1, "M"))           \* two heads, claiming M's committee
mcMintOutsider == {Cp("B1", {"a"}), Cp("J", {"x"})}          \* the outsider certifies its own block

\* ---- Above the bound: a handoff too few approved ----
\* Four seats; b, c and d lie. S hands the log to the three liars with
\* one approval where three are needed. S2 is built on it.
mcBlkBreak == ("S" :> Hd(Root, 1, 0, Root, <<"b", "c", "d">>, <<1, 1, 1>>, 3, {"b"}))  \* under-approved
           @@ ("S2" :> P("S", 2, 1, "S"))                    \* the liars carry on
mcMintBreak == {Cp("S", {"b", "c", "d"}), Cp("S2", {"b", "c", "d"}),  \* certified by the liars
                Cp("S", {"b", "c"}), Cp("S", {"a", "b", "c"})}  \* too few; and with the honest seat

mcFinBreak == {Fin("S", {"b", "c", "d"})}                   \* the liars' engine finalizes the invalid block

\* ---- Above the bound: two rival blocks ----
\* Four seats; c and d lie and sign both. a and b are honest.
mcBlkBeyond == ("M1" :> P(Root, 1, 0, Root)) @@ ("M1x" :> P(Root, 1, 0, Root))  \* two blocks at height 1
mcMintBeyond == {Cp("M1", {"a", "c", "d"}), Cp("M1x", {"b", "c", "d"}),  \* one honest seat on each
                 Cp("M1x", {"a", "c", "d"}), Cp("M1", {"c", "d"})}  \* a on the rival too; and the liars alone
\* Four seats; b, c and d lie and are a quorum by themselves.
mcMintQuorumLies == {Cp("M1", {"b", "c", "d"}), Cp("M1x", {"b", "c", "d"}),  \* both by the liars
                     Cp("M1", {"a", "b", "c"}), Cp("M1x", {"a"})}  \* one with the honest seat; one too light

\* Four seats, b, c and d lie. Z1 breaks a rule (priority 2 on the root)
\* and Z2 sits on it. The engine only produces a finalization of Z2.
mcBlkIndBreak == ("Z1" :> P(Root, 2, 0, Root)) @@ ("Z2" :> P("Z1", 3, 0, Root))  \* an invalid block and its child
mcMintIndBreak == {Cp("Z1", {"b", "c"})}                     \* junk only: the liars publish nothing that counts
mcFinIndBreak == {FinFrom("Z2", {"b", "c", "d"}, Root)}      \* published with both blocks, hanging from the root
\* One seat; a finalization of the rival block signed in another log.
mcMintForeign == {Cp("M1", {"a"}), FinOther("M1x", {"a"})}   \* the real block; the foreign certificate
mcFinForeign == {Fin("M1", {"a"})}                           \* what this log's engine finalizes
mcFinBeyond == {Fin("M1", {"a", "c", "d"}), Fin("M1x", {"a", "c", "d"})}  \* a's engine signed both: a vote is no promise
mcFinQuorumLies == {Fin("M1", {"b", "c", "d"}), Fin("M1x", {"b", "c", "d"})}  \* the liars finalize both

\* ---- Weights ----
\* Three equal seats hand off to the same three with weights 2, 1, 1.
mcBlkWeights == ("T" :> Hd(Root, 1, 0, Root, <<"a", "b", "c">>, <<2, 1, 1>>, 3, {"a", "b", "c"}))  \* weights change
             @@ ("B" :> P("T", 2, 1, "T"))                   \* a block under the new weights
mcMintWeights == {Cp("T", {"a", "b", "c"}), Cp("B", {"a", "b"}), Cp("B", {"b", "c"})}  \* weight 3, and weight 2
mcFinWeights == {Fin("T", {"a", "b", "c"}), Fin("B", {"a", "b"})}  \* by weight
\* Weights 3,1,1,1 from the root: the three light seats lie.
mcMintHeavyFour == {Cp("B1", {"b", "c", "d"}), Cp("B1", {"a", "b", "c"})}  \* three heads of weight 3; weight 5

mcFinHeavyFour == {Fin("B1", {"a", "b", "c"})}              \* weight 5
\* A lying founder forks at the first block and then joins the two heads.
mcBlkMerge == ("T" :> P(Root, 1, 0, Root))                   \* one first block
           @@ ("Tx" :> [P(Root, 1, 0, Root) EXCEPT !.approvals = {"a"}])  \* and a rival with other content
           @@ ("J" :> J2("T", "Tx", 2, 0, Root))             \* a block with both as heads
mcMintMerge == {Cp("T", {"a"}), Cp("Tx", {"a"}), Cp("J", {"a"})}  \* all certified by the founder

\* ---- Witnesses: a RED run of each shows the state can be reached ----
NEVER_ReadsB == \A n \in Nodes : "B" \notin R(n)             \* some node reads block B
NEVER_ReadsB1 == \A n \in Nodes : "B1" \notin R(n)           \* some node reads block B1
NEVER_ReadsB2 == \A n \in Nodes : "B2" \notin R(n)           \* some node reads block B2
NEVER_ReadsC1 == \A n \in Nodes : "C1" \notin R(n)           \* some node reads block C1
NEVER_ReadsT == \A n \in Nodes : "T" \notin R(n)             \* some node reads block T
NEVER_ReadsT0 == \A n \in Nodes : "T0" \notin R(n)           \* some node reads block T0
NEVER_ReadsG == \A n \in Nodes : "G" \notin R(n)             \* some node reads the forger's second block
NEVER_ReadsAny == \A n \in Nodes : R(n) = {}                 \* some node reads some block
NEVER_Deferred == \A n \in Nodes : Waiting(n) = {}           \* some document waits
NEVER_Rejected == \A n \in Nodes : rej[n] = {}               \* some document is rejected
NEVER_Halted == \A n \in Nodes : ~Hlt(n)                     \* some node is halted
NEVER_Pinned == \A n \in Nodes : anchor[n] = Root            \* some node has pinned a terminal block
NEVER_AnchoredHalts == \A n \in Nodes : anchor[n] = Root \/ ~Hlt(n)  \* a node with an anchor is halted
NEVER_UnanchoredHalts == \A n \in Nodes : anchor[n] # Root \/ ~Hlt(n)  \* a node with no anchor is halted
NEVER_JoinerReads == ~(anchor["n2"] # Root /\ "B" \in R("n2"))  \* the invited node reads the real log
\* Witness: the invited node reads the next epoch while holding no block of the first.
NEVER_JoinerReadsPruned ==
  ~(anchor["n2"] # Root /\ "B" \in R("n2") /\ "B0" \notin CpBlocks(held["n2"]))  \* B read, B0 never held
\* Witness: an anchored node has accepted the forged handoff.
NEVER_AnchoredHoldsForgery ==
  \A n \in Nodes : anchor[n] = Root \/ Cp("F", {"a"}) \notin acc[n]  \* an anchored node has accepted the forgery
NEVER_Refused == stopped = {}                                \* an honest seat has refused and stopped
NEVER_RuleBreakKept == \A n \in Nodes : brk[n] = {}          \* a node keeps rule-break evidence
\* Witness: a seat crashed after reserving and before releasing.
NEVER_CrashedBeforeRelease ==
  \A k \in Honest : fin[k] # {} \/ \A b \in rec[k] : <<k, b>> \in sigs  \* a crash between reserving and releasing
\* Witness, as a step: a seat releases a signature while its engine holds
\* nothing, which can only be after a crash, from its record on disk.
NEVER_ReleasesAfterCrash ==
  [][\A k \in Honest : fin[k] = {} => \A b \in Blocks : (<<k, b>> \in sigs' => <<k, b>> \in sigs)]_vars  \* no such step
NEVER_PartialAssembled == \A d \in docs : Certified(d)       \* a document with too few statements exists
NEVER_KeyBroken == broken = {}                               \* a key has broken
NEVER_FinPublished == \A d \in docs : d.kind # "fin"         \* a finalization document has been published
\* Witness: a node accepted one content under two addresses.
NEVER_TwoAddresses ==
  \A n \in Nodes : \A d1, d2 \in acc[n] : d1.block = d2.block => d1.slot = d2.slot  \* same content, two slots
\* Witness: a document with enough weight is rejected after its parent is read.
NEVER_CertifiedRejected == \A n \in Nodes : \A d \in rej[n] : ~Certified(d)  \* a reject that read the parent
\* Witness, as a step: a document that was deferred is judged again when
\* its parent lands, and is rejected then.
NEVER_LateReject == [][\A n \in Nodes : Waiting(n) \cap rej'[n] = {}]_vars  \* deferred before, rejected now
\* Witness, as a step: a node that already accepted a handoff rejects a
\* document naming that handoff as its epoch start.
NEVER_RejectsAfterHandoff ==
  [][\A n \in Nodes : \A d \in rej'[n] \ rej[n] : Base(d.block) \notin CpBlocks(acc[n])]_vars  \* the roster was installed first
\* Witness: ACP holds a document back at a node's door.
NEVER_Parked ==
  \A n \in AcpNodes : \A d \in (docs \cap Sees[n]) \ held[n] : AcpAdmits(n, d)  \* something is parked
====
