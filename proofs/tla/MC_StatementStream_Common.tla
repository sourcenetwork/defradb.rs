---- MODULE MC_StatementStream_Common ----
\* Two linked receivers can disagree about a missing proof. A third makes a two-hop
\* path, or can be isolated while the other two still exchange evidence. Each config names its outside contact points.
\* With two ingress nodes the cheater can show a different half to each before either hands its half on.
\* Three signed places distinguish repeated positions across domains and separate positions
\* within a domain. Two envelopes and two sibling writes are enough to test false accusations.
EXTENDS StatementStream                                                      \* Use the same signer, receiver and proof rules.

\* The network runs exercise one contested place. The full writer run also varies domain and position.
mcOnePlace == << <<1,1>> >>                                                  \* One shared bucket suffices for split delivery and capacity.
\* Two receivers have one reliable link.
mcLink == [n \in 1..2 |-> {3-n}]                                             \* Nodes 1 and 2 are peers.
\* Messages from the first node must pass through the middle to reach the last.
mcLine == [n \in 1..3 |-> CASE n = 2 -> {1,3} [] OTHER -> {2}]               \* Each endpoint has just one neighbor.
\* Keep the first link and disconnect the third node.
mcPartition == [n \in 1..3 |-> IF n = 3 THEN {} ELSE {3-n}]                  \* Node 3 has no outside or peer input.
\* The isolated receiver never convicts anyone.
IsolatedClear == \A a \in Authors : ~Convicts(held[3],a)                     \* Checked only on the partitioned graph.
\* Negating this invariant exhibits actual conviction, identical nonempty stores and two-hop delivery.
NoSharedConviction == ~(\A n \in Nodes : held[n] = held[1] /\ Convicts(held[n],"cheater")) \* All receivers hold the same evidence.
\* Negating this invariant witnesses a real delivery on the surviving link while the island stays clear.
NoPartitionSpread == ~(Convicts(held[1],"cheater") /\ Convicts(held[2],"cheater") \* The connected pair can both convict.
                        /\ IsolatedClear)                                    \* Node 3 has no evidence against anyone.
\* Negating this invariant shows all honest stream coordinates coexist, as do the two ordinary commits and a restart replay.
NoCompletedReplay == ~(replayed /\ documents = {Sibling(1),Sibling(2)} /\    \* Both sibling writes completed after a genuine resend.
    \E x,y,z \in Bodies(held[1]) : /\ {x.author,y.author,z.author} = {"writer"} \* All three signed statements reached home.
                                  /\ <<x.domain,x.position>> = Slots[1]      \* The first position in the first domain.
                                  /\ <<y.domain,y.position>> = Slots[2]      \* The second position in the same domain.
                                  /\ <<z.domain,z.position>> = Slots[3]      \* The first position in the other domain.
                                  /\ x.payload # y.payload /\ x.payload # z.payload) \* Either missing coordinate check would frame the writer.
\* The keyless observer delivered the honest body in a different wrapper at the second receiver.
NoRewrappedWriter == ~(\E x \in held[2].signed : x.wrap = 1 /\ x.body.author = "writer" \* Only Rewrap delivers wrapper one.
                        /\ Envelope(x.body,0) \in held[1].signed)             \* The writer delivered the original at home.
\* In the delivery-order witness, each receiver gets its own numbered payload alone as its first body.
SplitFirstDeliveries == \A n \in {1,2} : Bodies(held[n]) = {} =>              \* Other runs explore every ordering.
    Bodies(held'[n]) \subseteq {Statement("cheater",Slots[1],n)}               \* The two receivers must start with opposite halves.
\* Two receivers have the same fork bodies but first saw different envelopes for them.
NoSharedBodiesDifferentWraps == ~(Bodies(held[1]) = Bodies(held[2])           \* Compare all signed bodies at the two nodes.
    /\ held[1].signed # held[2].signed                                        \* Their retained delivery envelopes differ.
    /\ \A n \in {1,2} : Convicts(held[n],"cheater"))                          \* Both have reached a positive verdict.
=============================================================================
