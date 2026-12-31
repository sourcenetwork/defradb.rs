---- MODULE P2pRpcRequest ----
\* The story. A node answers its whole API to other nodes over P2P. An
\* orchestrator asks its own node (the forwarding node) to send a request to a
\* target node by peer ID. The forwarding node checks that its caller may
\* connect to peers, then opens a stream to the target. The target works out
\* who asks from the token in the request, decides whether it serves that
\* request, and only then runs it. Outside development mode it serves nothing
\* unless node access control (NAC) is on: any peer can make up an identity, so
\* NAC is the only thing that knows who may do what. Meanwhile an operator may
\* set NAC up, switch it off and on, or purge it, and a requester may cut its
\* stream at any moment.
\*
\* What must never happen:
\*   - the forwarding node sends a request its caller may not send;
\*   - outside development mode, anything runs while NAC is off or was never
\*     set up, whoever asks: a stranger, the NAC owner, the node's own identity;
\*   - a request is refused as "not served" while NAC was on;
\*   - a peer makes itself the owner of a node whose NAC was never set up, in
\*     development mode either;
\*   - a token made for another node is accepted;
\*   - a request without a token runs as the node itself;
\*   - the node signs a remote caller's write with its own key;
\*   - a request writes before it is allowed, commits when it no longer is, or
\*     leaves half its writes;
\*   - a commit is undone because the stream was cut after it;
\*   - an answer reaches another request's stream.
\*
\* Streams, budgets and deadlines are EmbedderStream's, InboundAdmission's and
\* P2pRpcStreamCaps's; transactions are P2pRpcTransactions's.
\*
\* The forwarding node's check is specified before its code (#3706). The rest is:
\*   crates/surfaces/p2p-adapter/src/rpc/serve.rs RpcSlot and the handler of one
\*     stream (Resolve to Reply, so an answer has only that stream to go to);
\*   crates/surfaces/p2p-adapter/src/rpc/dispatch.rs RpcService: its context
\*     (Resolve: the identity is the token's or no one's, with no signer) and
\*     its run (Decide to Commit);
\*   crates/surfaces/p2p-adapter/src/rpc/schema.rs run_schema, access.rs
\*     run_access, rpc/network.rs run_network and
\*     crates/surfaces/p2p-adapter/src/rpc/node.rs run_node (the same run for
\*     the collection, index, lens, view, access control, P2P network and
\*     node operations: each calls the function
\*     HTTP calls, which asks its permission in the transaction or read snapshot
\*     of its own work, so the check does not rest on the serving rule alone.
\*     The schema, storage statistics, dump and purge write nothing in the
\*     store: run_node or the core asks their permission just before them,
\*     which is the read Decide makes outside a transaction);
\*   crates/building-blocks/identity/src/auth/authenticate.rs
\*     authenticate_signing_key_only (Resolve: the rules of a bare token; the
\*     HTTP check, authenticate, also takes BLS12-381 tokens, which the RPC refuses);
\*   crates/database/db/src/access/nac.rs DB::check_node_permissions_as (Decide
\*     outside a transaction), DB::check_node_permissions_in_txn (Decide and
\*     Commit in the write's own) and DB::require_node_acp_in_txn (the same for an
\*     operation no permission guards);
\*   crates/database/db/src/client/serve/node_access.rs enable_node_acp (the
\*     "setup" request, which never writes);
\*   crates/database/db/src/nac/toggle.rs NacManager::re_enable_as (the "renew"
\*     request).
\* For a request that carries RequestContext::with_node_acp_required, the three
\* functions in nac.rs all ask DB::check_required_node_permissions, which gets
\* the status and the permission from one read, before the node's own identity is
\* let through. The RPC puts that mark on every request it serves. Without the
\* mark those three let everything through while NAC is off, as the HTTP API
\* does. re_enable_as never does: it asks for NacReEnable in the relationships
\* NAC keeps while it is off, and the mark adds the serving rule before that.
EXTENDS Naturals

CONSTANTS
  Reqs,        \* the requests sent in this run (names, described by the operators below)
  StartStatus, \* NAC when the node starts: "unset", "on" or "off"
  DevMode,     \* TRUE when the target runs in development mode
  MaxChanges,  \* how many times the operator may change NAC in one run
  Bug          \* "None" for the design; otherwise the one guard a RED config breaks

