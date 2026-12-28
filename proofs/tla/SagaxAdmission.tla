---- MODULE SagaxAdmission ----
\* The story, in plain words.
\*
\* A request is lowered against the collection definition the runner has cached,
\* then its raw stream opens a snapshot of its own, then rows are served. Nothing
\* orders those three steps against other requests: another request can patch the
\* collection in between (adding a field, binding an inline access policy, or
\* syncing an unresolved policy CID), committing a newer version than the one the
\* plan was lowered against.
\*
\* A collection version has one of three policy states:
\*  - version 1: policy-less (`policy = None`, `policy_cid = None`), served
\*    directly on the fused path.
\*  - version 2: resolved inline policy (`policy = Some(..)`), eligible on the
\*    fused path ONLY when lowered with `AccessGate` (`hasAccessGate`) and
\*    executed against an active `ReadAccessSession` (`hasAccessSession`).
\*  - version 3: unresolved policy CID (`policy = None`, `policy_cid = Some(..)`),
\*    never eligible on the fused path.
\*
\* What can happen: the snapshot the stream opens is a newer version than the plan
\* was lowered against, so an ungated plan lowered against version 1 opens a
\* policied snapshot (version 2 or 3); or the request selects an older version of
\* the collection of its own whose policy-less lineage a later active version
\* bound a policy to; or a bug lowers an inline-policied version without
\* `AccessGate` / `ReadAccessSession`.
\*
\* What must never happen: the fused path serves a version with an unresolved
\* `policy_cid`, serves an inline-policied version without both `AccessGate` and
\* an active `ReadAccessSession`, or serves a selected older version of a
\* collection whose active version carries a policy.
\*
\* The guards:
\*  - VersionCheck: raw admission requires the snapshot's version to be the one the
\*    plan was lowered against (and eligible), so the policy gating the plan
\*    lowered matches the snapshot the bytes come from.
\*  - PinnedGate: a request that selects a collection version never answers on the
\*    fused path, because lowering against a selected older version could omit the
\*    active version's `AccessGate`.
\*  - AccessGateCheck: lowering an inline-policied collection emits `AccessGate`
\*    and execution binds an active `ReadAccessSession` (declining to the ordinary
\*    path if a snapshot-bound session cannot open).
\*  - CommittedGate: a writable transaction never registers a definition it has not
\*    committed, so the process-wide bindings only hold committed definitions.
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

\* The guard switches: TRUE keeps a guard, FALSE removes it (a RED run).
CONSTANTS VersionCheck, PinnedGate, CommittedGate, AccessGateCheck

\* Version 1 is policy-less; version 2 carries a resolved inline access policy
\* (admitted iff gated by AccessGate + ReadAccessSession); version 3 carries an
\* unresolved policy_cid (never admitted).
HasInlinePolicy(v) == v = 2
HasUnresolvedPolicy(v) == v = 3
HasPolicy(v) == HasInlinePolicy(v) \/ HasUnresolvedPolicy(v)
IsEligible(v) == ~HasUnresolvedPolicy(v)

\* active: the collection version a fresh snapshot loads.
\* lowered: the version the request lowered its plan against (0 before it lowers).
\* pinned: the request selects a collection version of its own.
\* hasAccessGate: the lowered plan carries a valid AccessGate for its scan.
\* hasAccessSession: execution bound an active ReadAccessSession on the snapshot.
\* snapshot: the version the request's raw stream opened (0 before it opens).
\* served: the fused path answered this request.
\* servedVersion: the version whose rows it served (0 before it serves).
\* servedGated: the fused path served rows through AccessGate + ReadAccessSession.
\* registered: the version the process-wide runtime holds a plan for (0 for none).
\* uncommitted: that plan came from a definition no commit published.
\* pc: how far the request has got.
VARIABLES active, lowered, pinned, hasAccessGate, hasAccessSession, snapshot,
          served, servedVersion, servedGated, registered, uncommitted, pc

\* Every state variable, for the steps that change none of them.
vars == <<active, lowered, pinned, hasAccessGate, hasAccessSession, snapshot,
          served, servedVersion, servedGated, registered, uncommitted, pc>>

\* The collection has three versions, so the model stays finite.
Versions == 1 .. 3

\* The request may arrive with any of the three policy states active, and has
\* lowered, opened, served or registered nothing yet.
Init == /\ active \in Versions
        /\ lowered = 0
        /\ pinned = FALSE
        /\ hasAccessGate = FALSE
        /\ hasAccessSession = FALSE
        /\ snapshot = 0
        /\ served = FALSE
        /\ servedVersion = 0
        /\ servedGated = FALSE
        /\ registered = 0
        /\ uncommitted = FALSE
        /\ pc = "lower"

\* The request lowers its plan against the version it sees and registers eligible
\* committed definitions. With AccessGateCheck, an inline-policied version lowers
\* with AccessGate; without it (RED), lowering omits AccessGate.
Lower == /\ pc = "lower"
         /\ ~pinned
         /\ lowered' = active
         /\ hasAccessGate' = IF AccessGateCheck THEN HasInlinePolicy(active) ELSE FALSE
         /\ registered' = IF IsEligible(active) THEN active ELSE 0
         /\ uncommitted' = FALSE
         /\ pc' = "race"
         /\ UNCHANGED <<active, pinned, hasAccessSession, snapshot, served,
                         servedVersion, servedGated>>

