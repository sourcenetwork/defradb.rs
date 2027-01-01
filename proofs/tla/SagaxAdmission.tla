---- MODULE SagaxAdmission ----
\* The story, in plain words.
\*
\* A request is lowered against the collection definition the runner has cached,
\* then its raw stream opens a snapshot of its own, then it binds a
\* `ReadAccessSession`, then rows are served. Nothing orders lowering against
\* other requests: a concurrent writer can patch the collection in between
\* (binding an inline access policy, swapping policy P1 to policy P2, or syncing
\* an unresolved policy CID), committing a newer version than the one the plan
\* was lowered against.
\*
\* A collection version has one of four policy states:
\*  - version 1: policy-less (`policy = None`, `policy_cid = None`), served
\*    directly on the fused path.
\*  - version 2: resolved inline policy P1 (`policy = Some(P1)`), eligible on
\*    the fused path ONLY when lowered with `AccessGate`, without `LIMIT` pushed
\*    below `AccessGate`, and executed with an active `ReadAccessSession`.
\*  - version 3: unresolved policy CID (`policy = None`, `policy_cid = Some(..)`),
\*    never eligible on the fused path.
\*  - version 4: resolved inline policy P2 (`policy = Some(P2)`), swapped onto
\*    the collection after P1.
\*
\* What must never happen:
\*  - Serving a snapshot whose version differs from the lowered version (stale
\*    unpolicied plan serving policied bytes, or policy P1 plan serving P2 bytes).
\*  - Serving an unresolved `policy_cid`, serving an inline-policied version
\*    without both `AccessGate` and an active `ReadAccessSession`, or serving a
\*    selected older version of a collection whose active version carries a policy.
\*  - Pushing a `LIMIT` below `AccessGate` on a policied collection (which would
\*    truncate visible rows behind hidden ones).
\*  - Holding an uncommitted definition in the process-wide runtime.
\*
\* The six independent guards (each switchable to FALSE for its own RED run):
\*  - VersionCheck: raw admission requires `snapshot = lowered` and eligible.
\*  - PinnedGate: a request selecting a collection version never answers on the
\*    fused path.
\*  - CommittedGate: writable explicit transactions register nothing globally.
\*  - AccessGateCheck: lowering an inline-policied collection emits `AccessGate`
\*    and admission rejects ungated policied plans.
\*  - SessionRequiredGate: execution fails closed (`AccessGateMode::Filter` /
\*    declines) if no `ReadAccessSession` can be opened for a gated/policied plan.
\*  - LimitPushdownGate: lowering/execution never pushes `LIMIT` below
\*    `AccessGate` on non-bypass policied scans.
\*
\* crates/database/db/src/read/sagax_raw.rs raw_stream_matches, AutocommitScope::begin,
\* RawIndexStream::open; crates/engine/query/src/runner/query/select.rs
\* execute_select_attempt; crates/engine/query/src/runner/turn.rs
\* run_turn_with_delegation; crates/engine/query/src/sagax_bridge/mod.rs
\* is_sagax_eligible_collection; crates/engine/query/src/sagax_bridge/lower.rs
\* lower_select, build_lowered; crates/engine/query/src/sagax_bridge/exec.rs
\* execute_lowered; crates/building-blocks/acp-contract/src/session.rs
\* ReadAccessSession.

EXTENDS Integers

\* The six guard switches: TRUE keeps a guard, FALSE removes it (a RED run).
CONSTANTS VersionCheck, PinnedGate, CommittedGate, AccessGateCheck,
          SessionRequiredGate, LimitPushdownGate

\* Version 1 is policy-less; versions 2 and 4 carry distinct inline access
\* policies P1 and P2; version 3 carries an unresolved policy_cid.
HasInlinePolicy(v) == v \in {2, 4}
HasUnresolvedPolicy(v) == v = 3
HasPolicy(v) == HasInlinePolicy(v) \/ HasUnresolvedPolicy(v)
IsEligible(v) == ~HasUnresolvedPolicy(v)

