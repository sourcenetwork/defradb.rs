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
\* router. Later the router offers it to each subscription of its topic: a
\* subscription whose allow-list does not name the publisher, or whose queue
\* is full, drops it; otherwise it waits in that queue. The router does not
\* look at revocations, so a revocation after pinc accepted a message does not
\* stop the router from queueing it. Last, the embedder takes it out of the
\* queue. A subscription the embedder drops goes with its queue. When the node
\* shuts down, it drops every subscription from its registry and refuses new
\* ones, so a receiver ends once it has taken what its queue held.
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
\*      its receiver would never end - INV_ClosedHoldsNone.
\*
\* Corresponding Rust code:
\*   | Model action | Rust                                                  |
\*   |--------------|-------------------------------------------------------|
\*   | Subscribe    | ApplicationTopics::subscribe in                       |
\*   |              | crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs |
\*   | Unsubscribe  | dropping ApplicationTopicSubscription (Registration's Drop) |
\*   | Publish      | ApplicationTopics::publish, over PincTransport::publish_raw |
\*   | PincAccept   | pinc's revoked-origin check before it emits GossipRawMessage |
\*   | Route        | ApplicationTopics::route and deliver                  |
\*   | Recv         | ApplicationTopicSubscription::recv                    |
\*   | Revoke       | PincTransport::deny_peer                              |
\*   | Close        | ApplicationTopics::close, from Node::shutdown          |
\*   | RevocationGuard | pinc refusing a revoked origin's message (RED: skipped) |
\*   | AllowListGuard  | the allow-list check in deliver (RED: skipped)   |
\*   | SubscriptionGuard | the subscriber lookup by wire topic in deliver (RED: every subscription of the node) |
\*   | QueueGuard   | the bounded channel's try_send in deliver (RED: unbounded) |
\*   | CloseGuard   | close emptying the registry (RED: left in place)      |

EXTENDS Naturals, FiniteSets
\* FiniteSets gives Cardinality.

CONSTANTS Nodes, Topics, Capacity, MaxSent, MaxSubs,
          RevocationGuard, AllowListGuard, SubscriptionGuard, QueueGuard,
          CloseGuard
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
       /\ \A g \in {RevocationGuard, AllowListGuard, SubscriptionGuard, QueueGuard, CloseGuard} :
            g \in BOOLEAN
       \* and every guard is a switch.

Ids == 1..MaxSubs
\* Every subscription gets the next id.

Sub == [node : Nodes, topic : Topics, allowed : SUBSET Nodes, live : BOOLEAN]
\* A subscription: its node, its topic, the publishers it admits, and whether
\* it is in its node's registry.

VARIABLES subs, made, closed, revoked, sent, inflight, handed, queued, delivered
\* subs[i]: subscription i while it is in its node's registry, else NoSub.
\* made: how many subscriptions were made, which numbers each one.
\* closed: the nodes that shut down.
\* revoked: the identities revoked.
\* sent: how many messages were published, which numbers each one.
\* inflight: <<recipient, topic, publisher, number>> the hub carries.
\* handed: <<recipient, topic, publisher, number, revoked>> pinc accepted and
\*   handed to the recipient's router, with whether the publisher was revoked
\*   at that moment.
\* queued[i]: messages waiting in subscription i, not yet taken.
\* delivered[i]: messages subscription i's embedder took.

vars == <<subs, made, closed, revoked, sent, inflight, handed, queued, delivered>>
\* Every variable, for stuttering steps.

NoSub == [node |-> CHOOSE n \in Nodes : TRUE, topic |-> CHOOSE t \in Topics : TRUE,
          allowed |-> {}, live |-> FALSE]
\* The place of a subscription not in any registry.

Live(i) == subs[i].live
\* Whether subscription i is in its node's registry.

Record == [topic : Topics, publisher : Nodes, number : 1..MaxSent,
           listed : BOOLEAN, revoked : BOOLEAN, subscribed : BOOLEAN]
\* A message as queued: its topic, publisher and number, whether the
\* subscription's allow-list named the publisher, whether the publisher was
\* revoked when pinc accepted it, and whether the subscription is to its topic.

TypeOK ==
  \* Every variable holds a value of its kind.
  /\ subs \in [Ids -> Sub]
  /\ made \in 0..MaxSubs
  /\ closed \subseteq Nodes
  /\ revoked \subseteq Nodes
  /\ sent \in 0..MaxSent
  /\ inflight \subseteq Nodes \X Topics \X Nodes \X (1..MaxSent)
  /\ handed \subseteq Nodes \X Topics \X Nodes \X (1..MaxSent) \X BOOLEAN
  /\ queued \in [Ids -> SUBSET Record]
  /\ delivered \in [Ids -> SUBSET Record]

Init ==
  \* No subscriptions, no revocation, nothing carried, queued or taken.
  /\ subs = [i \in Ids |-> NoSub]
  /\ made = 0
  /\ closed = {}
  /\ revoked = {}
  /\ sent = 0
  /\ inflight = {}
  /\ handed = {}
  /\ queued = [i \in Ids |-> {}]
  /\ delivered = [i \in Ids |-> {}]

Subscribe(n, t, publishers) ==
  \* n makes a new subscription to t admitting `publishers`; any admitted peer
  \* is all of Nodes, and the empty set admits no peer. A node that shut down
  \* refuses it.
  /\ made < MaxSubs
  /\ n \notin closed
  /\ made' = made + 1
  /\ subs' = [subs EXCEPT ![made + 1] =
               [node |-> n, topic |-> t, allowed |-> publishers, live |-> TRUE]]
  /\ UNCHANGED <<closed, revoked, sent, inflight, handed, queued, delivered>>

