---- MODULE ManageChannelGate ----
\* The story, in plain words.
\*
\* A node can be managed by a peer: the peer sends one operation (add a
\* replicator, disconnect a peer, ...) with a token that proves which identity
\* asks. Anyone can make an identity, so the token alone proves nothing worth
\* trusting. Node access control (NAC) is what knows who may do what. But NAC
\* can be off, and while it is off every ordinary permission check answers
\* "yes" to everyone. So the management channel asks a stricter question: "is
\* NAC on, and may this identity do it?". Only a node in development mode is
\* open to everyone while NAC is off.
\*
\* An administrator may turn NAC on or off at any moment, also while a request
\* is being decided.
\*
\* What must never happen:
\*   1. An operation runs because NAC was off, on a node outside development
\*      mode. (INV_NoRunWhileOff)
\*   2. An operation runs for an identity without the permission while NAC is
\*      on. (INV_OnlyPermittedRun)
\*   3. An operation that should run is refused: a permitted one with NAC on,
\*      or any one on a development node with NAC off. (INV_Served)
\*
\* The Rust code this models:
\*   - the stricter question is asked   crates/surfaces/p2p-adapter/src/manage/serve.rs bind_actor;
\*                                      crates/foundation/defra-core/src/request_context.rs
\*                                      RequestContext::with_node_acp_required
\*   - it is answered                   crates/database/db/src/access/nac.rs
\*                                      DB::check_required_node_permissions
\*   - status and grants in one read    crates/database/db/src/nac/mod.rs NacManager::decide_while_enabled;
\*                                      crates/database/db/src/nac/edge.rs EdgeSnapshot::check_all_while_enabled;
\*                                      crates/engine/acp/src/nac/node_acp/operations.rs
\*                                      NodeACP::check_in_order_while_enabled
\*   - operations that cannot be bound  crates/surfaces/p2p-adapter/src/pinc.rs PincP2PAdapter::bind_request
EXTENDS Naturals

CONSTANT Bug   \* "None" for the real code; otherwise the guard a RED config breaks

\* Each RED value plants one bug:
\*   OffAllows   the ordinary question is asked: NAC off means everyone may.
\*   TwoReads    NAC's status is read first and the grants in a second read, and
\*               the second read answers "yes" when NAC went off in between.
\*   NodeFirst   the node's own identity is let through before the status is read.
\*   Unbound     operations that cannot be tied to their caller run unchecked.
\*   DevRefused  development mode is forgotten: NAC off always refuses.
ASSUME Bug \in {"None", "OffAllows", "TwoReads", "NodeFirst", "Unbound", "DevRefused"}

\* Who asks: an identity holding the permission, one without it, or the node's
\* own identity, which holds every permission.
Callers == {"permitted", "stranger", "node"}

VARIABLES
  status,    \* NAC now: "unset" (never set up), "on" or "off"
  dev,       \* TRUE when the node runs in development mode
  caller,    \* who asks
  bindable,  \* TRUE when the operations can be tied to their caller
  phase,     \* "new", then "half" between the two reads of RED TwoReads, then "done"
  ran,       \* TRUE once the operation ran
  seen       \* the status when the request was decided

vars == <<status, dev, caller, bindable, phase, ran, seen>>

TypeOK ==
  /\ status \in {"unset", "on", "off"}      \* one of NAC's three statuses
  /\ dev \in BOOLEAN                        \* development mode or not
  /\ caller \in Callers                     \* a known kind of caller
  /\ bindable \in BOOLEAN                   \* bindable or not
  /\ phase \in {"new", "half", "done"}      \* where the request is
  /\ ran \in BOOLEAN                        \* ran or not
  /\ seen \in {"none", "unset", "on", "off"} \* "none" until decided

Init ==
  /\ status \in {"unset", "on", "off"}      \* start in any status
  /\ dev \in BOOLEAN                        \* on any kind of node
  /\ caller \in Callers                     \* any caller asks
  /\ bindable \in BOOLEAN                   \* with operations bound or not
  /\ phase = "new"                          \* not decided yet
  /\ ran = FALSE                            \* nothing ran
  /\ seen = "none"                          \* nothing decided

\* An administrator changes NAC's status: set up or re-enabled, or disabled.
Toggle ==
  /\ phase # "done"                         \* later changes no longer matter
  /\ status' = IF status = "on" THEN "off" ELSE "on"  \* on becomes off, else on
  /\ UNCHANGED <<dev, caller, bindable, phase, ran, seen>>

\* Whether the caller holds the permission in the stored grants.
Holds == caller \in {"permitted", "node"}

\* What an answer of "NAC is off" means for this request.
WhileOff ==
  CASE Bug = "OffAllows" -> TRUE            \* RED: everyone may
    [] Bug = "DevRefused" -> FALSE          \* RED: no one may, anywhere
    [] OTHER -> dev                         \* only a development node allows it

\* The whole answer from one read of NAC: its status and its grants together.
\* RED NodeFirst answers for the node before looking at the status.
OneRead ==
  IF Bug = "NodeFirst" /\ caller = "node" THEN TRUE
  ELSE IF status = "on" THEN Holds ELSE WhileOff

\* The request is decided, and runs at once if the answer is yes. Operations
\* that cannot be tied to their caller are refused; RED Unbound runs them.
Decide ==
  /\ phase = "new"                          \* once
  /\ Bug # "TwoReads"                       \* that RED decides in two steps
  /\ phase' = "done"                        \* decided
  /\ seen' = status                         \* remember what was true then
  /\ ran' = IF bindable THEN OneRead ELSE Bug = "Unbound"  \* the answer
  /\ UNCHANGED <<status, dev, caller, bindable>>

\* RED TwoReads, first read: only the status. Off is decided here.
ReadStatus ==
  /\ Bug = "TwoReads"                       \* only in that RED
  /\ phase = "new"                          \* the first step
  /\ IF status = "on" /\ bindable
       THEN phase' = "half" /\ UNCHANGED <<ran, seen>>      \* go on to the grants
       ELSE phase' = "done" /\ seen' = status /\ ran' = (bindable /\ WhileOff)  \* off: decided
  /\ UNCHANGED <<status, dev, caller, bindable>>

\* RED TwoReads, second read: the grants, by the ordinary check that says yes to
\* everyone while NAC is off.
ReadGrants ==
  /\ phase = "half"                         \* the second step
  /\ phase' = "done"                        \* decided
  /\ seen' = status                         \* the status this read met
  /\ ran' = (status # "on" \/ Holds)        \* off grants all
  /\ UNCHANGED <<status, dev, caller, bindable>>

Next == Toggle \/ Decide \/ ReadStatus \/ ReadGrants   \* any one step

Spec == Init /\ [][Next]_vars

\* Promise 1: outside development mode, nothing runs unless NAC was on when the
\* request was decided.
INV_NoRunWhileOff == (ran /\ ~dev) => seen = "on"

\* Promise 2: with NAC on, only a caller holding the permission runs anything,
\* in development mode too, and only through operations tied to it.
INV_OnlyPermittedRun == (ran /\ seen = "on") => (Holds /\ bindable)

\* Promise 3: a request that should run is not refused.
INV_Served ==
  (phase = "done" /\ bindable /\ (IF seen = "on" THEN Holds ELSE dev)) => ran
====
