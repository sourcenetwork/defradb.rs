---- MODULE ViewSwitch ----
\* The story. A view-only peer holds a view's output without its sources, so
\* it can never rebuild the view itself. It serves one definition of the
\* view, the active one, from one generation of local view state, and h/vg/
\* says which generation is served and which one (if any) is being built.
\* ViewGeneration.tla models generations on a node that maintains a view;
\* this model is the view-only peer's side of the same record.
\*
\* Who acts:
\*   - version sync, which brings view definitions; they always arrive
\*     inactive, so they change nothing a node serves;
\*   - a user, who activates a definition the node holds, or refreshes the
\*     view;
\*   - the network edge, which runs one pull loop per view (single-flight):
\*     it asks the connected peers for a snapshot of the building
\*     definition's view-level tree, waits a jittered backoff (capped at 10
\*     minutes; the clock is abstract here) after an attempt that finds no
\*     peer, and fetches the snapshot's entries;
\*   - admission transactions, which take a fetched entry into the building
\*     generation after a validated read of h/vg/;
\*   - the switch, one transaction that makes the building generation the
\*     served one once every snapshot entry is admitted or superseded there;
\*   - remote peers, which come to serve a definition, write new versions of
\*     its groups again and again without end, push them, and drop off the
\*     network and come back;
\*   - the sweep, which removes generations nobody serves or builds.
\*
\* What can happen: a user activates a held definition, and the peer
\* allocates a building generation and starts a full pull into it, while the
\* old definition keeps serving; a pull can find no peer yet, and then waits
\* and tries again with no deadline; a push under the building definition is
\* admitted into the building generation and starts an attempt at once; an
\* attempt can fail partway, keeping what it admitted; a second activation
\* wins over the first, whose generation is abandoned and whose retries end;
\* a refresh is a full pull of the active definition into a new generation.
\*
\* What must never happen: the peer serves a building generation before its
\* snapshot is covered; it serves an abandoned generation; anything writes
\* into an abandoned or swept generation; anything but a user's activation or
\* refresh starts a switch; the backoff grows past its cap; a push under the
\* building definition lands in a backoff without ending it; the gauge
\* defradb.view.switch.pending says something other than "a switch waits";
\* the listing's Pending is negative, or reads 0 while an answered entry is
\* still missing from the build.
\* Once no switch is pending, the served definition is the last activated.
\* And if, after the user stops, a reachable peer serves the active
\* definition, the switch eventually completes.
\*
\* Version numbers. Remote peers write without end, so raw version numbers
\* would grow without bound. Only the order of versions of one group matters
\* (a newer one supersedes an older one; equal ones are the same block), so
\* after every step the model renumbers each group's versions densely,
\* keeping their order and equalities (Norm). Versions of different
\* definitions are never compared, so sharing one numbering is harmless.
\*
\* Code it models (planned code is marked so; the rest exists today):
\*   crates/database/db/src/merge/merge_handler/definition.rs process_collection_definition_delta
\*                                                    (a synced definition arrives inactive)
\*   crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version (activation)
\*   crates/database/db/src/view/ops.rs               DB::refresh_views (refresh on a view-only peer,
\*                                                    waiting through DB::wait_view_switches)
\*   crates/database/db/src/view/switch.rs            DB::start_view_switch (SwitchTo, Refresh: one
\*                                                    transaction that starts or joins the switch)
\*   crates/database/views/src/generation/switch.rs   start_switch (latest wins, a refresh joins),
\*                                                    complete_switch (SwitchRead/SwitchCommit: one
\*                                                    validated write of h/vg/)
\*   crates/database/views/src/generation/record.rs   GenerationRecord (h/vg/, with each generation's role)
\*   crates/database/views/src/sync/admit.rs          admit_versions (AdmitRead/AdmitCommit: validated
\*                                                    admission of a pulled version)
\*   crates/database/db/src/view/switch_run.rs        DB::complete_view_switch (the switch transaction),
\*                                                    DB::view_switch_local (the building generation's
\*                                                    tree, so every snapshot entry it lacks is fetched),
\*                                                    DB::set_view_switch_status (the listing's Reason
\*                                                    and Pending)
\*   crates/surfaces/p2p-adapter/src/view_pull/switch.rs SwitchPull (the single-flight loop at the
\*                                                    edge: Follow, Attempt, Tick, Interrupt, its capped
\*                                                    jittered backoff, the wake a start or join sends)
\*   crates/surfaces/p2p-adapter/src/view_pull/puller.rs ViewPuller::pull_switch (one attempt: the
\*                                                    answered snapshot, Covered as PeerPull::complete)
\*   crates/building-blocks/telemetry/src/view_switch.rs set_view_switch_pending (the gauge
\*                                                    defradb.view.switch.pending)
\*   crates/database/p2p/src/sync/receive_gate.rs     ArrivalRefusal (a push under a definition not served)
\*   crates/database/views/src/generation/sweep.rs   sweep_page (the sweep)
\* Planned code, named by module path as no file exists yet:
\*   planned: db::view::generation::record::ViewGenerationRecord (h/vg/)
\*   planned: db::view::generation::switch::switch_to_pulled (the completion test and the switch)
\*   planned: db::view::sync::admit::admit_pulled_version (validated admission of a pulled version)
\*   planned: p2p_adapter::view_sync::switch_pull::SwitchPull (the single-flight retry loop at the
\*            edge, its backoff, the defradb.view.switch.pending gauge)
EXTENDS Naturals, Integers, FiniteSets

CONSTANTS
  Defs,          \* the view definitions version sync can bring
  Groups,        \* the view's groups (the view-level tree's entries, one per group here)
  Peers,         \* the remote peers this node can connect to
  G,             \* how many generations can be allocated in a run (activations plus refreshes)
  Cap,           \* the backoff cap, in abstract backoff steps (10 minutes in the code)
  Activations,   \* how many activations a user may make
  Refreshes,     \* how many refreshes a user may make
  Fails,         \* how many attempts may fail partway for no visible reason
  PeerMoves,     \* how many times a peer may change the definition it serves
  Disconnects,   \* how many times a peer may drop off the network
  SyncActivates, \* "Off": a synced definition arrives inactive | "On" (bug): its arrival activates it
  Completion,    \* "Snapshot": switch once the answered snapshot is covered | "LiveRoot" (bug): once
                 \* equal to the responder's live root | "Arrived" (bug): with whatever has arrived
  AdmitCheck,    \* "On": a pulled admission validates its read of h/vg/ | "Off" (bug): it does not
  SwitchCheck,   \* "On": the switch validates its read of h/vg/ | "Off" (bug): it does not
  ExistCheck,    \* "Off": a pull admits every snapshot entry | "On" (bug): it skips one held in another generation
  PushStarts,    \* "On": a push under the building definition starts an attempt | "Off" (bug): it waits
  CapBackoff,    \* "On": the backoff stops growing at Cap | "Off" (bug): it grows past it
  Gauge,         \* "Switch": the gauge is 1 while a switch waits | "Attempt" (bug): only while an attempt runs
  PendingRule    \* "Settled": n counts the answer's entries admitted or superseded | "BuildCount" (bug): the build's whole entry count

