---- MODULE PincApplicationTopics ----
\* The story, in plain words.
\*
\* An embedder subscribes some nodes to application topics. Each subscription
\* names who may publish to it: a list of peers, or any admitted peer. Another
\* node publishes a small message on a topic, and the pinc hub carries it to
\* every subscriber except its publisher. On the receiving node two things
\* happen one after the other. First the message is accepted: pinc drops it
\* when its publisher is revoked here, and the node's router drops it when the
\* subscription's allow-list does not name the publisher, or when the
\* subscription's queue is full; otherwise it waits in that queue. Later the
\* embedder takes it out of the queue. A revocation between those two steps
\* does not call back a message already queued.
\*
\* Who published a message is the origin pinc verified by its signature before
\* it handed the message to the node; that check is pinc's and is not modelled
\* here. The application namespace is proved by the Lean module
\* `ApplicationTopicName`.
\*
\* What must never happen:
\*   1. a message from a peer the subscription's allow-list does not name is
\*      queued or received - INV_OnlyListed;
\*   2. a message is accepted while its publisher is revoked here
\*      - INV_NotAcceptedWhileRevoked;
\*   3. a message is queued for a node not subscribed to its topic
\*      - INV_OnlySubscribed;
\*   4. a subscription holds more messages than its capacity
\*      - INV_QueueBounded.
\*
\* Corresponding Rust code:
\*   | Model action | Rust                                                  |
\*   |--------------|-------------------------------------------------------|
\*   | Subscribe    | ApplicationTopics::subscribe in                       |
\*   |              | crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs |
\*   | Unsubscribe  | dropping ApplicationTopicSubscription (Registration::remove) |
\*   | Publish      | ApplicationTopics::publish, over PincTransport::publish_raw |
\*   | Accept       | pinc's revoked-origin check, then ApplicationTopics::route and deliver |
\*   | Recv         | ApplicationTopicSubscription::recv                    |
\*   | Revoke       | PincTransport::deny_peer                              |
\*   | RevocationGuard | pinc refusing a revoked origin's message (RED: skipped) |
\*   | AllowListGuard  | the allow-list check in deliver (RED: skipped)   |
\*   | SubscriptionGuard | the subscriber lookup in deliver (RED: arbitrary nodes) |
\*   | QueueGuard   | the bounded channel's try_send in deliver (RED: unbounded) |

EXTENDS Naturals, FiniteSets
\* FiniteSets gives Cardinality.

CONSTANTS Nodes, Topics, Capacity, MaxSent,
          RevocationGuard, AllowListGuard, SubscriptionGuard, QueueGuard
\* Nodes publish and subscribe, Topics are application topic names, Capacity
\* is how many messages one subscription holds, MaxSent bounds how many
\* messages are published in all, and each guard is TRUE as written; each RED
\* configuration turns one off.

ASSUME /\ Cardinality(Nodes) \in 2..3
       \* the examples use two or three nodes;
       /\ Cardinality(Topics) \in 1..2
       \* one or two application topics;
       /\ Capacity \in 1..2
       \* a small queue, so that it can fill;
       /\ MaxSent \in 1..3
       \* a few messages, one more than the queue holds;
       /\ \A g \in {RevocationGuard, AllowListGuard, SubscriptionGuard, QueueGuard} : g \in BOOLEAN
       \* and every guard is a switch.

VARIABLES subscribed, allowed, revoked, sent, inflight, queued, delivered
\* subscribed[n]: the topics node n subscribed to.
\* allowed[n][t]: the publishers node n's subscription to t admits.
\* revoked: the identities revoked.
\* sent: how many messages were published, which numbers each one.
\* inflight: <<recipient, topic, publisher, number>> the hub carries.
\* queued[n]: messages accepted for node n, not yet taken by its embedder.
\* delivered[n]: messages node n's embedder took.

vars == <<subscribed, allowed, revoked, sent, inflight, queued, delivered>>
\* Every variable, for stuttering steps.

Record == [topic : Topics, publisher : Nodes, number : 1..MaxSent,
           listed : BOOLEAN, revoked : BOOLEAN, subscribed : BOOLEAN]
\* A message as accepted: its topic, publisher and number, and whether at acceptance
\* the allow-list named the publisher, the publisher was revoked, and the
\* recipient was subscribed.

TypeOK ==
  \* Every variable holds a value of its kind.
  /\ subscribed \in [Nodes -> SUBSET Topics]
  /\ allowed \in [Nodes -> [Topics -> SUBSET Nodes]]
  /\ revoked \subseteq Nodes
  /\ sent \in 0..MaxSent
  /\ inflight \subseteq Nodes \X Topics \X Nodes \X (1..MaxSent)
  /\ queued \in [Nodes -> SUBSET Record]
  /\ delivered \in [Nodes -> SUBSET Record]