Unsubscribe(i) ==
  \* The embedder drops subscription i, and its queue goes with it. Messages
  \* already carried or handed stay so.
  /\ Live(i)
  /\ subs' = [subs EXCEPT ![i] = NoSub]
  /\ queued' = [queued EXCEPT ![i] = {}]
  /\ UNCHANGED <<made, closed, revoked, sent, inflight, handed, delivered>>

Close(n) ==
  \* n shuts down: every subscription of n leaves its registry. Its queue
  \* stays for its receiver to drain, which then ends.
  /\ n \notin closed
  /\ closed' = closed \cup {n}
  /\ subs' = IF CloseGuard
             THEN [i \in Ids |-> IF Live(i) /\ subs[i].node = n THEN NoSub ELSE subs[i]]
             ELSE subs
  /\ UNCHANGED <<made, revoked, sent, inflight, handed, queued, delivered>>

Revoke(n) ==
  \* n's identity is revoked from this step on.
  /\ revoked' = revoked \cup {n}
  /\ UNCHANGED <<subs, made, closed, sent, inflight, handed, queued, delivered>>

Publish(n, t) ==
  \* n publishes the next message on t; the hub carries it to every node
  \* other than n with a subscription to t.
  /\ sent < MaxSent
  /\ sent' = sent + 1
  /\ inflight' = inflight \cup
       {<<m, t, n, sent + 1>> :
          m \in {p \in Nodes \ {n} : \E i \in Ids : Live(i) /\ subs[i].node = p /\ subs[i].topic = t}}
  /\ UNCHANGED <<subs, made, closed, revoked, handed, queued, delivered>>

PincAccept(m, t, n, k) ==
  \* pinc on m takes message k that n published on t: it drops it when n is
  \* revoked here, and otherwise hands it to m's router.
  /\ <<m, t, n, k>> \in inflight
  /\ inflight' = inflight \ {<<m, t, n, k>>}
  /\ handed' = IF n \notin revoked \/ ~RevocationGuard
               THEN handed \cup {<<m, t, n, k, n \in revoked>>}
               ELSE handed
  /\ UNCHANGED <<subs, made, closed, revoked, sent, queued, delivered>>

Queue(i) == queued[i]
\* What waits in subscription i.

Offered(m, t) ==
  \* The subscriptions m's router offers a message on t: those to t.
  {i \in Ids : Live(i) /\ subs[i].node = m /\ (subs[i].topic = t \/ ~SubscriptionGuard)}

Takes(i, n) ==
  \* Whether subscription i queues n's message: the allow-list names n and
  \* the queue has room, each guard able to be skipped.
  /\ (n \in subs[i].allowed \/ ~AllowListGuard)
  /\ (Cardinality(Queue(i)) < Capacity \/ ~QueueGuard)

Route(m, t, n, k, r) ==
  \* m's router offers message k that n published on t, which pinc accepted
  \* with n revoked or not (r), to each subscription of t in one snapshot of
  \* the registry. It checks no revocation.
  /\ <<m, t, n, k, r>> \in handed
  /\ handed' = handed \ {<<m, t, n, k, r>>}
  /\ queued' = [i \in Ids |->
                 IF i \in Offered(m, t) /\ Takes(i, n)
                 THEN queued[i] \cup
                        {[topic |-> t, publisher |-> n, number |-> k,
                          listed |-> n \in subs[i].allowed,
                          revoked |-> r,
                          subscribed |-> subs[i].topic = t]}
                 ELSE queued[i]]
  /\ UNCHANGED <<subs, made, closed, revoked, sent, inflight, delivered>>

Recv(i, d) ==
  \* Subscription i's embedder takes one queued message; nothing is checked
  \* again here.
  /\ d \in queued[i]
  /\ queued' = [queued EXCEPT ![i] = @ \ {d}]
  /\ delivered' = [delivered EXCEPT ![i] = @ \cup {d}]
  /\ UNCHANGED <<subs, made, closed, revoked, sent, inflight, handed>>

Next ==
  \* Any subscription, shutdown, revocation, publish, acceptance, routing or
  \* receipt may come next.
  \/ \E n \in Nodes, t \in Topics, p \in SUBSET Nodes : Subscribe(n, t, p)
  \/ \E i \in Ids : Unsubscribe(i)
  \/ \E n \in Nodes : Close(n) \/ Revoke(n)
  \/ \E n \in Nodes, t \in Topics : Publish(n, t)
  \/ \E m, n \in Nodes, t \in Topics, k \in 1..MaxSent : PincAccept(m, t, n, k)
  \/ \E h \in handed : Route(h[1], h[2], h[3], h[4], h[5])
  \/ \E i \in Ids : \E d \in queued[i] : Recv(i, d)

Spec == Init /\ [][Next]_vars
\* Start empty and take any step.

Seen(i) == queued[i] \cup delivered[i]
\* Everything subscription i accepted, waiting or taken.

INV_OnlyListed ==
  \* Every queued message came from a publisher the allow-list named.
  \A i \in Ids : \A d \in Seen(i) : d.listed

INV_NotAcceptedWhileRevoked ==
  \* pinc accepted no message while its publisher was revoked here.
  \A i \in Ids : \A d \in Seen(i) : ~d.revoked

INV_OnlySubscribed ==
  \* Every queued message went to a subscription to its topic.
  \A i \in Ids : \A d \in Seen(i) : d.subscribed

INV_QueueBounded ==
  \* No subscription holds more than its capacity.
  \A i \in Ids : Cardinality(Queue(i)) <= Capacity

INV_ClosedHoldsNone ==
  \* A node that shut down holds no subscription in its registry.
  \A i \in Ids : Live(i) => subs[i].node \notin closed

====