\* active: the collection version a fresh snapshot loads.
\* lowered: the version the request lowered its plan against (0 before it lowers).
\* pinned: the request selects a collection version of its own.
\* hasAccessGate: the lowered plan carries a valid AccessGate for its scan.
\* limitBelowGate: the lowered/executed scan pushed LIMIT below AccessGate.
\* sessionOpened: OpenSession succeeded in binding a snapshot ReadAccessSession.
\* snapshot: the version the request's raw stream opened (0 before it opens).
\* served: the fused path answered this request.
\* servedVersion: the version whose rows it served (0 before it serves).
\* servedGated: the fused path served rows through BOTH AccessGate and an open
\*              ReadAccessSession.
\* servedLimitBelowGate: the fused path served rows with LIMIT pushed below gate.
\* registered: the version the process-wide runtime holds a plan for (0 for none).
\* uncommitted: that plan came from a definition no commit published.
\* pc: how far the request has got.
VARIABLES active, lowered, pinned, hasAccessGate, limitBelowGate, sessionOpened,
          snapshot, served, servedVersion, servedGated, servedLimitBelowGate,
          registered, uncommitted, pc

vars == <<active, lowered, pinned, hasAccessGate, limitBelowGate, sessionOpened,
          snapshot, served, servedVersion, servedGated, servedLimitBelowGate,
          registered, uncommitted, pc>>

Versions == 1 .. 4

Init == /\ active \in Versions
        /\ lowered = 0
        /\ pinned = FALSE
        /\ hasAccessGate = FALSE
        /\ limitBelowGate = FALSE
        /\ sessionOpened = FALSE
        /\ snapshot = 0
        /\ served = FALSE
        /\ servedVersion = 0
        /\ servedGated = FALSE
        /\ servedLimitBelowGate = FALSE
        /\ registered = 0
        /\ uncommitted = FALSE
        /\ pc = "lower"

\* The request lowers its plan against the active version it sees.
\* AccessGateCheck controls whether AccessGate is emitted for inline-policied
\* versions; LimitPushdownGate controls whether LIMIT is withheld below gate.
Lower == /\ pc = "lower"
         /\ ~pinned
         /\ lowered' = active
         /\ hasAccessGate' = IF AccessGateCheck THEN HasInlinePolicy(active) ELSE FALSE
         /\ limitBelowGate' = IF LimitPushdownGate THEN FALSE ELSE HasInlinePolicy(active)
         /\ registered' = IF IsEligible(active) THEN active ELSE 0
         /\ uncommitted' = FALSE
         /\ pc' = "race"
         /\ UNCHANGED <<active, pinned, sessionOpened, snapshot, served,
                         servedVersion, servedGated, servedLimitBelowGate>>

\* The request selects the older policy-less version 1 and lowers against it.
Pin == /\ pc = "lower"
       /\ ~pinned
       /\ pinned' = TRUE
       /\ lowered' = 1
       /\ hasAccessGate' = FALSE
       /\ limitBelowGate' = FALSE
       /\ registered' = 1
       /\ uncommitted' = FALSE
       /\ pc' = "race"
       /\ UNCHANGED <<active, sessionOpened, snapshot, served, servedVersion,
                       servedGated, servedLimitBelowGate>>

\* Lowering inside an explicit writable transaction.
LowerInTxn == /\ pc = "lower"
              /\ lowered' = active
              /\ hasAccessGate' = IF AccessGateCheck THEN HasInlinePolicy(active) ELSE FALSE
              /\ limitBelowGate' = IF LimitPushdownGate THEN FALSE ELSE HasInlinePolicy(active)
              /\ registered' = IF CommittedGate THEN 0 ELSE active
              /\ uncommitted' = ~CommittedGate
              /\ pc' = "race"
              /\ UNCHANGED <<active, pinned, sessionOpened, snapshot, served,
                              servedVersion, servedGated, servedLimitBelowGate>>

\* Another request patches the collection between lowering and opening:
\*  - from policy-less (1) to inline policy P1 (2) or unresolved policy_cid (3)
\*  - from inline policy P1 (2) to unresolved policy_cid (3) or swapped policy P2 (4)
WriterCommit == /\ pc = "race"
                /\ \/ /\ active = 1
                      /\ \E next \in {2, 3} : active' = next
                   \/ /\ active = 2
                      /\ \E next \in {3, 4} : active' = next
                /\ pc' = "open"
                /\ UNCHANGED <<lowered, pinned, hasAccessGate, limitBelowGate,
                                sessionOpened, snapshot, served, servedVersion,
                                servedGated, servedLimitBelowGate, registered,
                                uncommitted>>

