---- MODULE ViewEligibility ----
\* The story. In the first release of view sync, only a view over public
\* sources may travel between nodes: a view with no policy, none of whose
\* source collections (read by its query directly, through a relation, or
\* through a migration) has a policy. Until every scope's sync is built, the
\* view must also be Single scope: one output group per source document. The
\* scope comes from the view's active definition, so a node that activates a
\* definition of another scope stops syncing the view, as a policy stops it.
\* Encrypted source documents do not decide
\* anything here: every view skips them on every node. Policies are local:
\* they are never carried in a synced definition block, so each node decides
\* a view's eligibility from its own definitions, and two nodes can disagree
\* about the same view.
\*
\* Who acts:
\*   - each node, which maintains the view and writes new versions of it
\*     whatever its eligibility (local maintenance is unaffected);
\*   - each node's send paths: a direct push to a replicator, a broadcast on
\*     the view's topic, a pull answer or a deferred group fetch, and the
\*     retry replay of a direct push; here a "direct" send stands for a push,
\*     which leaves a retry marker and gets a reply, a "broadcast" for a topic
\*     message, which gets none, and a "pull" for an answer to a pull or fetch;
\*   - the network, which can lose a direct push, leaving its marker for the
\*     replay;
\*   - each node's admission, which takes a received version or refuses it,
\*     answering a direct push with ViewNotSyncable (a final answer: the
\*     sender clears its marker) and dropping a broadcast;
\*   - a user, who activates a new version of a source collection that adds
\*     a policy, or one that removes it, or a new version of the view's own
\*     definition whose scope is not Single, or is Single again. From the commit that makes the view
\*     ineligible on a node, it is neither sent nor taken there, the node
\*     unsubscribes from the view's topic and logs once, naming the view and
\*     the reason; its retry markers stay, and replays skip them. From the
\*     commit that makes it eligible again, the node resubscribes and sends
\*     and takes it again; the kept markers are replayed;
\*   - a user, who truncates the view on a node, or sets its storage to
\*     OnDemand there. This is a second gate beside the policies: it is local
\*     too, and it closes from that commit, with the same effect on every
\*     path. It does not open when the user asks for a build (a refresh, or
\*     storage set back to a stored setting) but in the commit that completes
\*     that build. Until then the one thing the node takes is the answer to
\*     its own build's full pull, which is how a view-only peer builds.
\*
\* Until admission on maintaining nodes is built, only a view-only peer takes
\* versions from peers: a node that maintains the view (it holds every
\* source and writes the view itself) refuses a direct push with
\* ViewMaintainedHere, drops a broadcast and takes no pull answer, so it serves
\* only what it writes. A view-only peer writes nothing and takes as before.
\*
\* What must never happen: a maintaining node takes a version another node
\* wrote while that limit holds; a node sends (a push, broadcast, replay, pull or
\* fetch answer) a version of a view that is not eligible on it at the time of
\* the send, or admits one that is not eligible on it at the time of the
\* admission, even when the other node holds the view eligible; a node's
\* subscription disagrees with its eligibility after a commit (a view that is
\* truncated, OnDemand or still building after either counts as not eligible); a node logs
\* the same change twice; a sender drops a retry marker without an answer
\* from the receiver. And what was sent before stays sent: a node never drops
\* versions it already holds because the view became ineligible.
\*
\* What it leaves out: what a truncate or OnDemand removes locally and how the
\* build runs (ViewGeneration, ViewSwitch), a refresh of a view that is synced
\* already, which closes no gate, and log lines for the second gate.
\*
\* Code it models (planned code is marked so; the rest exists today and changes):
\*   crates/database/p2p/src/sync/receive_gate.rs   ArrivalRefusal (the ViewNotSyncable and
\*                                                  ViewMaintainedHere refusals)
\*   crates/surfaces/p2p-adapter/src/retry.rs       run_retry_pass (the replay, which skips an
\*                                                  ineligible view and keeps its markers)
\*   crates/surfaces/p2p-adapter/src/peer.rs        add_p2p_collections, add_replicator (the refusal
\*                                                  to add an ineligible view, naming the reason,
\*                                                  a policy or a scope that does not sync yet)
\*   crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version (the commit
\*                                                  that makes a view ineligible or eligible again,
\*                                                  and the one that activates an OnDemand version)
\*   crates/database/db/src/collection/ops/truncate/ (the truncate of a view, which sets the mark)
\*   crates/database/views/src/eligibility/mod.rs  view_sync_eligibility (decides from this node's
\*                                                  own definitions: the view, every source through
\*                                                  the query, relations and source views, and the
\*                                                  active definition's scope, from views::grouping,
\*                                                  the query's shape and the lens modules'
\*                                                  shared_state exports; then OnDemand, then the
\*                                                  truncated mark)
\*   crates/database/views/src/eligibility/watch.rs SyncWatch::observe (logs once when a commit
\*                                                  makes a view ineligible by its definitions)
\*   crates/database/db/src/view/sync_eligibility.rs DB::view_sync_refusal, DB::observe_view_sync
\*   crates/surfaces/p2p-adapter/src/transport_doc_pusher.rs refuse_unsyncable_views,
\*                                                  refuse_unsyncable_view_pull (the add and
\*                                                  SyncDocuments refusals), without_unsyncable_views
\*                                                  (a replicator set for every collection leaves out
\*                                                  each view a named add would refuse, so it is never
\*                                                  sent there; the send check still guards every send)
\*   crates/database/views/src/sync/maintained.rs  taking_generations, maintained_here (HeldBack:
\*                                                  only a switch's generation, and the output a
\*                                                  switch is replacing, takes other nodes' versions;
\*                                                  a pull's target and admission read them)
\*   crates/database/db/src/view/pull.rs            DB::view_to_pull (the node's role for a pull)
\*   crates/surfaces/p2p-adapter/src/pinc.rs        sync_documents (SyncDocuments of a view this
\*                                                  node maintains fails)
\*   crates/database/views/src/sync/arrival.rs     Arrival::verdict (the receive gate's verdict)
\*   crates/database/db/src/view/push.rs           DB::view_versions_send (the push and broadcast
\*                                                  send check: an ineligible view sends nothing),
\*                                                  DB::view_push_arrival (the receive gate's
\*                                                  inputs, read on one snapshot)
\*   crates/surfaces/p2p-adapter/src/view_push/receiver.rs ViewPushReceiver::receive,
\*                                                  receive_broadcast, refusal_of (a direct push
\*                                                  refused, a broadcast dropped)
\*   crates/surfaces/p2p-adapter/src/view_push/sender.rs ViewPusher::subscribe_views (the view's
\*                                                  topic, subscribed with its P2P collection)
\* Planned code, named by module path as no file exists yet:
\*   planned: p2p::sync::view_push (the deferred group fetch's send check)
\*   planned: p2p::sync::view_admit (the admission check)
\*   planned: p2p::sync::view_topic (unsubscribing and resubscribing at the activating commit)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Nodes,        \* the nodes that hold the view
  W,            \* how many versions each node writes
  Activations,  \* how many source versions that add or remove a policy may be activated
  Disagree,     \* "On": the last node's related source has a policy from the start |
                \* "Scope": the last node's active view definition is not Single scope from the start |
                \* "Off": all agree
  Check,        \* "AsItRuns": every send and admission checks eligibility as it runs |
                \* "AtSubscribe" (bug): the node decided once, when it first subscribed
  Sides,        \* "Both": sender and receiver each check | "SenderOnly" (bug): the receiver does not
  Reach,        \* "All": the check reads every source through the query, relations and migrations |
                \* "DirectOnly" (bug): it reads the view, its direct source and its scope only
  ScopeCheck,   \* "On": the check reads the active definition's scope | "Off" (bug): it ignores the scope
  Logging,      \* "Once": a node logs once when the view becomes ineligible | "Every" (bug): on each refusal too
  Keep,         \* "On": what a node holds stays | "Purge" (bug): it drops received versions on becoming ineligible
  Resume,       \* "On": the commit that makes the view eligible again resubscribes | "Off" (bug): it does not
  Markers,      \* "Keep": an ineligible sender keeps its retry markers | "Drop" (bug): it drops them
  Closes,       \* how many times a user may truncate the view or set it to OnDemand
  GateCheck,    \* "Both": sends and admissions each read the second gate |
                \* "AdmitOnly" (bug): the send paths read the policies only |
                \* "SendOnly" (bug): the admission reads the policies only
  OpensAt,      \* "BuildDone": the gate opens when the build completes | "BuildStart" (bug): when it starts
  Maintainers,  \* the nodes that maintain the view and write it; the others are view-only peers,
                \* which write nothing
  MaintainerTakes, \* "No": the limit, a maintaining node takes no other node's versions |
                   \* "Yes": the limit lifted, every node takes as eligibility allows
  MaintainerCheck  \* "On": admission reads whether the node maintains the view |
                   \* "Off" (bug): it does not, so a maintaining node takes under the limit

\* Every constant takes one of its allowed values.
ASSUME W \in Nat /\ Activations \in Nat /\ Disagree \in {"On", "Scope", "Off"}
ASSUME ScopeCheck \in {"On", "Off"}
ASSUME Check \in {"AsItRuns", "AtSubscribe"} /\ Sides \in {"Both", "SenderOnly"}
ASSUME Reach \in {"All", "DirectOnly"} /\ Logging \in {"Once", "Every"} /\ Keep \in {"On", "Purge"}
ASSUME Resume \in {"On", "Off"} /\ Markers \in {"Keep", "Drop"}
ASSUME Closes \in Nat /\ GateCheck \in {"Both", "AdmitOnly", "SendOnly"}
ASSUME OpensAt \in {"BuildDone", "BuildStart"}
ASSUME Maintainers \subseteq Nodes /\ MaintainerTakes \in {"No", "Yes"} /\ MaintainerCheck \in {"On", "Off"}

\* What a view's eligibility reads: the view itself, its direct source, a
\* source it reaches through a relation, one it reaches through a migration,
\* and "scope", the view's active definition, which counts as refusing when
\* its scope is not Single. A policy and a wrong scope refuse the same way.
Sources == {"view", "direct", "related", "migrated", "scope"}
\* What the check reads about sources: everything, or, in the bug, the view,
\* its direct source and its scope.
ReachedSources == IF Reach = "All" THEN Sources ELSE {"view", "direct", "scope"}
\* What the check reads in all: those, less the scope in the bug that ignores it.
CheckedSources == IF ScopeCheck = "On" THEN ReachedSources ELSE ReachedSources \ {"scope"}
\* A version of the view: the node that wrote it and its number there.
Versions == Nodes \X (1..W)
\* How a version travels: a push with a reply, a topic message, a pull or fetch
\* answer, or an answer to the full pull of the receiver's own build.
Kinds == {"direct", "broadcast", "pull", "full"}
\* The second gate's states: open; closed by a truncate; closed by OnDemand
\* storage; and still closed while the build that will open it runs.
GateStates == {"open", "truncated", "ondemand", "building"}
\* The node that starts out disagreeing, when Disagree is On.
Last == CHOOSE n \in Nodes : TRUE

VARIABLES
  policy,     \* per node, per source: whether its active version has a policy there;
              \* for "scope", whether the view's active definition is not Single scope
  gate,       \* per node: the state of the second gate (truncated or OnDemand)
  closesLeft, \* truncates and changes to OnDemand left
  has,        \* per node: the versions of the view it holds
  written,    \* per node: how many versions it has written
  msgs,       \* versions in flight: [from, to, v, kind, se] (se: ghost, the sender's true eligibility at the send)
  marker,     \* per node: the retry markers of its direct pushes, as <<receiver, version>>
  subscribed, \* per node: whether it is subscribed to the view's topic
  subOk,      \* per node: what the check said when it first subscribed (all the bug looks at)
  replies,    \* direct pushes refused with ViewNotSyncable
  logs,       \* per node: how many times it logged the view becoming ineligible
  trans,      \* ghost, per node: how many times the view became ineligible there
  badSend,    \* ghost: a node sent while the view was not eligible on it
  badFlow,    \* ghost: a node admitted while the view was not eligible on it, or from a sender on which it was not
  lost,       \* ghost: a node dropped versions it held
  markerLost, \* ghost: a sender dropped a retry marker with no answer from its receiver
  actLeft,    \* activations left
  badMaint    \* ghost: a maintaining node took another node's version while the limit holds

\* Every variable, for stuttering.
vars == <<policy, gate, closesLeft, has, written, msgs, marker, subscribed, subOk, replies, logs, trans, badSend,
          badFlow, lost, markerLost, actLeft, badMaint>>

\* What each variable may hold.
TypeOK ==
  \* Each source of each node has a policy or not.
  /\ policy \in [Nodes -> [Sources -> BOOLEAN]]
  \* Each node's second gate is in one of its states.
  /\ gate \in [Nodes -> GateStates] /\ closesLeft \in 0..Closes
  \* Each node holds some versions and wrote a bounded number.
  /\ has \in [Nodes -> SUBSET Versions] /\ written \in [Nodes -> 0..W]
  \* Markers name a receiver and a version.
  /\ marker \in [Nodes -> SUBSET (Nodes \X Versions)]
  \* Flags are flags.
  /\ subscribed \in [Nodes -> BOOLEAN] /\ subOk \in [Nodes -> BOOLEAN]

\* No source the view reads has a policy on n, the view itself included, and
\* n's active definition of the view is Single scope.
Public(n) == \A s \in Sources : ~policy[n][s]
\* The truth: the view may sync on n by n's own definitions and state, every
\* source included, and it is neither truncated nor OnDemand nor still building after either.
Eligible(n) == Public(n) /\ gate[n] = "open"
\* The truth for taking a version by path k: the view may sync on m, or this
\* answers the full pull of m's own build, which a policy still forbids.
MayTake(m, k) == Eligible(m) \/ (k = "full" /\ Public(m) /\ gate[m] = "building")
\* What n's policy and scope check computes (in the bugs, reading too few sources,
\* or ignoring the scope).
PublicChecked(n) == \A s \in CheckedSources : ~policy[n][s]
\* Whether a gate in state g reads as open to the node's paths (in the bug,
\* it does as soon as the build starts).
ReadsOpen(g) == g = "open" \/ (OpensAt = "BuildStart" /\ g = "building")
\* What n's whole eligibility check computes: the policies, then the second gate.
Checked(n) == PublicChecked(n) /\ ReadsOpen(gate[n])
\* What n's paths go by: the check as they run, or, in the bug, the first subscription's answer.
Decides(n) == IF Check = "AsItRuns" THEN Checked(n) ELSE subOk[n]
\* What n's send paths go by (in the bug, they forget the second gate).
SendDecides(n) == IF GateCheck = "AdmitOnly" THEN PublicChecked(n) ELSE Decides(n)
\* Whether the limit keeps m from taking anything: m maintains the view, the
\* limit holds, and the admission reads m's role (in the bug, it does not).
HeldBack(m) == m \in Maintainers /\ MaintainerTakes = "No" /\ MaintainerCheck = "On"
\* What m's admission goes by for path k (in the bug, it forgets the second
\* gate): the same check, or an answer to its own build's full pull; and
\* nothing at all on a maintaining node while the limit holds.
AdmitDecides(m, k) ==
  /\ ~HeldBack(m)
  /\ IF GateCheck = "SendOnly" THEN PublicChecked(m)
     ELSE Decides(m) \/ (k = "full" /\ PublicChecked(m) /\ gate[m] = "building")

\* The starting policies: none, except on the last node's related source when
\* Disagree is On; and every node's definition Single scope, except the last
\* node's when Disagree is Scope.
Policy0 == [n \in Nodes |-> [s \in Sources |->
              n = Last /\ ((Disagree = "On" /\ s = "related") \/ (Disagree = "Scope" /\ s = "scope"))]]

\* Every node starts holding nothing, subscribed exactly where its check passes.
Init ==
  \* The starting definitions.
  /\ policy = Policy0
  \* The view is stored and not truncated anywhere.
  /\ gate = [n \in Nodes |-> "open"] /\ closesLeft = Closes
  \* No versions anywhere yet.
  /\ has = [n \in Nodes |-> {}] /\ written = [n \in Nodes |-> 0]
  \* Nothing in flight, owed a retry, refused or logged.
  /\ msgs = {} /\ marker = [n \in Nodes |-> {}] /\ replies = {}
  \* Adding the view to the P2P collections fails, naming the reason, where the check fails.
  /\ subscribed = [n \in Nodes |-> Checked(n)] /\ subOk = [n \in Nodes |-> Checked(n)]
  \* Nothing logged; no transitions yet.
  /\ logs = [n \in Nodes |-> 0] /\ trans = [n \in Nodes |-> 0]
  \* No ghost has fired.
  /\ badSend = FALSE /\ badFlow = FALSE /\ lost = FALSE /\ markerLost = FALSE /\ badMaint = FALSE
  \* The activation budget.
  /\ actLeft = Activations

\* Node n writes a new version of the view: local maintenance or a rebuild,
\* whatever its policies. A truncated view writes none until a build runs, and
\* an OnDemand one stores nothing.
Write(n) ==
  \* Only a maintaining node writes the view.
  /\ n \in Maintainers
  /\ written[n] < W /\ gate[n] \in {"open", "building"}
  /\ written' = [written EXCEPT ![n] = written[n] + 1]
  /\ has' = [has EXCEPT ![n] = has[n] \cup {<<n, written[n] + 1>>}]
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, msgs, marker, subscribed, subOk, replies, logs, trans, badSend, badFlow,
                 lost, markerLost, actLeft, badMaint>>

\* Whether version v is already on its way to m.
InFlight(m, v) == \E x \in msgs : x.to = m /\ x.v = v

\* Put a message from n to m by path k on the wire, recording a send the view's
\* ineligibility on n should have stopped.
Emit(n, m, v, k) ==
  /\ msgs' = msgs \cup {[from |-> n, to |-> m, v |-> v, kind |-> k, se |-> Eligible(n)]}
  /\ badSend' = (badSend \/ ~Eligible(n))

\* Node n sends version v to node m by path k. The send path checks
\* eligibility as it runs; if the check fails nothing is sent. A direct push
\* first writes its retry marker.
Send(n, m, v, k) ==
  \* A version n holds that m lacks, not already on its way to m, with no marker owed for it.
  /\ n # m /\ v \in has[n] /\ v \notin has[m] /\ ~InFlight(m, v) /\ <<m, v>> \notin marker[n]
  \* A broadcast goes only on a topic n is subscribed to.
  /\ k = "broadcast" => subscribed[n]
  \* A full pull is answered only while the receiver's build runs: it asked for it.
  /\ k = "full" => gate[m] = "building"
  \* The send path's check passes.
  /\ SendDecides(n)
  /\ Emit(n, m, v, k)
  \* A direct push leaves a retry marker until the receiver answers.
  /\ marker' = IF k = "direct" THEN [marker EXCEPT ![n] = marker[n] \cup {<<m, v>>}] ELSE marker
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, has, written, subscribed, subOk, replies, logs, trans, badFlow, lost,
                 markerLost, actLeft, badMaint>>

\* The replay sweep resends a marked push whose message was lost. It checks
\* eligibility as it runs: while the view is not eligible on n it skips the
\* marker and keeps it.
Replay(n, m, v) ==
  \* A marker with nothing on the wire for it.
  /\ <<m, v>> \in marker[n] /\ ~InFlight(m, v)
  \* The replay's check passes; otherwise it skips.
  /\ SendDecides(n)
  /\ Emit(n, m, v, "direct")
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, has, written, marker, subscribed, subOk, replies, logs, trans, badFlow,
                 lost, markerLost, actLeft, badMaint>>

\* The network loses a direct push; its marker stays for the replay.
Lose(x) ==
  /\ x \in msgs /\ x.kind = "direct"
  /\ msgs' = msgs \ {x}
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, has, written, marker, subscribed, subOk, replies, logs, trans, badSend,
                 badFlow, lost, markerLost, actLeft, badMaint>>

\* Node x.to receives message x. Its admission checks eligibility as it runs
\* (in the bug, only the sender checked). If it fails, a direct push is answered
\* with ViewNotSyncable, and a broadcast or pull answer is dropped. Either
\* answer to a direct push clears the sender's marker.
Receive(x) ==
  /\ x \in msgs
  /\ msgs' = msgs \ {x}
  \* The sender clears its marker on the acknowledgement or the final refusal.
  /\ marker' = IF x.kind = "direct" THEN [marker EXCEPT ![x.from] = marker[x.from] \ {<<x.to, x.v>>}]
               ELSE marker
  /\ LET m == x.to IN
     IF Sides = "SenderOnly" \/ AdmitDecides(m, x.kind)
       \* Admitted: m holds the version; record a flow either side should have stopped.
       THEN /\ has' = [has EXCEPT ![m] = has[m] \cup {x.v}]
            /\ badFlow' = (badFlow \/ ~MayTake(m, x.kind) \/ ~x.se)
            \* Record a maintaining node taking another node's version under the limit.
            /\ badMaint' = (badMaint \/ (m \in Maintainers /\ MaintainerTakes = "No" /\ x.v[1] # m))
            /\ UNCHANGED <<replies, logs>>
       \* Refused: the reply for a direct push; in the bug, a log line on every refusal.
       ELSE /\ replies' = IF x.kind = "direct" THEN replies \cup {x} ELSE replies
            /\ logs' = IF Logging = "Every" THEN [logs EXCEPT ![m] = logs[m] + 1] ELSE logs
            /\ UNCHANGED <<has, badFlow, badMaint>>
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, written, subscribed, subOk, trans, badSend, lost, markerLost, actLeft>>

\* A user on node n activates a new version of source s that adds a policy
\* (p TRUE) or removes it (p FALSE); for s "scope", a new version of the view's
\* own definition whose scope is not Single (p TRUE) or is Single (p FALSE).
\* The commit that turns the check unsubscribes and logs once, or resubscribes.
Activate(n, s, p) ==
  \* Bounded, and a change.
  /\ actLeft > 0 /\ policy[n][s] # p
  /\ actLeft' = actLeft - 1
  /\ policy' = [policy EXCEPT ![n][s] = p]
  /\ LET was == Checked(n)
         \* What the check says after this commit.
         now == ReadsOpen(gate[n]) /\ \A u \in CheckedSources : ~(IF u = s THEN p ELSE policy[n][u])
         \* The view really became ineligible on n with this commit.
         became == Eligible(n) /\ p
     IN
     \* The commit unsubscribes where the check now fails, and resubscribes where
     \* it passes again (the bugs: deciding once at subscribe, or never resuming).
     /\ subscribed' = CASE Check = "AsItRuns" /\ was /\ ~now -> [subscribed EXCEPT ![n] = FALSE]
                        [] Check = "AsItRuns" /\ ~was /\ now /\ Resume = "On" -> [subscribed EXCEPT ![n] = TRUE]
                        [] OTHER -> subscribed
     \* One log line, naming the view and the reason, when the check turns off.
     /\ logs' = IF was /\ ~now THEN [logs EXCEPT ![n] = logs[n] + 1] ELSE logs
     \* Count the true transition.
     /\ trans' = IF became THEN [trans EXCEPT ![n] = trans[n] + 1] ELSE trans
     \* What was sent before stays; in the bug, the node drops what it received.
     /\ has' = IF Keep = "Purge" /\ became THEN [has EXCEPT ![n] = {v \in has[n] : v[1] = n}] ELSE has
     /\ lost' = (lost \/ (Keep = "Purge" /\ became /\ \E v \in has[n] : v[1] # n))
     \* The retry markers stay; in the bug, the sender drops them unanswered.
     /\ marker' = IF Markers = "Drop" /\ was /\ ~now THEN [marker EXCEPT ![n] = {}] ELSE marker
     /\ markerLost' = (markerLost \/ (Markers = "Drop" /\ was /\ ~now /\ marker[n] # {}))
  \* Nothing else changes.
  /\ UNCHANGED <<gate, closesLeft, written, msgs, subOk, replies, badSend, badFlow, badMaint>>

\* The second gate on node n moves to state g in one commit, which also
\* unsubscribes where the gate closes and resubscribes where it opens, if the
\* policies allow it (the same two bugs as above apply).
MoveGate(n, g) ==
  /\ gate' = [gate EXCEPT ![n] = g]
  /\ subscribed' = CASE Check = "AsItRuns" /\ ~ReadsOpen(g) -> [subscribed EXCEPT ![n] = FALSE]
                     [] Check = "AsItRuns" /\ ReadsOpen(g) /\ PublicChecked(n) /\ Resume = "On"
                          -> [subscribed EXCEPT ![n] = TRUE]
                     [] OTHER -> subscribed
  \* Nothing else changes: what was sent stays sent, and the retry markers stay.
  /\ UNCHANGED <<policy, has, written, msgs, marker, subOk, replies, logs, trans, badSend, badFlow,
                 lost, markerLost, actLeft, badMaint>>

\* A user truncates the view on node n (g "truncated"), or sets its storage to
\* OnDemand there (g "ondemand"). Either also ends a build that is running.
CloseGate(n, g) ==
  \* Bounded, and a change. An OnDemand view has no stored output left to truncate.
  /\ closesLeft > 0 /\ gate[n] # g /\ ~(gate[n] = "ondemand" /\ g = "truncated")
  /\ closesLeft' = closesLeft - 1
  /\ MoveGate(n, g)

\* A user refreshes the truncated view on node n, or sets the OnDemand one back
\* to a stored setting: a build starts, and the gate stays closed.
StartBuild(n) ==
  /\ gate[n] \in {"truncated", "ondemand"}
  /\ UNCHANGED closesLeft
  /\ MoveGate(n, "building")

\* That build completes: the commit that serves it opens the gate.
FinishBuild(n) ==
  /\ gate[n] = "building"
  /\ UNCHANGED closesLeft
  /\ MoveGate(n, "open")

\* Everything that can happen next.
Next ==
  \/ \E n \in Nodes : Write(n)
  \/ \E n, m \in Nodes, v \in Versions, k \in Kinds : Send(n, m, v, k)
  \/ \E n, m \in Nodes, v \in Versions : Replay(n, m, v)
  \/ \E x \in msgs : Receive(x) \/ Lose(x)
  \/ \E n \in Nodes, s \in Sources, p \in BOOLEAN : Activate(n, s, p)
  \/ \E n \in Nodes, g \in {"truncated", "ondemand"} : CloseGate(n, g)
  \/ \E n \in Nodes : StartBuild(n) \/ FinishBuild(n)

\* The whole behaviour (safety only).
Spec == Init /\ [][Next]_vars

\* ---------------------------------------------------------------------------
\* What must always hold.

\* No node ever sends (a push, broadcast, replay, pull or fetch answer) a version
\* of a view not eligible on it at the time of the send.
INV_NoSendIneligible == ~badSend

\* No node ever admits a version of a view not eligible on it at the time of the
\* admission, nor one sent while the view was not eligible on its sender:
\* refusal in both directions, so two nodes that disagree exchange nothing.
INV_FlowNeedsBoth == ~badFlow

\* Only a direct push gets a ViewNotSyncable reply; a refused broadcast or pull
\* answer is dropped without one.
INV_RefusalNamed == \A x \in replies : x.kind = "direct"

\* After every commit a node is subscribed exactly while the view is eligible
\* on it: unsubscribed by the commit that makes it ineligible, resubscribed by
\* the one that makes it eligible again.
INV_SubscribedIffEligible == \A n \in Nodes : subscribed[n] = Eligible(n)

\* A node logs once per time the view becomes ineligible on it.
INV_LogOnce == \A n \in Nodes : logs[n] <= trans[n]

\* What was sent before stays sent: no node drops versions it held.
INV_SentStays == ~lost

\* A sender drops a retry marker only on the receiver's answer, never because
\* the view became ineligible on the sender.
INV_MarkersKept == ~markerLost

\* While admission on maintaining nodes is not built, a node that maintains the
\* view never takes a version another node wrote: it serves only its own.
INV_MaintainerTakesNothing == ~badMaint

\* Every safety property at once.
Safety == /\ INV_NoSendIneligible /\ INV_FlowNeedsBoth /\ INV_RefusalNamed /\ INV_SubscribedIffEligible
          /\ INV_LogOnce /\ INV_SentStays /\ INV_MarkersKept /\ INV_MaintainerTakesNothing
====