\* Every constant takes one of its allowed values.
ASSUME G \in Nat /\ G >= 1 /\ Cap \in Nat
ASSUME {Activations, Refreshes, Fails, PeerMoves, Disconnects} \subseteq Nat
ASSUME SyncActivates \in {"On", "Off"} /\ Completion \in {"Snapshot", "LiveRoot", "Arrived"}
ASSUME {AdmitCheck, SwitchCheck, ExistCheck, PushStarts, CapBackoff} \subseteq {"On", "Off"}
ASSUME Gauge \in {"Switch", "Attempt"}
\* So does the rule for the listing's progress count.
ASSUME PendingRule \in {"Settled", "BuildCount"}

\* The generation slots; 0 means "no generation".
Gens == 1..G
\* A transaction that has not read h/vg/ holds this instead of a read.
NoSnap == [s |-> -1, b |-> -1]
\* No admission transaction is open.
NoAdm == [gen |-> 0, grp |-> 0, snap |-> NoSnap]

VARIABLES
  held,       \* the definitions this node holds (synced or local)
  active,     \* the active definition, or "none" before the first activation
  userActs,   \* ghost: the definitions a user has activated
  vg,         \* h/vg/: s the served generation, b the building one (0 when none)
  nextGen,    \* the next generation ID Db::allocate hands out (never reused)
  gdef,       \* per generation: the definition it holds output of
  status,     \* per generation: "free" (not allocated), "live" or "swept"
  origin,     \* ghost, per generation: what allocated it: "activate", "refresh" or "sync"
  abandoned,  \* ghost: generations a later activation abandoned
  coveredAt,  \* ghost, per generation: whether its snapshot was covered when it switched
  rv,         \* per group, per definition: the newest version the remote peers have written
  gv,         \* per group, per generation: the version admitted there (0: none)
  sv,         \* per group: the version the answered snapshot names (0: no snapshot)
  av,         \* per group: the version an open admission transaction fetched (0: none)
  pdef,       \* per peer: the definition it serves, or "none"
  conn,       \* per peer: whether it is connected
  pgen,       \* the generation the edge's pull loop fills (0: the loop is idle)
  pstate,     \* the loop's state: "idle", "due" (an attempt may start), "backoff" or "inflight"
  delay,      \* the loop's current backoff step
  resp,       \* the peer that answered the current attempt, or "none"
  ans,        \* whether the current attempt holds an answered snapshot
  ar,         \* the open admission transaction, or NoAdm
  sr,         \* the h/vg/ value an open switch transaction read, or NoSnap
  gauge,      \* defradb.view.switch.pending for this view: 0 or 1
  pushIgnored,\* ghost: a push under the building definition landed in a backoff it did not end
  wroteDead,  \* ghost: an admission wrote into an abandoned or swept generation
  actLeft,    \* activations left
  refLeft,    \* refreshes left
  failLeft,   \* unexplained attempt failures left
  moveLeft,   \* peer definition changes left
  discLeft    \* disconnects left

