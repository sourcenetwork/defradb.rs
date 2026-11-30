---- MODULE PincApplicationTopics ----
\* The story, in plain words.
\*
\* An embedder subscribes some nodes to application topics and publishes a
\* small message on one. The pinc hub pushes the message to every subscriber
\* except its publisher. The subscriber must learn who published the message.
\*
\* A node's identity can be revoked. Once revoked, none of that identity's
\* messages may newly reach a subscriber, even if the hub already queued one.
\*
\* The application namespace itself is separate from DefraDB's topics. That
\* string encoding is proved by the Lean module `ApplicationTopicName`.
\*
\* What must never happen:
\*   1. a message from a revoked publisher reaches a subscriber
\*      - INV_RevokedNotDelivered;
\*   2. a message reaches a node not subscribed to its topic
\*      - INV_OnlySubscribed;
\*   3. a delivered message loses its publisher attribution
\*      - INV_PublisherAttributed.
\*
\* Corresponding Rust code:
\*   | Model action | Rust                                                  |
\*   |--------------|-------------------------------------------------------|
\*   | Subscribe    | ApplicationTopics::subscribe in                       |
\*   |              | crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs |
\*   | Publish      | ApplicationTopics::publish, over PincTransport::publish_raw |
\*   | Deliver      | ApplicationTopics::route and ApplicationTopics::deliver |
\*   | Revoke       | PincTransport::deny_peer and PincTransport::is_peer_revoked |
\*   | RevocationGuard | the `is_peer_revoked` branch in ApplicationTopics::route (RED: skipped) |
\*   | SubscriptionGuard | the subscriber map lookup in ApplicationTopics::deliver (RED: arbitrary nodes) |
\*   | Delivery     | ApplicationTopicMessage { topic, publisher, payload } |

EXTENDS Naturals, FiniteSets
\* FiniteSets gives SUBSET and Cardinality.

CONSTANTS Nodes, Topics, RevocationGuard, SubscriptionGuard
\* Nodes are publishers and subscribers, Topics are application topic names,
\* and the two guards are TRUE as written; each RED config turns one off.

ASSUME /\ Cardinality(Nodes) \in 2..3
       \* the examples use two or three nodes;
       /\ Cardinality(Topics) \in 1..2
       \* and one or two application topics;
       /\ RevocationGuard \in BOOLEAN /\ SubscriptionGuard \in BOOLEAN
       \* both guards are switches.

VARIABLES subscribed, revoked, inflight, delivered
\* subscribed[n] is the set of topics node n subscribed to. revoked is the set
\* of identities revoked. inflight holds <<recipient, topic, publisher>>.
\* delivered[n] holds the messages node n's subscriber got.

vars == <<subscribed, revoked, inflight, delivered>>
\* Every variable, for stuttering steps.

Delivery == [topic : Topics, publisher : Nodes, revoked : BOOLEAN, subscribed : BOOLEAN]
\* A delivered message keeps its topic and publisher, and records whether the
\* publisher was revoked and the recipient was subscribed at delivery time.

TypeOK ==
  \* Every variable holds a value of its kind.
  /\ subscribed \in [Nodes -> SUBSET Topics]
  /\ revoked \subseteq Nodes
  /\ inflight \subseteq Nodes \X Topics \X Nodes
  /\ delivered \in [Nodes -> SUBSET Delivery]

Init ==
  \* No subscriptions, no revoked identity, no message sent or delivered.
  /\ subscribed = [n \in Nodes |-> {}]
  /\ revoked = {}
  /\ inflight = {}
  /\ delivered = [n \in Nodes |-> {}]

Subscribe(n, t) ==
  \* n subscribes to application topic t.
  /\ n \in Nodes /\ t \in Topics
  /\ subscribed' = [subscribed EXCEPT ![n] = @ \cup {t}]
  /\ UNCHANGED <<revoked, inflight, delivered>>

Unsubscribe(n, t) ==
  \* n leaves application topic t. Messages already in flight stay in flight.
  /\ n \in Nodes /\ t \in Topics
  /\ subscribed' = [subscribed EXCEPT ![n] = @ \ {t}]
  /\ UNCHANGED <<revoked, inflight, delivered>>

Revoke(n) ==
  \* n's identity is revoked after this step.
  /\ n \in Nodes
  /\ revoked' = revoked \cup {n}
  /\ UNCHANGED <<subscribed, inflight, delivered>>

Publish(n, t) ==
  \* n publishes one message on t. The hub queues it for every subscriber of
  \* t except n itself.
  /\ n \in Nodes /\ t \in Topics
  /\ inflight' = inflight \cup
       {<<m, t, n>> : m \in {p \in Nodes \ {n} : t \in subscribed[p]}}
  /\ UNCHANGED <<subscribed, revoked, delivered>>

Deliver(m, t, n) ==
  \* m's endpoint handles the message n published on t. It is dropped when n
  \* is revoked (RED: not checked) or when m is not subscribed (RED: not
  \* checked); otherwise it reaches m's subscriber with its attribution.
  /\ <<m, t, n>> \in inflight
  /\ inflight' = inflight \ {<<m, t, n>>}
  /\ delivered' = IF (n \notin revoked \/ ~RevocationGuard)
                    /\ (t \in subscribed[m] \/ ~SubscriptionGuard)
                  THEN [delivered EXCEPT ![m] = @ \cup
                         {[topic |-> t, publisher |-> n,
                           revoked |-> n \in revoked,
                           subscribed |-> t \in subscribed[m]]}]
                  ELSE delivered
  /\ UNCHANGED <<subscribed, revoked>>

Next ==
  \* Any subscription, revocation, publish or delivery may happen next.
  \/ \E n \in Nodes, t \in Topics : Subscribe(n, t) \/ Unsubscribe(n, t) \/ Publish(n, t)
  \/ \E n \in Nodes : Revoke(n)
  \/ \E m, n \in Nodes, t \in Topics : Deliver(m, t, n)

Spec == Init /\ [][Next]_vars
\* Start empty and take any step.

INV_RevokedNotDelivered ==
  \* No delivered message came from a publisher revoked at delivery time.
  \A n \in Nodes : \A d \in delivered[n] : ~d.revoked

INV_OnlySubscribed ==
  \* Every delivered message went to a node subscribed to its topic.
  \A n \in Nodes : \A d \in delivered[n] : d.subscribed

INV_PublisherAttributed ==
  \* Every delivered message names a publisher node.
  \A n \in Nodes : \A d \in delivered[n] : d.publisher \in Nodes

====
