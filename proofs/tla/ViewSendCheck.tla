---- MODULE ViewSendCheck ----
\* The story. A node sends a view's output to another node in several messages: the
\* pages of a pull the other node keeps open, or one push for each version a build
\* wrote and each replicator. While they go out, someone gives a source collection of
\* the view a policy. From then on the view's output may hold values that the other
\* node must not see, so the view does not sync any more.
\*
\* What can go wrong: the node looks at its definitions once, when the pull opens or
\* the first push goes out, and sends all the rest on that one answer.
\*
\* What must never happen: more than one message goes out after the policy is there
\* (INV_AtMostOneLate). One may: the node looked just before the policy, and its
\* message was already on its way.
\*
\* Code it models:
\*   crates/surfaces/p2p-adapter/src/view_pull/source.rs  ViewPullNodes::page (Look and Send, a page)
\*   crates/database/db/src/view/pull.rs                  DB::view_pull_page (Look, in the snapshot
\*                                                        the page is read from)
\*   crates/surfaces/p2p-adapter/src/view_push/sender.rs  ViewPusher::send (Look and Send, a push)
EXTENDS Naturals

CONSTANTS
  Messages, \* how many messages there are to send
  Looks     \* "Each": the node looks before each message | "Once" (bug): only before the first

\* One of the two ways to look.
ASSUME Looks \in {"Each", "Once"}

VARIABLES
  policy,  \* a source collection has a policy
  left,    \* how many messages are still to send
  cleared, \* the node has looked, found no policy, and may send the next message
  ended,   \* the node found the policy and sends nothing more
  late     \* how many messages went out after the policy was there

\* Every value a step may change.
vars == <<policy, left, cleared, ended, late>>

\* Every variable holds a value of its kind.
TypeOK ==
  \* Three facts.
  /\ policy \in BOOLEAN /\ cleared \in BOOLEAN /\ ended \in BOOLEAN
  \* Two counts.
  /\ left \in 0..Messages /\ late \in 0..Messages

\* No policy, nothing sent, and the node has not looked.
Init == policy = FALSE /\ left = Messages /\ cleared = FALSE /\ ended = FALSE /\ late = 0

\* Someone gives a source collection a policy, at any moment.
AddPolicy ==
  \* Once.
  /\ ~policy /\ policy' = TRUE
  \* The node is not told.
  /\ UNCHANGED <<left, cleared, ended, late>>

\* The node looks at its definitions before it sends.
Look ==
  \* There is something to send, and the node has no answer to send it on.
  /\ left > 0 /\ ~cleared /\ ~ended
  \* No policy: it may send. A policy: it is over.
  /\ cleared' = ~policy /\ ended' = policy
  \* Looking sends nothing.
  /\ UNCHANGED <<policy, left, late>>

\* The node sends the next message.
Send ==
  \* On the answer it has.
  /\ left > 0 /\ cleared /\ left' = left - 1
  \* The answer is used up, unless the bug keeps it.
  /\ cleared' = (Looks = "Once")
  \* The message is late if the policy is there by now.
  /\ late' = IF policy THEN late + 1 ELSE late
  \* Nothing else changes.
  /\ UNCHANGED <<policy, ended>>

\* Any one of the steps above.
Next == AddPolicy \/ Look \/ Send

\* Start as Init says, take only those steps, and never stop while a step is possible.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* At most the one message already on its way goes out after the policy.
INV_AtMostOneLate == late <= 1
\* Without a policy every message goes out; with one the node stops.
PROP_Ends == <>(left = 0 \/ ended)
====
