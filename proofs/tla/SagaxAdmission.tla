---- MODULE SagaxAdmission ----
\* The story, in plain words.
\*
\* A request is lowered against the collection definition the runner has cached,
\* then its raw stream opens a snapshot of its own, then rows are served. Nothing
\* orders those three steps against other requests: another request can patch the
\* collection in between (adding a field, or binding an access policy), committing
\* a newer version than the one the plan was lowered against.
\*
\* What can happen: the snapshot the stream opens is a newer version than the plan
\* was lowered against, so the eligibility decided on the cached (older) definition
\* says "no policy" while the snapshot the bytes come from is under one; or the
\* request selects an older version of the collection of its own, whose bytes the
\* fused path then serves.
\*
\* What must never happen: the fused path serves a collection version that carries
\* an access policy, or serves a selected older version of a collection whose active
\* version carries one. The fused path reads stored bytes and makes no access
\* decision, so either hands a caller rows the ordinary path's check would refuse.
\*
\* The guards:
\*  - VersionCheck: raw admission requires the snapshot's version to be the one the
\*    plan was lowered against, so the eligibility the plan decided is the one the
\*    stream's own snapshot is served under.
\*  - PinnedGate: a request that selects a collection version never answers on the
\*    fused path, because the version it selects may be the policy-less one a later
\*    version of the collection binds a policy to.
\*  - CommittedGate: a writable transaction never registers a definition it has not
\*    committed, so the process-wide bindings only hold committed definitions.
\*
\* crates/database/db/src/read/sagax_raw.rs raw_stream_matches, AutocommitScope::begin,
\* RawIndexStream::open; crates/engine/query/src/runner/query/select.rs
\* execute_select_attempt; crates/engine/query/src/runner/turn.rs
\* run_turn_with_delegation.

EXTENDS Integers

\* The guard switches: TRUE keeps a guard, FALSE removes it (a RED run).
CONSTANTS VersionCheck, PinnedGate, CommittedGate

\* Of the collection's two versions, the newer one carries an access policy: version
\* 1 is the definition a collection starts as, and version 2 is what the policy patch
\* this model races commits.
HasPolicy(v) == v = 2

\* active: the collection version a fresh snapshot loads.
\* lowered: the version the request lowered its plan against (0 before it lowers).
\* pinned: the request selects a collection version of its own.
\* snapshot: the version the request's raw stream opened (0 before it opens).
\* served: the fused path answered this request.
\* servedVersion: the version whose rows it served (0 before it serves).
\* registered: the version the process-wide runtime holds a plan for (0 for none).
\* uncommitted: that plan came from a definition no commit published.
\* pc: how far the request has got.
VARIABLES active, lowered, pinned, snapshot, served, servedVersion, registered,
          uncommitted, pc

\* Every state variable, for the steps that change none of them.
vars == <<active, lowered, pinned, snapshot, served, servedVersion, registered,
          uncommitted, pc>>

\* The collection has two versions, so the model stays finite.
Versions == 1 .. 2

\* At the start the older version is active, and the request has lowered, opened,
\* served or registered nothing.
Init == /\ active = 1
        /\ lowered = 0
        /\ pinned = FALSE
        /\ snapshot = 0
        /\ served = FALSE
        /\ servedVersion = 0
        /\ registered = 0
        /\ uncommitted = FALSE
        /\ pc = "lower"

\* The request lowers its plan against the version it sees and registers it: a
\* committed definition, so nothing is uncommitted afterwards.
Lower == /\ pc = "lower"
         /\ ~pinned
         /\ lowered' = active
         /\ registered' = active
         /\ uncommitted' = FALSE
         /\ pc' = "race"
         /\ UNCHANGED <<active, pinned, snapshot, served, servedVersion>>

\* The request selects the older version of the collection, and lowers against it.
Pin == /\ pc = "lower"
       /\ ~pinned
       /\ pinned' = TRUE
       /\ lowered' = 1
       /\ registered' = 1
       /\ uncommitted' = FALSE
       /\ pc' = "race"
       /\ UNCHANGED <<active, snapshot, served, servedVersion>>

\* The same lowering inside an explicit writable transaction: with the CommittedGate
\* the runtime registers nothing, and without it the runtime keeps the definition the
\* transaction has not committed.
LowerInTxn == /\ pc = "lower"
              /\ lowered' = active
              /\ registered' = IF CommittedGate THEN 0 ELSE active
              /\ uncommitted' = ~CommittedGate
              /\ pc' = "race"
              /\ UNCHANGED <<active, pinned, snapshot, served, servedVersion>>

\* Another request patches the collection between lowering and opening, committing a
\* newer version with an access policy.
WriterCommit == /\ pc = "race"
                /\ active = 1
                /\ active' = 2
                /\ pc' = "open"
                /\ UNCHANGED <<lowered, pinned, snapshot, served, servedVersion,
                                registered, uncommitted>>

\* The raw stream opens a snapshot: the selected version when the request pinned one,
\* which is what a pinned turn loads, and whichever version is active otherwise.
Open == /\ pc \in {"race", "open"}
        /\ snapshot' = IF pinned THEN lowered ELSE active
        /\ pc' = "admit"
        /\ UNCHANGED <<active, lowered, pinned, served, servedVersion, registered,
                        uncommitted>>

\* Admission decides on the cached definition the plan was lowered against, and with
\* the VersionCheck on what the stream's own snapshot holds. A refusal goes to the
\* ordinary path, which makes the access decision.
Admit == /\ pc = "admit"
         /\ LET eligible == ~HasPolicy(lowered)
                versionOk == (VersionCheck => snapshot = lowered)
            IN /\ (eligible /\ versionOk => pc' = "serve")
               /\ (~(eligible /\ versionOk) => pc' = "done")
         /\ UNCHANGED <<active, lowered, pinned, snapshot, served, servedVersion,
                        registered, uncommitted>>

\* The fused path answers from the open snapshot, unless the request is pinned and the
\* PinnedGate keeps it on the ordinary path.
Serve == /\ pc = "serve"
         /\ ~served
         /\ (PinnedGate => ~pinned)
         /\ served' = TRUE
         /\ servedVersion' = snapshot
         /\ pc' = "done"
         /\ UNCHANGED <<active, lowered, pinned, snapshot, registered, uncommitted>>

\* Any enabled step, or none: a request the fused path declines simply stops, and the
\* ordinary path's answer is outside this model.
Next == Lower \/ Pin \/ LowerInTxn \/ WriterCommit \/ Open \/ Admit \/ Serve

\* The full behaviour, every interleaving of those steps.
Spec == Init /\ [][Next]_vars

\* The fused path answers only rows of the version it lowered its plan against: the
\* eligibility it decided is the one the snapshot it serves is under.
INV_NoStaleServe == served => servedVersion = lowered

\* The fused path never serves a version under an access policy, and never serves a
\* selected older version of a collection whose active version carries one.
INV_NoAcpBypass == served =>
  (~HasPolicy(servedVersion) /\ (pinned => ~HasPolicy(active)))

\* The process-wide runtime never holds a plan for a definition no commit published.
INV_NoUncommittedBinding == ~uncommitted

====