\* Every variable, for stuttering and fairness.
vars == <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
          rv, gv, sv, av, pdef, conn, pgen, pstate, delay, resp, ans, ar, sr, gauge,
          pushIgnored, wroteDead, actLeft, refLeft, failLeft, moveLeft, discLeft>>
\* The version tables, which most steps leave alone.
verVars == <<rv, gv, sv, av>>
\* The user's and the network's budgets.
budgets == <<actLeft, refLeft, failLeft, moveLeft, discLeft>>

\* What each variable may hold.
TypeOK ==
  \* Definitions held and active.
  /\ held \subseteq Defs /\ active \in Defs \cup {"none"}
  \* h/vg/ names generations or none.
  /\ vg \in [s : 0..G, b : 0..G]
  \* Generation tables.
  /\ gdef \in [Gens -> Defs \cup {"none"}] /\ status \in [Gens -> {"free", "live", "swept"}]
  \* Version tables hold renumbered versions.
  /\ rv \in [Groups -> [Defs -> Nat]] /\ gv \in [Groups -> [Gens -> Nat]]
  /\ sv \in [Groups -> Nat] /\ av \in [Groups -> Nat]
  \* The pull loop.
  /\ pgen \in 0..G /\ pstate \in {"idle", "due", "backoff", "inflight"}
  \* The gauge is a 0 or a 1.
  /\ gauge \in {0, 1}

\* ---------------------------------------------------------------------------
\* Renumbering versions densely, per group.

\* The versions some table holds for group x, 0 (none) left out.
Vals(R, GV, S, A, x) == ({R[x][d] : d \in Defs} \cup {GV[x][g] : g \in Gens} \cup {S[x], A[x]}) \ {0}
\* Version v's place among the versions V: 1 for the oldest; 0 stays 0.
Rank(V, v) == IF v = 0 THEN 0 ELSE Cardinality({u \in V : u <= v})
\* Set all four tables to the given raw ones, renumbered densely per group.
SetVers(R, GV, S, A) ==
  \* The remote peers' newest versions.
  /\ rv' = [x \in Groups |-> [d \in Defs |-> Rank(Vals(R, GV, S, A, x), R[x][d])]]
  \* What each generation admitted.
  /\ gv' = [x \in Groups |-> [g \in Gens |-> Rank(Vals(R, GV, S, A, x), GV[x][g])]]
  \* The answered snapshot.
  /\ sv' = [x \in Groups |-> Rank(Vals(R, GV, S, A, x), S[x])]
  \* The open admission's fetched version.
  /\ av' = [x \in Groups |-> Rank(Vals(R, GV, S, A, x), A[x])]
\* The newest of a nonempty set of numbers.
Max(V) == CHOOSE v \in V : \A u \in V : u <= v
\* No snapshot: every group's entry is 0.
NoSv == [x \in Groups |-> 0]

\* ---------------------------------------------------------------------------
\* Starting state: nothing held, nothing active, nothing served.

Init ==
  \* A view-only peer that holds no definition yet.
  /\ held = {} /\ active = "none" /\ userActs = {}
  \* Nothing served or built: the first activation allocates the first generation.
  /\ vg = [s |-> 0, b |-> 0] /\ nextGen = 1
  \* Every generation slot is unallocated.
  /\ gdef = [g \in Gens |-> "none"] /\ status = [g \in Gens |-> "free"]
  \* Nothing allocated, abandoned or switched to.
  /\ origin = [g \in Gens |-> "none"] /\ abandoned = {} /\ coveredAt = [g \in Gens |-> FALSE]
  \* Every definition's groups have one version on the remote peers.
  /\ rv = [x \in Groups |-> [d \in Defs |-> 1]]
  \* Nothing admitted, answered or fetched locally.
  /\ gv = [x \in Groups |-> [g \in Gens |-> 0]] /\ sv = NoSv /\ av = NoSv
  \* No peer serves any definition yet; every peer is connected.
  /\ pdef = [p \in Peers |-> "none"] /\ conn = [p \in Peers |-> TRUE]
  \* The pull loop is idle.
  /\ pgen = 0 /\ pstate = "idle" /\ delay = 0 /\ resp = "none" /\ ans = FALSE
  \* No transaction is open.
  /\ ar = NoAdm /\ sr = NoSnap
  \* No switch waits; no ghost has fired.
  /\ gauge = 0 /\ pushIgnored = FALSE /\ wroteDead = FALSE
  \* The budgets.
  /\ actLeft = Activations /\ refLeft = Refreshes /\ failLeft = Fails
  /\ moveLeft = PeerMoves /\ discLeft = Disconnects