\* The request selects the older policy-less version 1 of the collection and
\* lowers against it (so the lowered plan carries no AccessGate).
Pin == /\ pc = "lower"
       /\ ~pinned
       /\ pinned' = TRUE
       /\ lowered' = 1
       /\ hasAccessGate' = FALSE
       /\ registered' = 1
       /\ uncommitted' = FALSE
       /\ pc' = "race"
       /\ UNCHANGED <<active, hasAccessSession, snapshot, served, servedVersion,
                       servedGated>>

\* The same lowering inside an explicit writable transaction: with CommittedGate
\* the runtime registers nothing, and without it the runtime keeps the definition
\* the transaction has not committed.
LowerInTxn == /\ pc = "lower"
              /\ lowered' = active
              /\ hasAccessGate' = IF AccessGateCheck THEN HasInlinePolicy(active) ELSE FALSE
              /\ registered' = IF CommittedGate THEN 0 ELSE active
              /\ uncommitted' = ~CommittedGate
              /\ pc' = "race"
              /\ UNCHANGED <<active, pinned, hasAccessSession, snapshot, served,
                              servedVersion, servedGated>>

\* Another request patches the policy-less collection between lowering and opening,
\* committing either a resolved inline policy (version 2) or an unresolved
\* policy_cid (version 3).
WriterCommit == /\ pc = "race"
                /\ active = 1
                /\ \E next \in {2, 3} : active' = next
                /\ pc' = "open"
                /\ UNCHANGED <<lowered, pinned, hasAccessGate, hasAccessSession,
                                snapshot, served, servedVersion, servedGated,
                                registered, uncommitted>>

\* The raw stream opens a snapshot: the selected version when the request pinned one,
\* which is what a pinned turn loads, and whichever version is active otherwise.
Open == /\ pc \in {"race", "open"}
        /\ snapshot' = IF pinned THEN lowered ELSE active
        /\ pc' = "admit"
        /\ UNCHANGED <<active, lowered, pinned, hasAccessGate, hasAccessSession,
                        served, servedVersion, servedGated, registered, uncommitted>>

\* Admission checks schema eligibility, VersionCheck on the stream's snapshot, and
\* AccessGateCheck + ReadAccessSession binding for inline-policied collections.
\* When a snapshot-bound ReadAccessSession cannot open, execution declines cleanly
\* to the ordinary path (`pc' = "done"`).
Admit == /\ pc = "admit"
         /\ LET eligible == IsEligible(lowered)
                versionOk == (VersionCheck => (snapshot = lowered /\ IsEligible(snapshot)))
                gateOk == (AccessGateCheck => (HasInlinePolicy(lowered) => hasAccessGate))
            IN IF eligible /\ versionOk /\ gateOk THEN
                 \/ /\ hasAccessSession' = hasAccessGate
                    /\ pc' = "serve"
                 \/ /\ hasAccessGate
                    /\ hasAccessSession' = FALSE
                    /\ pc' = "done"
               ELSE
                 /\ hasAccessSession' = FALSE
                 /\ pc' = "done"
         /\ UNCHANGED <<active, lowered, pinned, hasAccessGate, snapshot,
                         served, servedVersion, servedGated, registered, uncommitted>>

\* The fused path answers from the open snapshot, unless the request is pinned and
\* PinnedGate keeps it on the ordinary path.
Serve == /\ pc = "serve"
         /\ ~served
         /\ (PinnedGate => ~pinned)
         /\ served' = TRUE
         /\ servedVersion' = snapshot
         /\ servedGated' = (hasAccessGate /\ hasAccessSession)
         /\ pc' = "done"
         /\ UNCHANGED <<active, lowered, pinned, hasAccessGate, hasAccessSession,
                         snapshot, registered, uncommitted>>

\* Any enabled step, or none: a request the fused path declines simply stops, and the
\* ordinary path's answer is outside this model.
Next == Lower \/ Pin \/ LowerInTxn \/ WriterCommit \/ Open \/ Admit \/ Serve

\* The full behaviour, every interleaving of those steps.
Spec == Init /\ [][Next]_vars

\* The fused path answers only rows of the version it lowered its plan against: the
\* eligibility and AccessGate it decided match the snapshot it serves.
INV_NoStaleServe == served => servedVersion = lowered

\* The fused path never serves an unresolved policy_cid, never serves an
\* inline-policied version without both AccessGate and an active ReadAccessSession,
\* and never serves a selected older version of a collection whose active version
\* carries a policy.
INV_NoAcpBypass == served =>
  /\ ~HasUnresolvedPolicy(servedVersion)
  /\ (HasInlinePolicy(servedVersion) => servedGated)
  /\ (pinned => ~HasPolicy(active))

\* The process-wide runtime never holds a plan for a definition no commit published.
INV_NoUncommittedBinding == ~uncommitted

====