\* Each RED value plants one bug:
\*   Split         the serving rule reads NAC's status, and the permission is read later
\*   Startup       the serving rule remembers the status the node started with
\*   NodeFirst     the node's own identity is let through before the status is read
\*   OpenSkips     an operation with no permission of its own skips the serving rule
\*   SetupClaims   a peer that asks to set NAC up where it never was becomes its owner
\*   RenewSkips    switching NAC on again skips the serving rule
\*   RenewByAnyone switching NAC on again asks for no permission
\*   RenewByOwner  the node's own identity cannot switch NAC on again
\*   StatusOnly    at the commit, NAC's status is read again but not the permission
\*   IgnoreGrants  the permission is not asked for
\*   AnyAudience   a token made for another node is accepted
\*   AnonAsNode    a request without a token runs as the node
\*   NodeSigns     an unsigned write is signed with the node's key
\*   EdgeOnly      a write is decided before its transaction, and not again when it commits
\*   EffectFirst   a request may write before it is allowed
\*   PerPart       each write lands on its own instead of together
\*   Undo          cutting the stream takes back a commit
\*   ReplyByPeer   an answer goes to any waiting stream of the same peer
\*   NoForward     the forwarding node sends for anyone
Bugs == {"None", "Split", "Startup", "NodeFirst", "OpenSkips", "SetupClaims", "RenewSkips",
         "RenewByAnyone", "RenewByOwner", "StatusOnly",
         "IgnoreGrants", "AnyAudience",
         "AnonAsNode", "NodeSigns", "EdgeOnly", "EffectFirst", "PerPart", "Undo", "ReplyByPeer", "NoForward"}
ASSUME Bug \in Bugs

\* The requests TLC may choose from:
\*   admin      the orchestrator (the NAC owner), a token for the target, an admin write
\*   anon       a stranger without a token, an admin write
\*   other      the orchestrator with a token it made for another node, an admin write
\*   open       a stranger with its own token, an operation no permission guards (introspection)
\*   barred     a caller its own forwarding node does not let connect to peers
\*   setup      a stranger with its own token, asking to set NAC up with itself as owner
\*   renew      the orchestrator, a token for the target, asking to switch NAC on again
\*   restore    the target node's own identity, a token for the target, asking the same
\*   intruder   a stranger with its own token, asking the same
\*   self       the target node's own identity, a token for the target, an admin write
\* The peer a request comes from; "admin" and "other" share one, so a misplaced answer shows.
PeerOf(r) == IF r \in {"admin", "other"} THEN "orch" ELSE r
\* The token: "none", "target" (made for the target) or "other" (made for another node).
TokenOf(r) == IF r = "anon" THEN "none" ELSE IF r = "other" THEN "other" ELSE "target"
\* The identity a token names.
IdOf(r) == IF r \in {"admin", "other", "renew"} THEN "orch" ELSE IF r \in {"self", "restore"} THEN "node" ELSE "stranger"
\* What is asked: "write" needs an admin permission, "open" needs none, "setup" asks for NAC to be set up,
\* "renew" switches it on again.
KindOf(r) == IF r \in {"open", "barred"} THEN "open" ELSE IF r = "setup" THEN "setup"
             ELSE IF r \in {"renew", "restore", "intruder"} THEN "renew" ELSE "write"
\* Whether the forwarding node lets the caller connect to peers.
MayForward(r) == r # "barred"

VARIABLES
  phase,     \* where each request is (see Phases)
  status,    \* NAC at the target now: "unset", "on" or "off"
  owner,     \* who owns NAC, or "none"
  changes,   \* how many times the operator changed NAC
  gate,      \* RED Split only: what the serving rule read for each request
  ranAs,     \* the identity each allowed request ran as, or "unset"
  seen,      \* NAC's status when each request was decided, or "none"
  asOwner,   \* whether each request was decided for the owner NAC had then
  pending,   \* the parts each request wrote in its open transaction
  durable,   \* the parts of each request that are committed
  under,     \* NAC's status when each request's write committed, or "none"
  committed, \* whether each request's write committed
  signer,    \* who signed each committed write: "nobody" or "node"
  replyTo    \* whose answer arrived on each request's stream, or "none"

\* All of them, for steps that change nothing.
vars == <<phase, status, owner, changes, gate, ranAs, seen, asOwner, pending, durable, under, committed, signer, replyTo>>

