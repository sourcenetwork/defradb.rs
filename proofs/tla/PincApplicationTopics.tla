---- MODULE PincApplicationTopics ----
\* The story, in plain words.
\*
\* An embedder subscribes some nodes to application topics, one subscription
\* at a time. Each subscription names who may publish to it: a list of peers,
\* or any admitted peer. A node may hold several subscriptions to one topic,
\* each with its own allow-list and its own queue. Another node publishes a
\* small message on a topic, and the pinc hub carries it to every node
\* subscribed to that topic except its publisher. On the receiving node three
\* things happen one after the other. First pinc accepts it: pinc drops it
\* when its publisher is revoked here, and otherwise hands it to the node's
\* router. Later the router reads its registry once, and after that offers
\* the message to each subscription of its topic that it read there: a
\* subscription whose allow-list does not name the publisher, or whose queue
\* is full, drops it; otherwise it waits in that queue. The router does not
\* look at revocations, so a revocation after pinc accepted a message does not
\* stop the router from queueing it. Last, the embedder takes it out of the
\* queue. A subscription the embedder drops goes with its queue. When the node
\* shuts down, it drops every subscription from its registry, refuses new
\* ones and raises its shutdown signal. The embedder may still hold the handle
\* of a subscription that left the registry: the registry losing it does not
\* end its receiver, since an earlier snapshot of the registry can keep the
\* queue's sending side. Only the signal does: once it is raised and the
\* queue is empty, the receiver ends and closes its queue. The node may shut
\* down between the router's read of the registry and its offer, so the router
\* can still try that queue; the closed receiver refuses the message, and it
\* is dropped. A receiver that ended stays ended: the embedder never takes a
\* message afterwards.
\*
\* Who published a message is the origin pinc verified by its signature before
\* it handed the message to the node; that check is pinc's and is not modelled
\* here. The application namespace is proved by the Lean module
\* `ApplicationTopicName`.
\*
\* What must never happen:
\*   1. a message from a peer the subscription's allow-list does not name is
\*      queued or received - INV_OnlyListed;
\*   2. pinc accepts a message while its publisher is revoked here
\*      - INV_NotAcceptedWhileRevoked;
\*   3. a message is queued for a subscription to another topic
\*      - INV_OnlySubscribed;
\*   4. a subscription holds more messages than its capacity
\*      - INV_QueueBounded;
\*   5. a node that shut down still holds a subscription in its registry, so
\*      a message routed later is queued for it - INV_ClosedHoldsNone;
\*   6. the embedder holds a subscription of a node that shut down, its queue
\*      is empty, and its receiver cannot end - INV_ClosedReceiverEnds;
\*   7. the embedder takes a message from a subscription whose receiver
\*      already ended - INV_EndIsFinal.
\*
\* Corresponding Rust code:
\*   | Model action | Rust                                                  |
\*   |--------------|-------------------------------------------------------|
\*   | Subscribe    | ApplicationTopics::subscribe in                       |
\*   |              | crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs |
\*   | Unsubscribe  | dropping ApplicationTopicSubscription (Registration's Drop) |
\*   | End          | ApplicationTopicSubscription::recv returning None     |
\*   | Publish      | ApplicationTopics::publish, over PincTransport::publish_raw |
\*   | PincAccept   | pinc's revoked-origin check before it emits GossipRawMessage |
\*   | Load         | ApplicationTopics::route and deliver reading one snapshot of the registry |
\*   | Route        | offer, called by deliver with that snapshot           |
\*   | Recv         | ApplicationTopicSubscription::recv and try_recv       |
\*   | Revoke       | PincTransport::deny_peer                              |
\*   | Close        | ApplicationTopics::close (the free function close), from Node::shutdown |
\*   | RevocationGuard | pinc refusing a revoked origin's message (RED: skipped) |
\*   | AllowListGuard  | the allow-list check in offer (RED: skipped)     |
\*   | SubscriptionGuard | the subscriber lookup by wire topic in deliver (RED: every subscription of the node) |
\*   | QueueGuard   | the bounded channel's try_send in offer (RED: unbounded) |
\*   | CloseGuard   | close emptying the registry (RED: left in place)      |
\*   | SignalGuard  | close setting the shared closed event that recv selects on (RED: never set) |
\*   | EndGuard     | recv and try_recv returning nothing once recv has ended (RED: they read the queue again) |

EXTENDS Naturals, FiniteSets
\* FiniteSets gives Cardinality.

CONSTANTS Nodes, Topics, Capacity, MaxSent, MaxSubs,
          RevocationGuard, AllowListGuard, SubscriptionGuard, QueueGuard,
          CloseGuard, SignalGuard, EndGuard
\* Nodes publish and subscribe, Topics are application topic names, Capacity
\* is how many messages one subscription holds, MaxSent bounds how many
\* messages are published in all, MaxSubs how many subscriptions are made in
\* all, and each guard is TRUE as written; each RED configuration turns one
\* off.

ASSUME /\ Cardinality(Nodes) \in 2..3
       \* the examples use two or three nodes;
       /\ Cardinality(Topics) \in 1..2
       \* one or two application topics;
       /\ Capacity \in 1..2
       \* a small queue, so that it can fill;
       /\ MaxSent \in 1..3
       \* a few messages, one more than the queue holds;
       /\ MaxSubs \in 1..3
       \* a few subscriptions, two of them able to share a topic;
       /\ \A g \in {RevocationGuard, AllowListGuard, SubscriptionGuard, QueueGuard, CloseGuard,
                   SignalGuard, EndGuard} :
            g \in BOOLEAN
       \* and every guard is a switch.

Ids == 1..MaxSubs
\* Every subscription gets the next id.

Sub == [node : Nodes, topic : Topics, allowed : SUBSET Nodes, live : BOOLEAN]
\* A subscription: its node, its topic, the publishers it admits, and whether
\* it is in its node's registry. One that a shutdown took out of the registry
\* keeps the rest, since a snapshot read before the shutdown still names it.

VARIABLES subs, held, made, closed, signalled, ended, revoked, sent, inflight, handed,
          loaded, queued, delivered, late
\* subs[i]: subscription i, in its node's registry or taken out of it by a
\*   shutdown; NoSub before it is made and after its handle is dropped.
\* held[i]: the node whose embedder holds subscription i's handle, in a set
\*   of its own, else empty. A handle outlives its registry entry.
\* made: how many subscriptions were made, which numbers each one.
\* closed: the nodes that shut down.
\* signalled: the nodes whose shutdown signal is raised.
\* ended: the subscriptions whose receiver ended.
\* revoked: the identities revoked.
\* sent: how many messages were published, which numbers each one.
\* inflight: <<recipient, topic, publisher, number>> the hub carries.
\* handed: <<recipient, topic, publisher, number, revoked>> pinc accepted and
\*   handed to the recipient's router, with whether the publisher was revoked
\*   at that moment.
\* loaded: <<recipient, topic, publisher, number, revoked, snapshot>> the
\*   recipient's router holds after reading its registry, with the
\*   subscriptions that snapshot offers the message to.
\* queued[i]: messages waiting in subscription i, not yet taken.
\* delivered[i]: messages subscription i's embedder took.
\* late: the subscriptions whose embedder took a message after their
\*   receiver ended.

vars == <<subs, held, made, closed, signalled, ended, revoked, sent, inflight, handed,
          loaded, queued, delivered, late>>
\* Every variable, for stuttering steps.

NoSub == [node |-> CHOOSE n \in Nodes : TRUE, topic |-> CHOOSE t \in Topics : TRUE,
          allowed |-> {}, live |-> FALSE]
\* The place of a subscription not made yet, or dropped by its embedder.

Live(i) == subs[i].live
\* Whether subscription i is in its node's registry.

Held(i) == held[i] # {}
\* Whether the embedder holds subscription i's handle.

Record == [topic : Topics, publisher : Nodes, number : 1..MaxSent,
           listed : BOOLEAN, revoked : BOOLEAN, subscribed : BOOLEAN]
\* A message as queued: its topic, publisher and number, whether the
\* subscription's allow-list named the publisher, whether the publisher was
\* revoked when pinc accepted it, and whether the subscription is to its topic.

TypeOK ==
  \* Every variable holds a value of its kind.
  /\ subs \in [Ids -> Sub]
  /\ held \in [Ids -> {{}} \cup {{n} : n \in Nodes}]
  /\ made \in 0..MaxSubs
  /\ closed \subseteq Nodes
  /\ signalled \subseteq Nodes
  /\ ended \subseteq Ids
  /\ revoked \subseteq Nodes
  /\ sent \in 0..MaxSent
  /\ inflight \subseteq Nodes \X Topics \X Nodes \X (1..MaxSent)
  /\ handed \subseteq Nodes \X Topics \X Nodes \X (1..MaxSent) \X BOOLEAN
  /\ loaded \subseteq Nodes \X Topics \X Nodes \X (1..MaxSent) \X BOOLEAN \X (SUBSET Ids)
  /\ queued \in [Ids -> SUBSET Record]
  /\ delivered \in [Ids -> SUBSET Record]
  /\ late \subseteq Ids

Init ==
  \* No subscriptions, no revocation, nothing carried, queued or taken.
  /\ subs = [i \in Ids |-> NoSub]
  /\ held = [i \in Ids |-> {}]
  /\ made = 0
  /\ closed = {}
  /\ signalled = {}
  /\ ended = {}
  /\ revoked = {}
  /\ sent = 0
  /\ inflight = {}
  /\ handed = {}
  /\ loaded = {}
  /\ queued = [i \in Ids |-> {}]
  /\ delivered = [i \in Ids |-> {}]
  /\ late = {}

Subscribe(n, t, publishers) ==
  \* n makes a new subscription to t admitting `publishers`; any admitted peer
  \* is all of Nodes, and the empty set admits no peer. A node that shut down
  \* refuses it.
  /\ made < MaxSubs
  /\ n \notin closed
  /\ made' = made + 1
  /\ subs' = [subs EXCEPT ![made + 1] =
               [node |-> n, topic |-> t, allowed |-> publishers, live |-> TRUE]]
  /\ held' = [held EXCEPT ![made + 1] = {n}]
  /\ UNCHANGED <<closed, signalled, ended, revoked, sent, inflight, handed, queued, delivered,
                 loaded, late>>