\* ---------------------------------------------------------------------------
\* Starting a switch: one transaction that reads and writes h/vg/ (validated),
\* so it is atomic here. The latest activation wins.

\* The gauge after the building generation becomes b: under the bug it only follows attempts.
GaugeFor(b) == IF Gauge = "Switch" THEN (IF b # 0 THEN 1 ELSE 0) ELSE gauge
\* The abandoned set after the building generation, if any, is abandoned.
AbandonB == IF vg.b # 0 THEN abandoned \cup {vg.b} ELSE abandoned

\* Make d the definition this node switches to; why says who started it.
SwitchTo(d, why) ==
  IF vg.b # 0 /\ gdef[vg.b] = d THEN
       \* d is already being built: nothing changes.
       UNCHANGED <<vg, nextGen, gdef, status, origin, abandoned, gauge>>
  ELSE IF vg.s # 0 /\ gdef[vg.s] = d THEN
       \* d is the one served: any switch is abandoned and nothing is built.
       /\ vg' = [vg EXCEPT !.b = 0]
       /\ abandoned' = AbandonB
       /\ gauge' = GaugeFor(0)
       /\ UNCHANGED <<nextGen, gdef, status, origin>>
  ELSE
       \* Otherwise any switch is abandoned and a new generation builds d.
       /\ nextGen <= G
       /\ vg' = [vg EXCEPT !.b = nextGen]
       /\ gdef' = [gdef EXCEPT ![nextGen] = d]
       /\ status' = [status EXCEPT ![nextGen] = "live"]
       /\ origin' = [origin EXCEPT ![nextGen] = why]
       /\ nextGen' = nextGen + 1
       /\ abandoned' = AbandonB
       /\ gauge' = GaugeFor(nextGen)

\* Version sync brings definition d. It arrives inactive (in the bug, its arrival activates it).
SyncDef(d) ==
  \* A definition the node does not hold yet.
  /\ d \notin held
  /\ held' = held \cup {d}
  /\ IF SyncActivates = "Off"
       \* Inactive: nothing served or built changes.
       THEN UNCHANGED <<active, vg, nextGen, gdef, status, origin, abandoned, gauge>>
       \* The bug: the synced definition becomes active and starts a switch.
       ELSE /\ active' = d
            /\ SwitchTo(d, "sync")
  \* Nothing else changes.
  /\ UNCHANGED <<userActs, coveredAt, verVars, pdef, conn, pgen, pstate, delay, resp, ans, ar, sr,
                 pushIgnored, wroteDead, budgets>>

\* A user activates held definition d (set_active_collection_version).
Activate(d) ==
  \* Activations are bounded, and only a held definition can be activated.
  /\ actLeft > 0 /\ d \in held
  /\ actLeft' = actLeft - 1
  \* d is active, and the user chose it.
  /\ active' = d
  /\ userActs' = userActs \cup {d}
  \* The switch it starts, abandons or leaves.
  /\ SwitchTo(d, "activate")
  \* Nothing else changes.
  /\ UNCHANGED <<held, coveredAt, verVars, pdef, conn, pgen, pstate, delay, resp, ans, ar, sr,
                 pushIgnored, wroteDead, refLeft, failLeft, moveLeft, discLeft>>

\* A user refreshes the view: a full pull of the active definition into a new
\* generation, or, while a switch to the active definition runs, joining it.
Refresh ==
  \* Refreshes are bounded, and something is active.
  /\ refLeft > 0 /\ active # "none"
  /\ refLeft' = refLeft - 1
  /\ IF vg.b # 0
       \* A switch of the active definition runs: the refresh joins it, for
       \* every scope. An All-scope view queues no follow-up here, unlike on a
       \* maintaining node: this peer holds no sources, so no write of its own
       \* can be missing from the running pull.
       THEN UNCHANGED <<vg, nextGen, gdef, status, origin, gauge>>
       \* Otherwise a new generation of the active definition is built by a full pull.
       ELSE /\ nextGen <= G
            /\ vg' = [vg EXCEPT !.b = nextGen]
            /\ gdef' = [gdef EXCEPT ![nextGen] = active]
            /\ status' = [status EXCEPT ![nextGen] = "live"]
            /\ origin' = [origin EXCEPT ![nextGen] = "refresh"]
            /\ nextGen' = nextGen + 1
            /\ gauge' = GaugeFor(nextGen)
  \* Nothing else changes; nothing is abandoned.
  /\ UNCHANGED <<held, active, userActs, abandoned, coveredAt, verVars, pdef, conn, pgen, pstate,
                 delay, resp, ans, ar, sr, pushIgnored, wroteDead, actLeft, failLeft, moveLeft,
                 discLeft>>

\* ---------------------------------------------------------------------------
\* The remote peers.

\* Peer p comes to serve definition d (it completed its own switch or rebuild).
PeerServe(p, d) ==
  \* Bounded, and a change.
  /\ moveLeft > 0 /\ pdef[p] # d
  /\ moveLeft' = moveLeft - 1
  /\ pdef' = [pdef EXCEPT ![p] = d]
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 verVars, conn, pgen, pstate, delay, resp, ans, ar, sr, gauge, pushIgnored,
                 wroteDead, actLeft, refLeft, failLeft, discLeft>>

\* Peer p drops off the network.
Disconnect(p) ==
  \* Bounded, and p is connected.
  /\ discLeft > 0 /\ conn[p]
  /\ discLeft' = discLeft - 1
  /\ conn' = [conn EXCEPT ![p] = FALSE]
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 verVars, pdef, pgen, pstate, delay, resp, ans, ar, sr, gauge, pushIgnored,
                 wroteDead, actLeft, refLeft, failLeft, moveLeft>>

\* Peer p comes back.
Reconnect(p) ==
  \* p is away.
  /\ ~conn[p]
  /\ conn' = [conn EXCEPT ![p] = TRUE]
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 verVars, pdef, pgen, pstate, delay, resp, ans, ar, sr, gauge, pushIgnored,
                 wroteDead, budgets>>

\* Some node maintaining definition d writes a new version of group x: the
\* remote peers' version of it moves past every version known so far. Unbounded.
\* Only a definition some peer serves is written: versions of one nobody here
\* can reach never meet this node, so writing them would only grow the model.
RemoteWrite(d, x) ==
  \* Some peer serves d.
  /\ \E p \in Peers : pdef[p] = d
  \* The raw new version is one past the newest known for x; then renumber.
  /\ SetVers([rv EXCEPT ![x][d] = Max(Vals(rv, gv, sv, av, x)) + 1], gv, sv, av)
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 pdef, conn, pgen, pstate, delay, resp, ans, ar, sr, gauge, pushIgnored,
                 wroteDead, budgets>>

\* The generations a version under definition d is admitted into: the served
\* and the building one, each only if it holds d. Any other definition is refused
\* (ViewDefinitionNotServed) and stored nowhere.
PushTargets(d) == {g \in {vg.s, vg.b} \ {0} : gdef[g] = d}

\* Connected peer p pushes its newest version of group x under the definition
\* it serves. Admission is one transaction reading h/vg/, so atomic here.
Push(p, x) ==
  \* A connected peer that serves a definition this node serves or builds.
  /\ conn[p] /\ pdef[p] # "none" /\ PushTargets(pdef[p]) # {}
  /\ LET d == pdef[p]
         T == PushTargets(d)
         v == rv[x][d]
         \* A push into the building generation names a peer worth asking: an attempt starts now.
         wake == vg.b \in T /\ pgen = vg.b /\ pstate = "backoff"
     IN
     \* Each target keeps the newer of what it has and the pushed version.
     /\ SetVers(rv, [gv EXCEPT ![x] = [g \in Gens |-> IF g \in T /\ gv[x][g] < v THEN v ELSE gv[x][g]]],
                sv, av)
     \* The loop leaves its backoff, unless the bug ignores the push.
     /\ pstate' = IF wake /\ PushStarts = "On" THEN "due" ELSE pstate
     /\ pushIgnored' = (pushIgnored \/ (wake /\ PushStarts = "Off"))
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 pdef, conn, pgen, delay, resp, ans, ar, sr, gauge, wroteDead, budgets>>

\* ---------------------------------------------------------------------------
\* The edge's pull loop: single-flight per view, so there is exactly one.

\* The gauge after the loop moves to state st: under the bug it follows attempts.
GaugeAt(st) == IF Gauge = "Attempt" THEN (IF st = "inflight" THEN 1 ELSE 0) ELSE gauge
\* The next backoff step: capped, or, in the bug, past the cap (held finite at Cap + 1).
NextDelay == IF CapBackoff = "On" THEN (IF delay < Cap THEN delay + 1 ELSE Cap)
             ELSE (IF delay <= Cap THEN delay + 1 ELSE delay)
\* Whether the loop works for the generation h/vg/ names as building.
Current == pgen # 0 /\ pgen = vg.b

\* The loop follows h/vg/: a new building generation replaces the one it
\* filled (the old one's retries end), and none ends the loop.
Follow ==
  \* h/vg/ names another building generation than the loop's, and no admission
  \* or switch transaction is open (each ends, committed or aborted, first).
  /\ pgen # vg.b /\ ar = NoAdm /\ sr = NoSnap
  /\ pgen' = vg.b
  \* A new switch may try at once; no switch means idle.
  /\ pstate' = IF vg.b = 0 THEN "idle" ELSE "due"
  /\ gauge' = GaugeAt(pstate')
  \* A fresh start: no backoff, no responder, no snapshot.
  /\ delay' = 0 /\ resp' = "none" /\ ans' = FALSE
  /\ SetVers(rv, gv, NoSv, av)
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 pdef, conn, ar, sr, pushIgnored, wroteDead, budgets>>

\* The peers that can answer for definition d: connected, and serving d.
Servers(d) == {p \in Peers : conn[p] /\ pdef[p] = d}

\* An attempt asks the connected peers. One that serves the building
\* definition answers with a snapshot of its tree; if none does, the loop backs off.
Attempt ==
  \* The loop is due, for the current building generation.
  /\ Current /\ pstate = "due"
  /\ IF Servers(gdef[pgen]) # {}
       \* Answered: the snapshot is the responder's tree as it is now.
       THEN /\ resp' = CHOOSE p \in Servers(gdef[pgen]) : TRUE
            /\ pstate' = "inflight" /\ ans' = TRUE /\ delay' = 0
            /\ SetVers(rv, gv, [x \in Groups |-> rv[x][gdef[pgen]]], av)
       \* Nobody serves it yet: wait a jittered backoff and try again, with no deadline.
       ELSE /\ pstate' = "backoff" /\ ans' = FALSE /\ delay' = NextDelay
            /\ UNCHANGED <<resp, verVars>>
  /\ gauge' = GaugeAt(pstate')
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 pdef, conn, pgen, ar, sr, pushIgnored, wroteDead, budgets>>