Init ==
  \* No subscriptions, no revocation, nothing carried, queued or taken.
  /\ subscribed = [n \in Nodes |-> {}]
  /\ allowed = [n \in Nodes |-> [t \in Topics |-> {}]]
  /\ revoked = {}
  /\ sent = 0
  /\ inflight = {}
  /\ queued = [n \in Nodes |-> {}]
  /\ delivered = [n \in Nodes |-> {}]

Subscribe(n, t, publishers) ==
  \* n subscribes to t admitting `publishers`; any admitted peer is all of
  \* Nodes, and the empty set admits no peer.
  /\ subscribed' = [subscribed EXCEPT ![n] = @ \cup {t}]
  /\ allowed' = [allowed EXCEPT ![n][t] = publishers]
  /\ UNCHANGED <<revoked, sent, inflight, queued, delivered>>

Unsubscribe(n, t) ==
  \* n drops its subscription to t. Messages already carried stay carried.
  /\ subscribed' = [subscribed EXCEPT ![n] = @ \ {t}]
  /\ UNCHANGED <<allowed, revoked, sent, inflight, queued, delivered>>

Revoke(n) ==
  \* n's identity is revoked from this step on.
  /\ revoked' = revoked \cup {n}
  /\ UNCHANGED <<subscribed, allowed, sent, inflight, queued, delivered>>

Publish(n, t) ==
  \* n publishes the next message on t; the hub carries it to every
  \* subscriber of t except n itself.
  /\ sent < MaxSent
  /\ sent' = sent + 1
  /\ inflight' = inflight \cup
       {<<m, t, n, sent + 1>> : m \in {p \in Nodes \ {n} : t \in subscribed[p]}}
  /\ UNCHANGED <<subscribed, allowed, revoked, queued, delivered>>

Queue(m, t) == {d \in queued[m] : d.topic = t}
\* What waits in node m's subscription to t.

Accepts(m, t, n) ==
  \* Whether m's node queues n's message on t, each guard able to be skipped:
  \* the publisher is not revoked here, the allow-list names it, m is
  \* subscribed, and the queue has room.
  /\ (n \notin revoked \/ ~RevocationGuard)
  /\ (n \in allowed[m][t] \/ ~AllowListGuard)
  /\ (t \in subscribed[m] \/ ~SubscriptionGuard)
  /\ (Cardinality(Queue(m, t)) < Capacity \/ ~QueueGuard)

Accept(m, t, n, k) ==
  \* m's node handles message k that n published on t: it is queued with
  \* what held at this moment, or dropped.
  /\ <<m, t, n, k>> \in inflight
  /\ inflight' = inflight \ {<<m, t, n, k>>}
  /\ queued' = IF Accepts(m, t, n)
               THEN [queued EXCEPT ![m] = @ \cup
                      {[topic |-> t, publisher |-> n, number |-> k,
                        listed |-> n \in allowed[m][t],
                        revoked |-> n \in revoked,
                        subscribed |-> t \in subscribed[m]]}]
               ELSE queued
  /\ UNCHANGED <<subscribed, allowed, revoked, sent, delivered>>

Recv(m, d) ==
  \* m's embedder takes one queued message; nothing is checked again here.
  /\ d \in queued[m]
  /\ queued' = [queued EXCEPT ![m] = @ \ {d}]
  /\ delivered' = [delivered EXCEPT ![m] = @ \cup {d}]
  /\ UNCHANGED <<subscribed, allowed, revoked, sent, inflight>>

Next ==
  \* Any subscription, revocation, publish, acceptance or receipt may come next.
  \/ \E n \in Nodes, t \in Topics, p \in SUBSET Nodes : Subscribe(n, t, p)
  \/ \E n \in Nodes, t \in Topics : Unsubscribe(n, t) \/ Publish(n, t)
  \/ \E n \in Nodes : Revoke(n)
  \/ \E m, n \in Nodes, t \in Topics, k \in 1..MaxSent : Accept(m, t, n, k)
  \/ \E m \in Nodes : \E d \in queued[m] : Recv(m, d)

Spec == Init /\ [][Next]_vars
\* Start empty and take any step.

Seen(n) == queued[n] \cup delivered[n]
\* Everything node n accepted, waiting or taken.

INV_OnlyListed ==
  \* Every accepted message came from a publisher the allow-list named.
  \A n \in Nodes : \A d \in Seen(n) : d.listed

INV_NotAcceptedWhileRevoked ==
  \* No message was accepted while its publisher was revoked here.
  \A n \in Nodes : \A d \in Seen(n) : ~d.revoked

INV_OnlySubscribed ==
  \* Every accepted message went to a node subscribed to its topic.
  \A n \in Nodes : \A d \in Seen(n) : d.subscribed

INV_QueueBounded ==
  \* No subscription holds more than its capacity.
  \A n \in Nodes, t \in Topics : Cardinality(Queue(n, t)) <= Capacity

====