Unsubscribe(i) ==
  \* The embedder drops subscription i's handle: it leaves the registry if it
  \* was still there, and its queue goes with it. Messages already carried or
  \* handed stay so.
  /\ Held(i)
  /\ held' = [held EXCEPT ![i] = {}]
  /\ subs' = [subs EXCEPT ![i] = NoSub]
  /\ queued' = [queued EXCEPT ![i] = {}]
  /\ UNCHANGED <<made, closed, signalled, ended, revoked, sent, inflight, handed, delivered,
                 loaded, late>>

Close(n) ==
  \* n shuts down: every subscription of n leaves its registry and n's
  \* shutdown signal is raised. The handles stay with the embedder, each
  \* queue stays for its receiver to drain, and a snapshot the router read
  \* before still names the subscriptions.
  /\ n \notin closed
  /\ closed' = closed \cup {n}
  /\ subs' = IF CloseGuard
             THEN [i \in Ids |-> IF Live(i) /\ subs[i].node = n
                                 THEN [subs[i] EXCEPT !.live = FALSE]
                                 ELSE subs[i]]
             ELSE subs
  /\ signalled' = IF SignalGuard THEN signalled \cup {n} ELSE signalled
  /\ UNCHANGED <<held, made, ended, revoked, sent, inflight, handed, queued, delivered,
                 loaded, late>>

