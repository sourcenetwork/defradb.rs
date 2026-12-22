--------------------------- MODULE StartTopicJoin ---------------------------
\* The story, in plain words.
\*
\* A node joins a few topics while it starts: the KMS's three and the two
\* default ones. Each join waits for a hub to confirm it, and fails after
\* twelve seconds with none (PincJoinConfirm.tla). A hub may be down while
\* the node starts. The KMS's topics used to fail the whole start then, and a
\* failed default topic was never joined again.
\*
\* Now the start tries each topic once and goes on. A topic that failed gets
\* a retry of its own in the background, which ends once the topic is joined
\* or the node shuts down.
\*
\* Who acts:
\*   * the start: tries every topic, then starts the node;
\*   * the retries: one per failed topic;
\*   * the hub: goes down and comes back;
\*   * the operator: shuts the node down.
\*
\* What must never happen:
\*   1. the start is refused because no hub answers - INV_StartNotRefused;
\*   2. a node that started and runs has a topic that is neither joined nor
\*      being retried - INV_NoTopicLost;
\*   3. a retry outlives the node - INV_NoRetryAfterStop.
\* What must happen: once the hub stays up, every topic of a running node is
\* joined - EventuallyJoined.
\*
\* Correspondence with the Rust code:
\*
\*   | Model      | Rust                                                        |
\*   |------------|-------------------------------------------------------------|
\*   | Try        | SyncCoordinator::join_start_topics, one topic's first try   |
\*   | Started    | the same returning, as PincPeer::assemble goes on           |
\*   | Retry      | SyncCoordinator::retry_start_topic's loop, one more try     |
\*   | Stop       | SyncCoordinator::shutdown, which the loop races             |
\*   | HubToggle  | the hub's process, outside this repository                  |
\*
\* The first two are in
\* crates/database/p2p/src/sync/coordinator/subscriptions/start_topics.rs.
\*
\* Gaps, explained:
\*   * A joined topic stays joined here: pinc keeps a join across a hub's
\*     restart and tells the hub again.
\*   * Time is not modeled: the backoff between tries is any delay.

EXTENDS Naturals

CONSTANTS Topics, MaxDowns, FailFast, RetryFailed, StopEndsRetry
\* Topics: the topics joined at start. MaxDowns: how often the hub may go
\* down. FailFast is FALSE and the other two are TRUE as the code is written;
\* each RED turns one the other way.

ASSUME /\ MaxDowns \in Nat
       \* a budget is a count;
       /\ \A b \in {FailFast, RetryFailed, StopEndsRetry} : b \in BOOLEAN
       \* and every switch is on or off.

VARIABLES hubUp, downs, node, topic
\* hubUp: a hub answers. downs: how often it went down. node: where the node
\* is. topic: where each topic is.

vars == <<hubUp, downs, node, topic>>
\* Every variable, for the stuttering steps.

TypeOK ==
  \* Every variable holds a value of its kind.
  /\ hubUp \in BOOLEAN /\ downs \in 0..MaxDowns
  \* the hub;
  /\ node \in {"starting", "refused", "running", "stopped"}
  \* the node;
  /\ topic \in [Topics -> {"untried", "joined", "retrying", "lost"}]
  \* and each topic.

Init ==
  \* The node starts with a hub that is up or down, and no topic tried.
  /\ hubUp \in BOOLEAN /\ downs = 0
  /\ node = "starting"
  /\ topic = [t \in Topics |-> "untried"]

Try(t) ==
  \* The start tries t once: a hub that answers confirms the join. Without
  \* one the topic gets a retry (RED: it is lost, or the start is refused).
  /\ node = "starting" /\ topic[t] = "untried"
  /\ topic' = [topic EXCEPT ![t] = IF hubUp THEN "joined"
                                   ELSE IF RetryFailed THEN "retrying"
                                   ELSE "lost"]
  /\ node' = IF ~hubUp /\ FailFast THEN "refused" ELSE node
  /\ UNCHANGED <<hubUp, downs>>

Started ==
  \* Every topic was tried: the node runs.
  /\ node = "starting" /\ \A t \in Topics : topic[t] # "untried"
  /\ node' = "running"
  /\ UNCHANGED <<hubUp, downs, topic>>

Retry(t) ==
  \* One more try of a failed topic. A try without a hub changes nothing.
  /\ node \in {"starting", "running"} /\ topic[t] = "retrying" /\ hubUp
  /\ topic' = [topic EXCEPT ![t] = "joined"]
  /\ UNCHANGED <<hubUp, downs, node>>

Stop ==
  \* The node shuts down, which ends every retry (RED: they go on).
  /\ node = "running"
  /\ node' = "stopped"
  /\ topic' = [t \in Topics |->
                 IF topic[t] = "retrying" /\ StopEndsRetry THEN "lost" ELSE topic[t]]
  /\ UNCHANGED <<hubUp, downs>>

HubDown ==
  \* The hub goes down, a bounded number of times.
  /\ hubUp /\ downs < MaxDowns
  /\ hubUp' = FALSE /\ downs' = downs + 1
  /\ UNCHANGED <<node, topic>>

HubBack ==
  \* The hub comes back.
  /\ ~hubUp
  /\ hubUp' = TRUE
  /\ UNCHANGED <<downs, node, topic>>

Next ==
  \* One of them acts.
  \/ \E t \in Topics : Try(t) \/ Retry(t)
  \/ Started \/ Stop \/ HubDown \/ HubBack

Fairness ==
  \* The start and every retry go on, and a hub that is down comes back.
  /\ \A t \in Topics : WF_vars(Try(t)) /\ WF_vars(Retry(t))
  /\ WF_vars(Started) /\ WF_vars(HubBack)

Spec == Init /\ [][Next]_vars /\ Fairness
\* The node's whole life.

INV_StartNotRefused == node # "refused"
\* No hub answering never refuses the start.

INV_NoTopicLost ==
  \* A running node has each topic joined or being retried.
  node = "running" => \A t \in Topics : topic[t] \in {"joined", "retrying"}

INV_NoRetryAfterStop ==
  \* A stopped node retries nothing.
  node = "stopped" => \A t \in Topics : topic[t] # "retrying"

EventuallyJoined ==
  \* Every topic is joined in the end, unless the node stopped first.
  <>(node = "stopped" \/ \A t \in Topics : topic[t] = "joined")

=============================================================================