\* The backoff elapses (the Env clock is abstract): the loop may try again.
Tick ==
  /\ Current /\ pstate = "backoff"
  /\ pstate' = "due"
  /\ gauge' = GaugeAt("due")
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 verVars, pdef, conn, pgen, delay, resp, ans, ar, sr, pushIgnored, wroteDead,
                 budgets>>

\* Whether the responder can still give the snapshot's blocks.
RespOk == resp # "none" /\ conn[resp] /\ pdef[resp] = gdef[pgen]

\* An attempt fails partway: the responder went away, or (bounded) anything
\* else. What it admitted stays; the loop backs off and asks again.
Interrupt ==
  \* An attempt is running, and no admission or switch transaction is open
  \* (the switch is the attempt's last step: once it opens, the attempt is done).
  /\ Current /\ pstate = "inflight" /\ ar = NoAdm /\ sr = NoSnap
  \* Forced when the responder is gone; otherwise uses the failure budget.
  /\ \/ ~RespOk /\ UNCHANGED failLeft
     \/ RespOk /\ failLeft > 0 /\ failLeft' = failLeft - 1
  /\ pstate' = "backoff" /\ ans' = FALSE /\ delay' = NextDelay /\ resp' = "none"
  /\ gauge' = GaugeAt("backoff")
  \* The snapshot is gone with the attempt.
  /\ SetVers(rv, gv, NoSv, av)
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 pdef, conn, pgen, ar, sr, pushIgnored, wroteDead, actLeft, refLeft, moveLeft,
                 discLeft>>

\* Whether group x's snapshot entry is already held, as one version, in another
\* generation of the same definition (what the existence check would see).
HeldElsewhere(x) == \E h \in Gens : h # pgen /\ status[h] = "live" /\ gdef[h] = gdef[pgen] /\ gv[x][h] = sv[x]

\* Whether the pull still needs to fetch group x's snapshot entry: neither
\* admitted nor superseded in the building generation (and, in the bug, not held elsewhere).
Needed(x) == /\ sv[x] # 0 /\ gv[x][pgen] < sv[x]
             /\ ~(ExistCheck = "On" /\ HeldElsewhere(x))

\* The pull fetches group x's snapshot entry and opens its admission
\* transaction, which reads h/vg/ with a validated get.
AdmitRead(x) ==
  \* An answered attempt, a responder that still has the blocks, no admission open.
  /\ Current /\ pstate = "inflight" /\ ans /\ RespOk /\ ar = NoAdm /\ Needed(x)
  /\ ar' = [gen |-> pgen, grp |-> x, snap |-> vg]
  \* The fetched version is the one the snapshot names (blocks are content-addressed).
  /\ SetVers(rv, gv, sv, [av EXCEPT ![x] = sv[x]])
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 pdef, conn, pgen, pstate, delay, resp, ans, sr, gauge, pushIgnored, wroteDead,
                 budgets>>

\* The admission commits. If h/vg/ changed since its read, regolith aborts it.
AdmitCommit ==
  /\ ar # NoAdm
  /\ LET g == ar.gen
         x == ar.grp
     IN IF AdmitCheck = "On" /\ vg # ar.snap
          \* Aborted: nothing is written; the loop's next step sees h/vg/ as it is now.
          THEN /\ SetVers(rv, gv, sv, NoSv)
               /\ UNCHANGED wroteDead
          \* Committed (in the bug, on a stale read): the generation keeps the newer version.
          ELSE /\ SetVers(rv, [gv EXCEPT ![x][g] = IF gv[x][g] < av[x] THEN av[x] ELSE gv[x][g]], sv, NoSv)
               /\ wroteDead' = (wroteDead \/ g \in abandoned \/ status[g] # "live")
  /\ ar' = NoAdm
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 pdef, conn, pgen, pstate, delay, resp, ans, sr, gauge, pushIgnored, budgets>>

\* Whether generation g's answered snapshot is covered: every entry admitted
\* there, or superseded there by a newer admitted version of its group.
Covered(g) == ans /\ pgen = g /\ \A x \in Groups : gv[x][g] >= sv[x]

\* Whether the switch may start, by the completion test in use.
Ready(g) ==
  CASE Completion = "Snapshot" -> Covered(g)
    \* The bug: the building generation must equal the responder's live tree.
    [] Completion = "LiveRoot" -> ans /\ \A x \in Groups : gv[x][g] = rv[x][gdef[g]]
    \* The bug: switch with whatever has arrived.
    [] OTHER -> TRUE

\* The switch opens its transaction, reading h/vg/ with a validated get.
SwitchRead ==
  \* The loop's attempt is running, its generation is ready, no switch is open.
  /\ Current /\ pstate = "inflight" /\ sr = NoSnap /\ Ready(pgen)
  /\ sr' = vg
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, status, origin, abandoned, coveredAt,
                 verVars, pdef, conn, pgen, pstate, delay, resp, ans, ar, gauge, pushIgnored,
                 wroteDead, budgets>>

\* The switch commits: in one write the building generation becomes served.
SwitchCommit ==
  /\ sr # NoSnap
  /\ IF SwitchCheck = "On" /\ vg # sr
       \* Aborted by a change of h/vg/ (an activation won): nothing changes.
       THEN UNCHANGED <<vg, coveredAt, gauge>>
       \* Committed (in the bug, on a stale read).
       ELSE LET g == sr.b IN
            /\ vg' = [s |-> g, b |-> 0]
            \* Record whether its snapshot was covered when it went live.
            /\ coveredAt' = [coveredAt EXCEPT ![g] = Covered(g)]
            \* No switch waits any more.
            /\ gauge' = IF Gauge = "Switch" THEN 0 ELSE gauge
  /\ sr' = NoSnap
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, nextGen, gdef, status, origin, abandoned, verVars, pdef,
                 conn, pgen, pstate, delay, resp, ans, ar, pushIgnored, wroteDead, budgets>>

\* ---------------------------------------------------------------------------
\* The sweep removes a generation nobody serves or builds.

Sweep(g) ==
  \* A live generation h/vg/ does not name.
  /\ status[g] = "live" /\ g \notin {vg.s, vg.b}
  /\ status' = [status EXCEPT ![g] = "swept"]
  \* Its versions go.
  /\ SetVers(rv, [x \in Groups |-> [gv[x] EXCEPT ![g] = 0]], sv, av)
  \* Nothing else changes.
  /\ UNCHANGED <<held, active, userActs, vg, nextGen, gdef, origin, abandoned, coveredAt, pdef,
                 conn, pgen, pstate, delay, resp, ans, ar, sr, gauge, pushIgnored, wroteDead,
                 budgets>>

\* ---------------------------------------------------------------------------

\* Every step of the edge loop and the transactions it starts.
LoopStep == Follow \/ Attempt \/ Tick \/ (Interrupt /\ ~RespOk) \/ (\E x \in Groups : AdmitRead(x))
            \/ AdmitCommit \/ SwitchRead \/ SwitchCommit

\* Everything that can happen next.
Next ==
  \/ \E d \in Defs : SyncDef(d) \/ Activate(d)
  \/ Refresh
  \/ \E p \in Peers : Disconnect(p) \/ Reconnect(p) \/ (\E d \in Defs : PeerServe(p, d))
  \/ \E d \in Defs, x \in Groups : RemoteWrite(d, x)
  \/ \E p \in Peers, x \in Groups : Push(p, x)
  \/ Follow \/ Attempt \/ Tick \/ Interrupt \/ (\E x \in Groups : AdmitRead(x)) \/ AdmitCommit
  \/ SwitchRead \/ SwitchCommit
  \/ \E g \in Gens : Sweep(g)

\* The loop's retries and transactions keep running (weak fairness of the
\* retry); the sweep keeps running. Nothing forces the network or the user.
Fairness == WF_vars(LoopStep) /\ \A g \in Gens : WF_vars(Sweep(g))