Revoke(n) ==
  \* n's identity is revoked from this step on.
  /\ revoked' = revoked \cup {n}
  /\ UNCHANGED <<subs, held, made, closed, signalled, ended, sent, inflight, handed, queued,
                 delivered, loaded, late>>

Publish(n, t) ==
  \* n publishes the next message on t; the hub carries it to every node
  \* other than n with a subscription to t.
  /\ sent < MaxSent
  /\ sent' = sent + 1
  /\ inflight' = inflight \cup
       {<<m, t, n, sent + 1>> :
          m \in {p \in Nodes \ {n} : \E i \in Ids : Live(i) /\ subs[i].node = p /\ subs[i].topic = t}}
  /\ UNCHANGED <<subs, held, made, closed, signalled, ended, revoked, handed, queued, delivered,
                 loaded, late>>

PincAccept(m, t, n, k) ==
  \* pinc on m takes message k that n published on t: it drops it when n is
  \* revoked here, and otherwise hands it to m's router.
  /\ <<m, t, n, k>> \in inflight
  /\ inflight' = inflight \ {<<m, t, n, k>>}
  /\ handed' = IF n \notin revoked \/ ~RevocationGuard
               THEN handed \cup {<<m, t, n, k, n \in revoked>>}
               ELSE handed
  /\ UNCHANGED <<subs, held, made, closed, signalled, ended, revoked, sent, queued, delivered,
                 loaded, late>>

Queue(i) == queued[i]
\* What waits in subscription i.

Offered(m, t) ==
  \* The subscriptions m's router offers a message on t: those to t.
  {i \in Ids : Live(i) /\ subs[i].node = m /\ (subs[i].topic = t \/ ~SubscriptionGuard)}

Takes(i, n) ==
  \* Whether subscription i queues n's message: its receiver has not ended,
  \* the allow-list names n, and the queue has room, each guard able to be
  \* skipped.
  /\ (i \notin ended \/ ~EndGuard)
  /\ (n \in subs[i].allowed \/ ~AllowListGuard)
  /\ (Cardinality(Queue(i)) < Capacity \/ ~QueueGuard)

Load(m, t, n, k, r) ==
  \* m's router takes message k that n published on t, which pinc accepted
  \* with n revoked or not (r), and reads one snapshot of its registry: the
  \* subscriptions of t at this moment.
  /\ <<m, t, n, k, r>> \in handed
  /\ handed' = handed \ {<<m, t, n, k, r>>}
  /\ loaded' = loaded \cup {<<m, t, n, k, r, Offered(m, t)>>}
  /\ UNCHANGED <<subs, held, made, closed, signalled, ended, revoked, sent, inflight, queued,
                 delivered, late>>