\* The two parts one write makes in one transaction.
Parts == {"p1", "p2"}

\* idle: not sent; sent: on its way; checked: past the serving rule (RED Split);
\* allowed: may run; done: ran; barred: refused by the forwarding node;
\* notServed: refused by the serving rule; denied: refused by the token or the
\* permission; cut: its stream was reset; the last five never change again.
Phases == {"idle", "sent", "checked", "allowed", "done", "barred", "notServed", "denied", "cut"}
Ended == {"done", "barred", "notServed", "denied", "cut"}

\* Who a request acts as, from its token.
Resolve(r) ==
  CASE TokenOf(r) = "none" -> IF Bug = "AnonAsNode" THEN "node" ELSE "anon"  \* no token: nobody
    [] TokenOf(r) = "target" -> IdOf(r)                                      \* made for us: its identity
    [] OTHER -> IF Bug = "AnyAudience" THEN IdOf(r) ELSE "invalid"           \* made for another: refused

\* Whether the serving rule lets a request through, on NAC's status now.
Served(r) ==
  \/ DevMode                                                   \* a development node serves everyone
  \/ IF Bug = "Split" THEN gate[r]                             \* RED: what an earlier read saw
     ELSE IF Bug = "Startup" THEN StartStatus = "on"           \* RED: only the status at startup
     ELSE status = "on"                                        \* the rule: NAC is on, in this read
  \/ (Bug = "NodeFirst" /\ Resolve(r) = "node")                \* RED: the node's identity goes first
  \/ (Bug = "OpenSkips" /\ KindOf(r) = "open")                 \* RED: nothing to check, so no check
  \/ (Bug = "RenewSkips" /\ KindOf(r) = "renew")               \* RED: so is switching it on again

\* Whether an identity may do what is asked, as the ordinary check answers:
\* while NAC is not on, that check says yes to everyone. The owner stands here for
\* every identity NAC gives the permission to, a holder of a grant included.
Holds(who, kind) ==
  CASE kind = "open" -> TRUE                                   \* no permission guards it
    [] kind = "setup" -> /\ who # "anon"                       \* someone has to ask
                         /\ \/ status = "on"                   \* it is on already: nothing to change
                            \/ (Bug = "SetupClaims" /\ status = "unset")  \* RED: the first who asks gets it
    [] kind = "renew" -> /\ status = "off"                 \* only what is off is switched on again,
                      /\ \/ who = "node" /\ Bug # "RenewByOwner"  \* by the node (RED: not by it)
                         \/ who = owner                \* or by the owner, whom NAC still knows
                         \/ Bug = "RenewByAnyone"      \* RED: by everyone
    [] OTHER -> \/ status # "on"                               \* off: everyone
                \/ who = "node" \/ who = owner                 \* on: the node and the owner
                \/ Bug = "IgnoreGrants"                        \* RED: everyone, always

Init ==
  /\ phase = [r \in Reqs |-> "idle"]          \* nothing sent
  /\ status = StartStatus                     \* NAC as the node starts
  /\ owner = IF StartStatus = "unset" THEN "none" ELSE "orch"  \* set up earlier by the orchestrator
  /\ changes = 0                              \* the operator has done nothing
  /\ gate = [r \in Reqs |-> FALSE]            \* no early read
  /\ ranAs = [r \in Reqs |-> "unset"]         \* nothing ran
  /\ seen = [r \in Reqs |-> "none"]           \* nothing decided
  /\ asOwner = [r \in Reqs |-> FALSE]         \* for nobody
  /\ pending = [r \in Reqs |-> {}]            \* no open write
  /\ durable = [r \in Reqs |-> {}]            \* nothing stored
  /\ under = [r \in Reqs |-> "none"]          \* nothing committed
  /\ committed = [r \in Reqs |-> FALSE]       \* nothing committed
  /\ signer = [r \in Reqs |-> "nobody"]       \* nothing signed
  /\ replyTo = [r \in Reqs |-> "none"]        \* no answer yet

\* The forwarding node sends the request, or refuses it for its caller.
Forward(r) ==
  /\ phase[r] = "idle"                        \* not sent yet
  /\ phase' = [phase EXCEPT ![r] = IF MayForward(r) \/ Bug = "NoForward" THEN "sent" ELSE "barred"]
  /\ UNCHANGED <<status, owner, changes, gate, ranAs, seen, asOwner, pending, durable, under, committed, signer, replyTo>>

