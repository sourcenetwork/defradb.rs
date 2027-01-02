---- MODULE ViewEligibility ----
\* The story. In the first release of view sync, only a view over public
\* sources may travel between nodes: a view with no policy, none of whose
\* source collections (read by its query directly, through a relation, or
\* through a migration) has a policy. Until every scope's sync is built, the
\* view must also be Single scope: one output group per source document. A view
\* whose query reads another view does not sync yet either, nor one that reads a
\* @dagless collection: both are stored without those groups. These causes come from a view definition and behave alike on
\* every path, so this model has one flag for them all and calls it the scope: "not
\* Single scope" below stands for any of them. The
\* scope comes from the view's active definition, so a node that activates a
\* definition of another scope stops syncing the view, as a policy stops it.
\* Every path also reads the scope of the generation it works on: a node that
\* still serves the output of a definition that is not Single while it builds
\* an activated Single one sends and takes nothing of the served output, and
\* the build syncs; once the build completes, its output is served.
\* The sources a definition reads are its own too. A node that serves the output
\* of a definition reading a source under a policy, while it builds an activated
\* one that reads no such source, sends and takes nothing of the served output:
\* it was computed from documents the policy protects. Whether the source has a
\* policy is asked when the path runs, so a policy it gains or loses while that
\* output is served counts at once.
\* Encrypted source documents do not decide
\* anything here: a view that syncs skips them on every node. Policies are local:
\* they are never carried in a synced definition block, so each node decides
\* a view's eligibility from its own definitions, and two nodes can disagree
\* about the same view.
\*
\* Who acts:
\*   - each maintaining node, which writes new versions of the view whatever
\*     its eligibility (local maintenance is unaffected); a view-only peer
\*     writes nothing and holds only what it takes from others;
\*   - each node's send paths: a direct push to a replicator, a broadcast on
\*     the view's topic, a pull answer or a deferred group fetch, and the
\*     retry replay of a direct push; here a "direct" send stands for a push,
\*     which leaves a retry marker and gets a reply, a "broadcast" for a topic
\*     message, which gets none, and a "pull" for an answer to a pull or fetch;
\*   - the network, which can lose a direct push, leaving its marker for the
\*     replay;
\*   - each node's admission, which takes a received version or refuses it,
\*     answering a direct push with ViewNotSyncable, or ViewMaintainedHere on a
\*     maintaining node under the limit below (either is a final answer: the
\*     sender clears its marker), and dropping a broadcast;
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
\* What must never happen: a version of a generation whose definition is not
\* Single scope, or reads a source under a policy on the node at hand, is sent or
\* taken, even while the active definition is Single and reads no such source;
\* a maintaining node takes a version another node
\* wrote while that limit holds; a view-only peer writes a version; the limit
\* holds back a view-only peer, which refuses a version its eligibility allows;
\* a node sends (a push, broadcast, replay, pull or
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
\*                                                  active definition's scope and whether its query
\*                                                  reads another view or a @dagless collection,
\*                                                  from views::grouping,
\*                                                  the query's shape and the lens modules'
\*                                                  shared_state exports; then OnDemand, then the
\*                                                  truncated mark); definition_refusal (GenOk:
\*                                                  the policies of the sources, the scope and the source of
\*                                                  the definition of the generation a path works on, read on top of the active
\*                                                  definition's eligibility)
\*   crates/database/views/src/eligibility/watch.rs SyncWatch::observe (logs once when a commit
\*                                                  makes a view ineligible by its definitions)
\*   crates/database/db/src/view/sync_eligibility.rs DB::view_sync_refusal, DB::observe_view_sync,
\*                                                  DB::view_generation_refusal_in (the receive
\*                                                  gate's check: the view's, then GenOk),
\*                                                  DB::view_send_refusal_in (a send's and a pull
\*                                                  answer's: the same, then ViewBuiltSources),
\*                                                  DB::view_take_refusal_in (a pull's take check)
\*   crates/database/db/src/view/pull.rs            DB::view_pull_answer (answers no definition of
\*                                                  a view ineligible here or in the served
\*                                                  generation), DB::view_pull_local and
\*                                                  DB::admit_view_versions (take nothing into an
\*                                                  ineligible generation; ViewPageCheck has the
\*                                                  page's transaction)
\*   crates/database/db/src/view/staging.rs         DB::view_group_page (answers no deferred group
\*                                                  fetch of a view ineligible here or in the
\*                                                  served generation)
\*   crates/surfaces/p2p-adapter/src/transport_doc_pusher.rs refuse_unsyncable_views,
\*                                                  refuse_unsyncable_view_pull (the add and
\*                                                  SyncDocuments refusals), warn_unsyncable_views
\*                                                  (a replicator set for every collection keeps each
\*                                                  view a named add would refuse and logs it; the send
\*                                                  check holds back every push of it until it syncs)
\*   crates/database/views/src/sync/maintained.rs  taking_generations, maintained_here (HeldBack:
\*                                                  only a live view-only generation takes other
\*                                                  nodes' versions, and a node every live
\*                                                  generation of which maintains the view takes
\*                                                  none; a pull's target and admission read them)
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
  Activations,  \* how many activations may change a source's policy or the view definition's scope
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
  MaintainerCheck, \* "On": admission reads whether the node maintains the view |
                   \* "Off" (bug): it does not, so a maintaining node takes under the limit
  WriterRole,      \* "Maintainers": only a maintaining node writes the view |
                   \* "Any" (bug): a view-only peer writes versions too
  HeldRole,        \* "Maintainers": the limit holds back only maintaining nodes |
                   \* "Any" (bug): it holds back every node, view-only peers included
  GenCheck,        \* "Generation": every path also reads the scope and sources of the version's generation |
                   \* "ScopeOnly" (bug): it reads that generation's scope, but not whether its sources have a policy |
                   \* "ActiveOnly" (bug): paths read the active definition only
  Moves            \* how many activations may change whether the view's query reads the related source

\* Every constant takes one of its allowed values.
ASSUME W \in Nat /\ Activations \in Nat /\ Disagree \in {"On", "Scope", "Off", "LocalView", "LocalSource"}
ASSUME ScopeCheck \in {"On", "Off"}
ASSUME Check \in {"AsItRuns", "AtSubscribe"} /\ Sides \in {"Both", "SenderOnly"}
ASSUME Reach \in {"All", "DirectOnly"} /\ Logging \in {"Once", "Every"} /\ Keep \in {"On", "Purge"}
ASSUME Resume \in {"On", "Off"} /\ Markers \in {"Keep", "Drop"}
ASSUME Closes \in Nat /\ GateCheck \in {"Both", "AdmitOnly", "SendOnly"}
ASSUME OpensAt \in {"BuildDone", "BuildStart"}
ASSUME Maintainers \subseteq Nodes /\ MaintainerTakes \in {"No", "Yes"} /\ MaintainerCheck \in {"On", "Off"}
ASSUME WriterRole \in {"Maintainers", "Any"} /\ HeldRole \in {"Maintainers", "Any"}
ASSUME GenCheck \in {"Generation", "ScopeOnly", "ActiveOnly"} /\ Moves \in Nat

\* What a view's eligibility reads: the view itself, its direct source, a
\* source it reaches through a relation, one it reaches through a migration,
\* and "scope", the view's active definition, which counts as refusing when
\* its scope is not Single or its query reads another view or a @dagless
\* collection. A policy and a wrong scope refuse the same way.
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
\* The node that starts out disagreeing, when Disagree is On (a policy) or
\* Scope (a definition that is not Single scope).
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
  replies,    \* direct pushes refused with a reply: ViewNotSyncable, or ViewMaintainedHere
              \* on a maintaining node under the limit
  logs,       \* per node: how many times it logged the view becoming ineligible
  trans,      \* ghost, per node: how many times the view became ineligible there
  badSend,    \* ghost: a node sent while the view was not eligible on it
  badFlow,    \* ghost: a node admitted while the view was not eligible on it, or from a sender on which it was not
  lost,       \* ghost: a node dropped versions it held
  markerLost, \* ghost: a sender dropped a retry marker with no answer from its receiver
  actLeft,    \* activations left
  badMaint,   \* ghost: a maintaining node took another node's version while the limit holds
  badWrite,   \* ghost: a view-only peer wrote a version
  badHold,    \* ghost: a view-only peer refused a version its eligibility allowed
  servedNS,   \* per node: whether the definition of the generation it serves is not Single scope
  switching,  \* per node: whether a build of a newly activated definition of another scope runs
  ns,         \* per version: whether its generation's definition is not Single scope
  rel,        \* per node: whether the active definition's query reads the related source
  servedRel,  \* per node: whether the served generation's definition does
  vrel,       \* per version: whether its generation's definition does
  moveLeft,   \* activations left that change it
  badGen      \* ghost: a version of a generation that may not sync was sent or taken

\* Every variable, for stuttering.
vars == <<policy, gate, closesLeft, has, written, msgs, marker, subscribed, subOk, replies, logs, trans, badSend,
          badFlow, lost, markerLost, actLeft, badMaint, badWrite, badHold, servedNS, switching, ns, rel, servedRel, vrel,
          moveLeft, badGen>>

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
  \* Each node serves one generation, and may build one more; each version names one.
  /\ servedNS \in [Nodes -> BOOLEAN] /\ switching \in [Nodes -> BOOLEAN] /\ ns \in [Versions -> BOOLEAN]
  \* The same for whether each definition reads the related source.
  /\ rel \in [Nodes -> BOOLEAN] /\ servedRel \in [Nodes -> BOOLEAN] /\ vrel \in [Versions -> BOOLEAN]
  /\ moveLeft \in 0..Moves

\* Whether s refuses the view on n: it has a policy there (or is a scope that is
\* not Single), and n's active definition reads it. Only the related source can
\* go unread.
\* Locality is fixed for a collection, independently of policy changes.
Local(n, s) == n = Last /\ ((Disagree = "LocalView" /\ s = "view") \/
                           (Disagree = "LocalSource" /\ s = "direct"))
\* A local view or reached local source closes both send and receive gates.
Refuses(n, s) == (Local(n, s) \/ policy[n][s]) /\ (s = "related" => rel[n])
\* No source the view reads is local or has a policy on n, the view itself included, and
\* n's active definition of the view is Single scope.
Public(n) == \A s \in Sources : ~Refuses(n, s)
\* The truth: the view may sync on n by n's own definitions and state, every
\* source included, and it is neither truncated nor OnDemand nor still building after either.
Eligible(n) == Public(n) /\ gate[n] = "open"
\* The truth for taking a version by path k: the view may sync on m, or this
\* answers the full pull of m's own build, which the still-closed gate alone
\* would refuse; the policies and the scope must allow it either way.
MayTake(m, k) == Eligible(m) \/ (k = "full" /\ Public(m) /\ gate[m] = "building")
\* What n's policy and scope check computes (in the bugs, reading too few sources,
\* or ignoring the scope).
PublicChecked(n) == \A s \in CheckedSources : ~Refuses(n, s)
\* Whether a gate in state g reads as open to the node's paths (in the bug,
\* it does as soon as the build starts).
ReadsOpen(g) == g = "open" \/ (OpensAt = "BuildStart" /\ g = "building")
\* What n's whole eligibility check computes: the policies, then the second gate.
Checked(n) == PublicChecked(n) /\ ReadsOpen(gate[n])
\* What n's paths go by: the check as they run, or, in the bug, the first subscription's answer.
Decides(n) == IF Check = "AsItRuns" THEN Checked(n) ELSE subOk[n]
\* What n's send paths go by (in the bug, they forget the second gate).
SendDecides(n) == IF GateCheck = "AdmitOnly" THEN PublicChecked(n) ELSE Decides(n)
\* Whether version v's generation may not sync on n, the truth: its definition is
\* not Single, or reads the related source while that has a policy on n.
GenBad(n, v) == ns[v] \/ (vrel[v] /\ policy[n]["related"])
\* Whether a path of n may handle version v by v's generation (in the bugs, the
\* paths look at that generation's scope only, or only at the active definition).
\* It finds a definition's sources the way the view's own check does, so a check
\* that reads too few of them misses the related one here too.
GenOk(n, v) == CASE GenCheck = "Generation" -> ~(GenBad(n, v) /\ (ns[v] \/ "related" \in ReachedSources))
                 [] GenCheck = "ScopeOnly" -> ~ns[v]
                 [] OTHER -> TRUE
\* Whether the limit keeps m from taking anything: m maintains the view (in
\* the HeldRole bug, any node counts), the limit holds, and the admission reads
\* m's role (in the MaintainerCheck bug, it does not).
HeldBack(m) == (HeldRole = "Any" \/ m \in Maintainers) /\ MaintainerTakes = "No" /\ MaintainerCheck = "On"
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
  \* Every starting definition reads the related source.
  /\ rel = [n \in Nodes |-> TRUE] /\ servedRel = [n \in Nodes |-> TRUE]
  /\ vrel = [v \in Versions |-> FALSE] /\ moveLeft = Moves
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
  /\ badWrite = FALSE /\ badHold = FALSE /\ badGen = FALSE
  \* Each node serves its starting definition, builds nothing, and no version is written yet.
  /\ servedNS = [n \in Nodes |-> Policy0[n]["scope"]] /\ switching = [n \in Nodes |-> FALSE]
  /\ ns = [v \in Versions |-> FALSE]
  \* The activation budget.
  /\ actLeft = Activations

\* Node n writes a new version of the view: local maintenance or a rebuild,
\* whatever its policies. A truncated view writes none until a build runs, and
\* an OnDemand one stores nothing. The version belongs to the generation n
\* serves or, in the build of a newly activated definition (b TRUE), to that
\* build's, and names that generation's definition and so its scope.
Write(n, b) ==
  \* Only a maintaining node writes the view (in the bug, a view-only peer does too).
  /\ WriterRole = "Any" \/ n \in Maintainers
  \* Within the bound, and only while the view stores output.
  /\ written[n] < W /\ gate[n] \in {"open", "building"}
  \* One more version, which n now holds.
  /\ written' = [written EXCEPT ![n] = written[n] + 1]
  /\ has' = [has EXCEPT ![n] = has[n] \cup {<<n, written[n] + 1>>}]
  \* A write in the build needs a build running.
  /\ b => switching[n]
  \* The version names its generation's definition: the active one in the build, else the served one.
  /\ ns' = [ns EXCEPT ![<<n, written[n] + 1>>] = IF b THEN policy[n]["scope"] ELSE servedNS[n]]
  /\ vrel' = [vrel EXCEPT ![<<n, written[n] + 1>>] = IF b THEN rel[n] ELSE servedRel[n]]
  \* Record a view-only peer writing.
  /\ badWrite' = (badWrite \/ n \notin Maintainers)
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, msgs, marker, subscribed, subOk, replies, logs, trans, badSend, badFlow,
                 lost, markerLost, actLeft, badMaint, badHold, servedNS, switching, badGen,
                 rel, servedRel, moveLeft>>

\* Whether version v is already on its way to m.
InFlight(m, v) == \E x \in msgs : x.to = m /\ x.v = v

\* Put a message from n to m by path k on the wire, recording a send the view's
\* ineligibility on n should have stopped.
Emit(n, m, v, k) ==
  /\ msgs' = msgs \cup {[from |-> n, to |-> m, v |-> v, kind |-> k, se |-> Eligible(n)]}
  /\ badSend' = (badSend \/ ~Eligible(n))
  \* Record a send of a version whose generation may not sync on n.
  /\ badGen' = (badGen \/ GenBad(n, v))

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
  \* The send path's check passes, for the view and for v's generation.
  /\ SendDecides(n) /\ GenOk(n, v)
  /\ Emit(n, m, v, k)
  \* A direct push leaves a retry marker until the receiver answers.
  /\ marker' = IF k = "direct" THEN [marker EXCEPT ![n] = marker[n] \cup {<<m, v>>}] ELSE marker
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, has, written, subscribed, subOk, replies, logs, trans, badFlow, lost,
                 markerLost, actLeft, badMaint, badWrite, badHold, servedNS, switching, ns,
                 rel, servedRel, vrel, moveLeft>>

\* The replay sweep resends a marked push whose message was lost. It checks
\* eligibility as it runs: while the view is not eligible on n it skips the
\* marker and keeps it.
Replay(n, m, v) ==
  \* A marker with nothing on the wire for it.
  /\ <<m, v>> \in marker[n] /\ ~InFlight(m, v)
  \* The replay's check passes, for the view and for v's generation; otherwise it skips.
  /\ SendDecides(n) /\ GenOk(n, v)
  /\ Emit(n, m, v, "direct")
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, has, written, marker, subscribed, subOk, replies, logs, trans, badFlow,
                 lost, markerLost, actLeft, badMaint, badWrite, badHold, servedNS, switching, ns,
                 rel, servedRel, vrel, moveLeft>>

\* The network loses a direct push; its marker stays for the replay.
Lose(x) ==
  /\ x \in msgs /\ x.kind = "direct"
  /\ msgs' = msgs \ {x}
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, has, written, marker, subscribed, subOk, replies, logs, trans, badSend,
                 badFlow, lost, markerLost, actLeft, badMaint, badWrite, badHold, servedNS, switching, ns, badGen,
                 rel, servedRel, vrel, moveLeft>>

\* Node x.to receives message x. Its admission checks eligibility as it runs
\* (in the bug, only the sender checked). If it fails, a direct push is answered
\* with ViewNotSyncable, or ViewMaintainedHere where the limit holds the node
\* back, and a broadcast or pull answer is dropped. Any answer to a direct push
\* clears the sender's marker.
Receive(x) ==
  /\ x \in msgs
  /\ msgs' = msgs \ {x}
  \* The sender clears its marker on the acknowledgement or the final refusal.
  /\ marker' = IF x.kind = "direct" THEN [marker EXCEPT ![x.from] = marker[x.from] \ {<<x.to, x.v>>}]
               ELSE marker
  /\ LET m == x.to IN
     IF Sides = "SenderOnly" \/ (AdmitDecides(m, x.kind) /\ GenOk(m, x.v))
       \* Admitted: m holds the version; record a flow either side should have stopped.
       THEN /\ has' = [has EXCEPT ![m] = has[m] \cup {x.v}]
            /\ badFlow' = (badFlow \/ ~MayTake(m, x.kind) \/ ~x.se)
            \* Record a maintaining node taking another node's version under the limit.
            /\ badMaint' = (badMaint \/ (m \in Maintainers /\ MaintainerTakes = "No" /\ x.v[1] # m))
            \* Record taking a version whose generation may not sync on m.
            /\ badGen' = (badGen \/ GenBad(m, x.v))
            /\ UNCHANGED <<replies, logs, badHold>>
       \* Refused: the reply for a direct push; in the bug, a log line on every refusal.
       ELSE /\ replies' = IF x.kind = "direct" THEN replies \cup {x} ELSE replies
            /\ logs' = IF Logging = "Every" THEN [logs EXCEPT ![m] = logs[m] + 1] ELSE logs
            \* Record a view-only peer refusing what its eligibility allows.
            /\ badHold' = (badHold \/ (m \notin Maintainers /\ MayTake(m, x.kind) /\ ~GenBad(m, x.v)))
            /\ UNCHANGED <<has, badFlow, badMaint, badGen>>
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, written, subscribed, subOk, trans, badSend, lost, markerLost, actLeft,
                 badWrite, servedNS, switching, ns,
                 rel, servedRel, vrel, moveLeft>>

\* What the commit of an activation on n settles beside the definitions: was and
\* now say what the check answered before and answers after, became whether the
\* view really became ineligible on n with it.
Settle(n, was, now, became) ==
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

\* A user on node n activates a new version of source s that adds a policy
\* (p TRUE) or removes it (p FALSE); for s "scope", a new version of the view's
\* own definition whose scope is not Single (p TRUE) or is Single (p FALSE).
\* The commit that turns the check unsubscribes and logs once, or resubscribes.
Activate(n, s, p) ==
  \* Bounded, and a change.
  /\ actLeft > 0 /\ policy[n][s] # p
  /\ actLeft' = actLeft - 1
  /\ policy' = [policy EXCEPT ![n][s] = p]
  /\ LET \* Whether n's active definition reads s at all.
         read == s = "related" => rel[n]
         \* What the check says after this commit.
         now == ReadsOpen(gate[n]) /\ \A u \in CheckedSources : IF u = s THEN ~(p /\ read) ELSE ~Refuses(n, u)
     IN Settle(n, Checked(n), now, Eligible(n) /\ p /\ read)
  \* A new view definition starts a build of it, unless it is like the served one
  \* (the model knows a definition only by its scope and whether it reads the
  \* related source), which abandons any build.
  /\ switching' = IF s = "scope" THEN [switching EXCEPT ![n] = (p # servedNS[n] \/ rel[n] # servedRel[n])]
                  ELSE switching
  \* Nothing else changes.
  /\ UNCHANGED <<gate, closesLeft, written, msgs, subOk, replies, badSend, badFlow, badMaint, badWrite, badHold,
                 servedNS, ns, badGen, rel, servedRel, vrel, moveLeft>>

\* A user on node n activates a new version of the view's own definition whose
\* query no longer reads the related source, or reads it again. It settles the
\* same as any activation.
Move(n) ==
  \* Bounded.
  /\ moveLeft > 0 /\ moveLeft' = moveLeft - 1
  /\ rel' = [rel EXCEPT ![n] = ~rel[n]]
  /\ LET \* Whether the new definition reads a related source that has a policy.
         bad == ~rel[n] /\ policy[n]["related"]
         \* What the check says after this commit.
         now == ReadsOpen(gate[n]) /\ \A u \in CheckedSources : IF u = "related" THEN ~bad ELSE ~Refuses(n, u)
     IN Settle(n, Checked(n), now, Eligible(n) /\ bad)
  \* It is built, unless it is like the served one, which abandons any build.
  /\ switching' = [switching EXCEPT ![n] = (~rel[n] # servedRel[n] \/ policy[n]["scope"] # servedNS[n])]
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, written, msgs, subOk, replies, actLeft, badSend, badFlow, badMaint,
                 badWrite, badHold, servedNS, ns, servedRel, vrel, badGen>>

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
                 lost, markerLost, actLeft, badMaint, badWrite, badHold, servedNS, switching, ns, badGen,
                 rel, servedRel, vrel, moveLeft>>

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

\* The build of a newly activated view definition completes: its output is
\* served from that commit, and the generation it replaces is served no more.
FinishSwitch(n) ==
  \* A build of a new definition runs.
  /\ switching[n]
  \* The served generation is now the active definition's.
  /\ servedNS' = [servedNS EXCEPT ![n] = policy[n]["scope"]]
  /\ servedRel' = [servedRel EXCEPT ![n] = rel[n]]
  /\ switching' = [switching EXCEPT ![n] = FALSE]
  \* Nothing else changes.
  /\ UNCHANGED <<policy, gate, closesLeft, has, written, msgs, marker, subscribed, subOk, replies, logs, trans,
                 badSend, badFlow, lost, markerLost, actLeft, badMaint, badWrite, badHold, ns, badGen,
                 rel, vrel, moveLeft>>

\* Everything that can happen next.
Next ==
  \/ \E n \in Nodes, b \in BOOLEAN : Write(n, b)
  \/ \E n \in Nodes : FinishSwitch(n)
  \/ \E n, m \in Nodes, v \in Versions, k \in Kinds : Send(n, m, v, k)
  \/ \E n, m \in Nodes, v \in Versions : Replay(n, m, v)
  \/ \E x \in msgs : Receive(x) \/ Lose(x)
  \/ \E n \in Nodes, s \in Sources, p \in BOOLEAN : Activate(n, s, p)
  \/ \E n \in Nodes : Move(n)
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

\* Only a direct push gets a refusal reply (ViewNotSyncable, or
\* ViewMaintainedHere on a maintaining node under the limit); a refused
\* broadcast or pull answer is dropped without one.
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

\* Only a maintaining node ever writes a version of the view: a view-only
\* peer holds only what it took from others.
INV_OnlyMaintainersWrite == ~badWrite

\* The limit never holds back a view-only peer: it refuses a version only when
\* the view is not eligible on it (its own build's full pull aside), so it
\* still takes what its maintaining peers send.
INV_ViewOnlyTakes == ~badHold

\* Nothing of a generation whose definition is not Single scope, or reads a source
\* under a policy on the node that sends or takes it, is ever sent or taken, even
\* while the active definition may sync and its build runs.
INV_NoIneligibleGeneration == ~badGen

\* Every safety property at once.
Safety == /\ INV_NoSendIneligible /\ INV_FlowNeedsBoth /\ INV_RefusalNamed /\ INV_SubscribedIffEligible
          /\ INV_LogOnce /\ INV_SentStays /\ INV_MarkersKept /\ INV_MaintainerTakesNothing
          /\ INV_OnlyMaintainersWrite /\ INV_ViewOnlyTakes /\ INV_NoIneligibleGeneration
====