Route(m, t, n, k, r, s) ==
  \* m's router offers the message to each subscription in the snapshot s it
  \* read, whether or not a shutdown took it out of the registry since; one
  \* whose handle the embedder dropped has no queue left, and one that ended
  \* has a closed queue. It checks no revocation.
  /\ <<m, t, n, k, r, s>> \in loaded
  /\ loaded' = loaded \ {<<m, t, n, k, r, s>>}
  /\ queued' = [i \in Ids |->
                 IF i \in s /\ Held(i) /\ Takes(i, n)
                 THEN queued[i] \cup
                        {[topic |-> t, publisher |-> n, number |-> k,
                          listed |-> n \in subs[i].allowed,
                          revoked |-> r,
                          subscribed |-> subs[i].topic = t]}
                 ELSE queued[i]]
  /\ UNCHANGED <<subs, held, made, closed, signalled, ended, revoked, sent, inflight, handed,
                 delivered, late>>

Recv(i, d) ==
  \* Subscription i's embedder takes one queued message, unless its receiver
  \* already ended; no allow-list or revocation is checked again here.
  /\ Held(i)
  /\ d \in queued[i]
  /\ (i \notin ended \/ ~EndGuard)
  /\ queued' = [queued EXCEPT ![i] = @ \ {d}]
  /\ delivered' = [delivered EXCEPT ![i] = @ \cup {d}]
  /\ late' = IF i \in ended THEN late \cup {i} ELSE late
  /\ UNCHANGED <<subs, held, made, closed, signalled, ended, revoked, sent, inflight, handed,
                 loaded>>

CanEnd(i) ==
  \* Whether subscription i's receiver may end: the embedder holds it, its
  \* queue is empty and its node's shutdown signal is raised. Leaving the
  \* registry is not among the conditions.
  /\ Held(i)
  /\ queued[i] = {}
  /\ held[i] \subseteq signalled

End(i) ==
  \* Subscription i's receiver ends: recv returns nothing more.
  /\ CanEnd(i)
  /\ i \notin ended
  /\ ended' = ended \cup {i}
  /\ UNCHANGED <<subs, held, made, closed, signalled, revoked, sent, inflight, handed, queued,
                 delivered, loaded, late>>

Next ==
  \* Any subscription, shutdown, revocation, publish, acceptance, registry
  \* read, routing, receipt or end of a receiver may come next.
  \/ \E n \in Nodes, t \in Topics, p \in SUBSET Nodes : Subscribe(n, t, p)
  \/ \E i \in Ids : Unsubscribe(i)
  \/ \E n \in Nodes : Close(n) \/ Revoke(n)
  \/ \E n \in Nodes, t \in Topics : Publish(n, t)
  \/ \E m, n \in Nodes, t \in Topics, k \in 1..MaxSent : PincAccept(m, t, n, k)
  \/ \E h \in handed : Load(h[1], h[2], h[3], h[4], h[5])
  \/ \E l \in loaded : Route(l[1], l[2], l[3], l[4], l[5], l[6])
  \/ \E i \in Ids : \E d \in queued[i] : Recv(i, d)
  \/ \E i \in Ids : End(i)

Spec == Init /\ [][Next]_vars
\* Start empty and take any step.

Seen(i) == queued[i] \cup delivered[i]
\* Everything subscription i accepted, waiting or taken.

INV_OnlyListed ==
  \* Every queued message came from a publisher the allow-list named.
  \A i \in Ids : \A d \in Seen(i) : d.listed

INV_NotAcceptedWhileRevoked ==
  \* pinc accepted no message while its publisher was revoked here.
  \* No record waiting for its registry read was accepted from a revoked
  \* publisher.
  /\ \A h \in handed : ~h[5]
  \* No loaded record was accepted from a revoked publisher.
  /\ \A l \in loaded : ~l[5]
  \* No queued or taken message came from a publisher revoked at acceptance.
  /\ \A i \in Ids : \A d \in Seen(i) : ~d.revoked

INV_OnlySubscribed ==
  \* Every queued message went to a subscription to its topic.
  \A i \in Ids : \A d \in Seen(i) : d.subscribed

INV_QueueBounded ==
  \* No subscription holds more than its capacity.
  \A i \in Ids : Cardinality(Queue(i)) <= Capacity

INV_ClosedHoldsNone ==
  \* A node that shut down holds no subscription in its registry.
  \A i \in Ids : Live(i) => subs[i].node \notin closed

INV_ClosedReceiverEnds ==
  \* A held subscription of a node that shut down can end once its queue is
  \* empty.
  \A i \in Ids : Held(i) /\ held[i] \subseteq closed /\ queued[i] = {} => CanEnd(i)

INV_EndIsFinal ==
  \* No embedder took a message after its subscription's receiver ended.
  late = {}

====