\* RED Split only: the serving rule reads the status now; the permission is read later.
ReadGate(r) ==
  /\ Bug = "Split" /\ phase[r] = "sent"       \* the extra step of that bug
  /\ gate' = [gate EXCEPT ![r] = (status = "on")]  \* remember what it saw
  /\ phase' = [phase EXCEPT ![r] = "checked"] \* on to the permission
  /\ UNCHANGED <<status, owner, changes, ranAs, seen, asOwner, pending, durable, under, committed, signer, replyTo>>

\* The target decides, on one read of NAC: the serving rule, the token, the
\* permission. Switching NAC on again takes effect with the decision, in one transaction.
Decide(r) ==
  /\ phase[r] = IF Bug = "Split" THEN "checked" ELSE "sent"  \* it arrived
  /\ LET who == Resolve(r)                                   \* who asks
         out == IF who = "invalid" THEN "denied"             \* a bad token is refused first
                ELSE IF ~Served(r) THEN "notServed"          \* then the serving rule
                ELSE IF Holds(who, KindOf(r)) THEN "allowed" ELSE "denied"  \* then the permission
         renews == out = "allowed" /\ KindOf(r) = "renew"                   \* NAC is on again
         sets == out = "allowed" /\ KindOf(r) = "setup" /\ status = "unset"  \* RED: a new owner
     IN /\ phase' = [phase EXCEPT ![r] = out]                \* the outcome
        /\ ranAs' = IF out = "allowed" THEN [ranAs EXCEPT ![r] = who] ELSE ranAs  \* who it runs as
        /\ status' = IF sets \/ renews THEN "on" ELSE status           \* NAC is on from here
        /\ owner' = IF sets THEN who ELSE owner              \* RED: and the caller owns it
        /\ asOwner' = [asOwner EXCEPT ![r] = who = owner]    \* whether NAC's owner asked
  /\ seen' = [seen EXCEPT ![r] = status]                     \* the status the decision read
  /\ UNCHANGED <<changes, gate, pending, durable, under, committed, signer, replyTo>>

\* Whether a request may write now: once allowed (RED EffectFirst: as soon as it arrived).
MayWrite(r) == phase[r] = "allowed" \/ (Bug = "EffectFirst" /\ phase[r] = "sent")

\* One part is written: into the open transaction (RED PerPart: straight to storage).
Write(r, p) ==
  /\ KindOf(r) = "write" /\ MayWrite(r)       \* only writes write
  /\ p \notin pending[r] \cup durable[r]      \* each part once
  /\ IF Bug = "PerPart"
       THEN durable' = [durable EXCEPT ![r] = @ \cup {p}] /\ UNCHANGED pending
       ELSE pending' = [pending EXCEPT ![r] = @ \cup {p}] /\ UNCHANGED durable
  /\ UNCHANGED <<phase, status, owner, changes, gate, ranAs, seen, asOwner, under, committed, signer, replyTo>>

\* Whether what was decided for a request still holds. Switching NAC on
\* again landed with its own decision, and asking for it where it is on changes
\* nothing, so nothing is left to decide anew.
\* RED StatusOnly asks the serving rule again, and not the permission.
StillAllowed(r) == \/ KindOf(r) \in {"setup", "renew"}
                   \/ Served(r) /\ (Holds(ranAs[r], KindOf(r)) \/ Bug = "StatusOnly")

\* The transaction commits both parts together, signed by nobody: a caller who
\* wants a signature signs with its own key (P2pRpcSigning). The decision was
\* read in this transaction, so it commits only while the decision still holds.
\* A write whose stream was cut may be past stopping, and commits too.
Commit(r) ==
  /\ phase[r] \in {"allowed", "cut"} /\ ~committed[r]  \* running, or cut too late; once
  /\ (pending[r] \cup durable[r]) = Parts               \* every part is written
  /\ (StillAllowed(r) \/ Bug = "EdgeOnly")              \* still allowed (RED: not asked)
  /\ durable' = [durable EXCEPT ![r] = Parts]           \* both visible at once
  /\ pending' = [pending EXCEPT ![r] = {}]              \* the transaction is over
  /\ under' = [under EXCEPT ![r] = status]              \* what was true then
  /\ committed' = [committed EXCEPT ![r] = TRUE]        \* it stands
  /\ signer' = [signer EXCEPT ![r] = IF Bug = "NodeSigns" THEN "node" ELSE "nobody"]  \* who signed
  /\ UNCHANGED <<phase, status, owner, changes, gate, ranAs, seen, asOwner, replyTo>>