\* The raw stream opens a snapshot: the selected version when pinned, else active.
Open == /\ pc \in {"race", "open"}
        /\ snapshot' = IF pinned THEN lowered ELSE active
        /\ pc' = "admit"
        /\ UNCHANGED <<active, lowered, pinned, hasAccessGate, limitBelowGate,
                        sessionOpened, served, servedVersion, servedGated,
                        servedLimitBelowGate, registered, uncommitted>>

\* Stream admission checks eligibility, VersionCheck, and AccessGateCheck.
Admit == /\ pc = "admit"
         /\ LET eligible == IsEligible(lowered)
                versionOk == (VersionCheck => (snapshot = lowered /\ IsEligible(snapshot)))
                gateOk == (AccessGateCheck => (HasInlinePolicy(lowered) => hasAccessGate))
            IN IF eligible /\ versionOk /\ gateOk THEN
                 pc' = "session"
               ELSE
                 pc' = "done"
         /\ UNCHANGED <<active, lowered, pinned, hasAccessGate, limitBelowGate,
                         sessionOpened, snapshot, served, servedVersion,
                         servedGated, servedLimitBelowGate, registered, uncommitted>>

\* Decoupled ReadAccessSession acquisition on the opened snapshot.
\* A session may either open (sessionOpened' = TRUE) or fail to bind
\* (sessionOpened' = FALSE). With SessionRequiredGate, a gated or policied plan
\* cannot proceed without an open session; without SessionRequiredGate (RED),
\* execution proceeds without a session (modeling AllowAll without session).
OpenSession == /\ pc = "session"
               /\ \/ /\ (hasAccessGate \/ HasInlinePolicy(lowered))
                     /\ sessionOpened' = TRUE
                     /\ pc' = "serve"
                  \/ /\ sessionOpened' = FALSE
                     /\ IF SessionRequiredGate /\ (hasAccessGate \/ HasInlinePolicy(lowered)) THEN
                          pc' = "done"
                        ELSE
                          pc' = "serve"
               /\ UNCHANGED <<active, lowered, pinned, hasAccessGate,
                               limitBelowGate, snapshot, served, servedVersion,
                               servedGated, servedLimitBelowGate, registered,
                               uncommitted>>

\* The fused path answers from the open snapshot unless PinnedGate blocks it.
Serve == /\ pc = "serve"
         /\ ~served
         /\ (PinnedGate => ~pinned)
         /\ served' = TRUE
         /\ servedVersion' = snapshot
         /\ servedGated' = (hasAccessGate /\ sessionOpened)
         /\ servedLimitBelowGate' = limitBelowGate
         /\ pc' = "done"
         /\ UNCHANGED <<active, lowered, pinned, hasAccessGate, limitBelowGate,
                         sessionOpened, snapshot, registered, uncommitted>>

Next == Lower \/ Pin \/ LowerInTxn \/ WriterCommit \/ Open \/ Admit \/ OpenSession \/ Serve

Spec == Init /\ [][Next]_vars

\* The fused path answers only rows of the version it lowered its plan against
\* (preventing both unpolicied->policied bypass and P1->P2 policy-swap serves).
INV_NoStaleServe == served => servedVersion = lowered

\* The fused path never serves an unresolved policy_cid, never serves an
\* inline-policied version without both AccessGate and an open ReadAccessSession
\* bound to the same version, and never serves a pinned older version of a
\* collection whose active version carries a policy.
INV_NoAcpBypass == served =>
  /\ ~HasUnresolvedPolicy(servedVersion)
  /\ (HasInlinePolicy(servedVersion) => (servedGated /\ servedVersion = lowered))
  /\ (pinned => ~HasPolicy(active))

\* A policied collection never serves rows with LIMIT pushed below AccessGate.
INV_NoLimitBelowGate == served => (HasInlinePolicy(servedVersion) => ~servedLimitBelowGate)

\* The process-wide runtime never holds a plan for a definition no commit published.
INV_NoUncommittedBinding == ~uncommitted

====