\* The whole behaviour.
Spec == Init /\ [][Next]_vars /\ Fairness

\* ---------------------------------------------------------------------------
\* What must always hold.

\* The served generation is never one whose snapshot was not covered when it switched.
INV_ServingCovered == vg.s # 0 => coveredAt[vg.s]

\* An abandoned generation never becomes served.
INV_AbandonedNeverServes == vg.s \notin abandoned

\* Nothing is ever written into an abandoned or swept generation.
INV_NoWriteAbandoned == ~wroteDead

\* A swept generation holds nothing.
INV_DeadGenEmpty == \A g \in Gens : status[g] = "swept" => \A x \in Groups : gv[x][g] = 0

\* The sweep never removes the served or the building generation.
INV_SweepSafe == \A g \in {vg.s, vg.b} \ {0} : status[g] = "live"

\* Only a user's activation or refresh starts a switch, and only a user makes a definition active.
INV_OnlyActivationStarts == /\ \A g \in Gens : status[g] # "free" => origin[g] \in {"activate", "refresh"}
                            /\ active \in userActs \cup {"none"}

\* The building generation is always of the active definition.
INV_BuildingIsActive == vg.b # 0 => gdef[vg.b] = active

\* Once no switch is pending, the served definition is the last activated.
INV_ServesLast == (vg.b = 0 /\ vg.s # 0) => gdef[vg.s] = active

\* defradb.view.switch.pending is 1 exactly while a switch waits.
INV_GaugeExact == gauge = IF vg.b # 0 THEN 1 ELSE 0

\* ---- The switch's progress, as the view listing shows it ----
\* N: how many entries the answered snapshot holds.
AnswerCount == Cardinality({x \in Groups : sv[x] > 0})
\* The snapshot entries generation g has admitted, or holds a newer version of.
SettledIn(g) == {x \in Groups : sv[x] > 0 /\ gv[x][g] >= sv[x]}
\* The snapshot entries generation g still waits on.
UnsettledIn(g) == {x \in Groups : sv[x] > 0 /\ gv[x][g] < sv[x]}
\* n: the most the code can show, every snapshot entry settled; under the
\* bug, every entry the build holds, pushed groups the snapshot never named
\* included. The code counts only the entries the current attempt admitted
\* or superseded, so after an attempt that failed partway it shows less than
\* this (the walk skips what the earlier attempt settled): its n is anywhere
\* from 0 up to this one, never above it.
ShownDone(g) == IF PendingRule = "Settled" THEN Cardinality(SettledIn(g))
                ELSE Cardinality({x \in Groups : gv[x][g] > 0})
\* Pending as the listing shows it: N less n.
ShownPending(g) == AnswerCount - ShownDone(g)

\* While a pull holds an answer, Pending can be trusted the way the code
\* promises, for any n from 0 up to ShownDone: n never counts an entry the
\* build still waits on, so Pending is never negative, and it reads 0 only
\* once the build holds every answered entry, when the switch can complete.
\* It may read more than the entries still missing (the code's count after a
\* failed attempt); exact counting would cost an extra read per page, and
\* the user chose not to pay it.
INV_PendingSound == (ans /\ pgen # 0) =>
                      \* n counts only entries the build has settled ...
                      /\ ShownDone(pgen) <= Cardinality(SettledIn(pgen))
                      \* ... so Pending never goes below zero ...
                      /\ ShownPending(pgen) >= 0
                      \* ... and zero means every answered entry is in the build.
                      /\ (ShownPending(pgen) = 0 => UnsettledIn(pgen) = {})

\* The backoff never grows past its cap.
INV_BackoffCapped == delay <= Cap

\* A push under the building definition never lands in a backoff without ending it.
INV_PushStartsAttempt == ~pushIgnored

\* Every safety property at once.
Safety == /\ INV_ServingCovered /\ INV_AbandonedNeverServes /\ INV_NoWriteAbandoned
          /\ INV_DeadGenEmpty /\ INV_SweepSafe /\ INV_OnlyActivationStarts /\ INV_BuildingIsActive
          /\ INV_ServesLast /\ INV_GaugeExact /\ INV_BackoffCapped /\ INV_PushStartsAttempt
          /\ INV_PendingSound

\* ---------------------------------------------------------------------------
\* What must eventually hold.

\* A connected peer serves the active definition (or nothing is active).
Reachable == active = "none" \/ Servers(active) # {}

\* If, from some point on, a reachable peer serves the active definition, then
\* (the user's requests being bounded) the switch eventually completes and the
\* node serves the last activated definition for good.
PROP_SwitchCompletes ==
  (<>[]Reachable) => <>[](vg.b = 0 /\ (active = "none" \/ (vg.s # 0 /\ gdef[vg.s] = active)))
====