\* The decision no longer holds: the transaction is dropped, and the request is
\* decided anew, which refuses it if nothing changed back.
DecideAgain(r) ==
  /\ phase[r] = "allowed" /\ ~committed[r] /\ ~StillAllowed(r)  \* what it read has changed
  /\ pending' = [pending EXCEPT ![r] = {}]              \* nothing of it stays
  /\ phase' = [phase EXCEPT ![r] = "sent"]              \* back to the decision
  /\ ranAs' = [ranAs EXCEPT ![r] = "unset"]             \* not allowed until then
  /\ seen' = [seen EXCEPT ![r] = "none"]                \* nothing decided
  /\ asOwner' = [asOwner EXCEPT ![r] = FALSE]           \* for nobody
  /\ UNCHANGED <<status, owner, changes, gate, durable, under, committed, signer, replyTo>>

\* An allowed request ends once its work is done.
Finish(r) ==
  /\ phase[r] = "allowed" /\ (KindOf(r) # "write" \/ committed[r])  \* a write only after its commit
  /\ phase' = [phase EXCEPT ![r] = "done"]    \* over
  /\ UNCHANGED <<status, owner, changes, gate, ranAs, seen, asOwner, pending, durable, under, committed, signer, replyTo>>

\* The streams an answer may go to: its own (RED ReplyByPeer: any open one of that peer).
Streams(r) == IF Bug = "ReplyByPeer"
                THEN {x \in Reqs : PeerOf(x) = PeerOf(r) /\ phase[x] \notin {"idle", "barred", "cut"}}
                ELSE {r}

\* The target answers a request that ended there, once, on a stream still waiting.
Reply(r) ==
  /\ phase[r] \in {"done", "notServed", "denied"}         \* there is something to say
  /\ \A x \in Reqs : replyTo[x] # r                       \* not said yet
  /\ \E x \in Streams(r) : /\ replyTo[x] = "none"         \* that stream waits
                           /\ replyTo' = [replyTo EXCEPT ![x] = r]  \* it gets the answer
  /\ UNCHANGED <<phase, status, owner, changes, gate, ranAs, seen, asOwner, pending, durable, under, committed, signer>>

\* The requester's stream is cut. An open transaction is dropped, or is past
\* stopping and may still commit; a commit stands (RED Undo: it is taken back).
Cut(r) ==
  /\ phase[r] \in {"sent", "checked", "allowed"}          \* before the end
  /\ phase' = [phase EXCEPT ![r] = "cut"]                 \* over for the requester
  /\ pending' \in {pending, [pending EXCEPT ![r] = {}]}   \* past stopping, or dropped
  /\ durable' = IF Bug = "Undo" THEN [durable EXCEPT ![r] = {}] ELSE durable  \* the commit stays
  /\ UNCHANGED <<status, owner, changes, gate, ranAs, seen, asOwner, under, committed, signer, replyTo>>

\* The operator changes NAC on the node itself: sets it up (the orchestrator
\* owns it), switches it off or on again, or purges it.
Operator ==
  /\ changes < MaxChanges /\ changes' = changes + 1       \* a bounded number of times
  /\ \/ status = "unset" /\ status' = "on" /\ owner' = "orch"          \* set up
     \/ status = "on" /\ status' = "off" /\ owner' = owner             \* off, the owner kept
     \/ status = "off" /\ status' = "on" /\ owner' = owner             \* on again
     \/ status # "unset" /\ status' = "unset" /\ owner' = "none"       \* purged
  /\ UNCHANGED <<phase, gate, ranAs, seen, asOwner, pending, durable, under, committed, signer, replyTo>>

\* Any one step.
Next == \/ Operator
        \/ \E r \in Reqs : \/ Forward(r) \/ ReadGate(r) \/ Decide(r) \/ Commit(r) \/ DecideAgain(r)
                           \/ Finish(r) \/ Reply(r) \/ Cut(r)
                           \/ \E p \in Parts : Write(r, p)

\* Safety only: nothing here has to happen, so no fairness.
Spec == Init /\ [][Next]_vars

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ phase \in [Reqs -> Phases]                               \* a known phase
  /\ status \in {"unset", "on", "off"}                        \* a known status
  /\ owner \in {"none", "orch", "stranger", "node"}           \* a known owner
  /\ changes \in 0..MaxChanges                                \* counted
  /\ gate \in [Reqs -> BOOLEAN]                               \* read on or not
  /\ ranAs \in [Reqs -> {"unset", "anon", "orch", "stranger", "node"}]  \* a known identity
  /\ seen \in [Reqs -> {"none", "unset", "on", "off"}]        \* a known status or none
  /\ asOwner \in [Reqs -> BOOLEAN]                            \* for the owner or not
  /\ pending \in [Reqs -> SUBSET Parts]                       \* some parts
  /\ durable \in [Reqs -> SUBSET Parts]                       \* some parts
  /\ under \in [Reqs -> {"none", "unset", "on", "off"}]       \* a known status or none
  /\ committed \in [Reqs -> BOOLEAN]                          \* committed or not
  /\ signer \in [Reqs -> {"nobody", "node"}]                  \* a known signer
  /\ replyTo \in [Reqs -> Reqs \cup {"none"}]                 \* an answer or none

\* Whether the target allowed a request.
Allowed(r) == ranAs[r] # "unset"

\* A request reaches the target only if its caller may connect to peers.
INV_ForwardedOnlyPermitted == \A r \in Reqs : phase[r] \notin {"idle", "barred"} => MayForward(r)

\* Outside development mode, whatever ran was decided while NAC was on.
INV_ServedOnlyUnderNac == \A r \in Reqs : Allowed(r) => (DevMode \/ seen[r] = "on")

\* While NAC is on, only the node itself and the owner's identity get to write.
INV_WritersHoldPermission == \A r \in Reqs :
  (Allowed(r) /\ KindOf(r) = "write" /\ seen[r] = "on") => ranAs[r] \in {"node", "orch"}

\* A write that commits while NAC is on has the permission then, whatever was
\* true when it was allowed.
INV_CommitHoldsPermission == \A r \in Reqs :
  (committed[r] /\ under[r] = "on") => ranAs[r] \in {"node", "orch"}

\* Only the node and NAC's owner at that time switch NAC on again, and only while it is off.
INV_RenewHoldsPermission == \A r \in Reqs :
  (Allowed(r) /\ KindOf(r) = "renew") => ((ranAs[r] = "node" \/ asOwner[r]) /\ seen[r] = "off")

\* The node and NAC's owner at that time are never denied switching NAC on again
\* while it is off.
INV_RenewersNotDenied == \A r \in Reqs :
  (phase[r] = "denied" /\ KindOf(r) = "renew" /\ (IdOf(r) = "node" \/ asOwner[r])) => seen[r] # "off"

\* Outside development mode, a write commits only while NAC is on.
INV_CommittedUnderNac == \A r \in Reqs : committed[r] => (DevMode \/ under[r] = "on")

\* "Not served" is answered only outside development mode, while NAC is not on.
INV_RefusedOnlyWhenOff == \A r \in Reqs : phase[r] = "notServed" => (~DevMode /\ seen[r] # "on")

\* No peer ever becomes the owner of NAC, in development mode either.
INV_NoPeerClaimsNode == owner \in {"none", "orch"}

\* A token counts only if it was made for this node.
INV_AudienceIsTarget == \A r \in Reqs : Allowed(r) => TokenOf(r) # "other"

\* A request without a token never runs as the node.
INV_AnonNeverNode == \A r \in Reqs : TokenOf(r) = "none" => ranAs[r] # "node"

\* The node's key never signs a remote caller's write.
INV_NodeNeverSigns == \A r \in Reqs : signer[r] = "nobody"

\* Nothing is written for a request that was not allowed.
INV_EffectOnlyAllowed == \A r \in Reqs : (pending[r] \cup durable[r]) # {} => Allowed(r)

\* A request that ended left all of its writes or none.
INV_AllOrNothing == \A r \in Reqs : phase[r] \in Ended => durable[r] \in {{}, Parts}

\* A committed write stays stored, whatever happens to its stream.
INV_CommitStands == \A r \in Reqs : committed[r] => durable[r] = Parts

\* An answer arrives only on its own request's stream.
INV_ReplyToOwnStream == \A x \in Reqs : replyTo[x] \in {"none", x}
====
