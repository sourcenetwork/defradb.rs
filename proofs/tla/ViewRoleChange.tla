---- MODULE ViewRoleChange ----
\* The story. A node that lacks a collection a view reads cannot compute the
\* view, so it is a view-only peer for it: it serves output pulled from peers.
\* When the node later adds the missing collection, it can compute the view
\* itself, and becomes a node that maintains it. This model is that change of
\* role, from view-only to maintaining.
\*
\* Who acts:
\*   - a user, who adds the missing source collection, and refreshes the view;
\*   - source writes, which each read h/vg/ (which generations are live, and
\*     whether either maintains the view), then commit the write and, if a
\*     live generation maintains the view, a maintenance note in the same
\*     transaction;
\*   - the drain, which folds each owed note into every live generation that
\*     maintains the view;
\*   - a build, which decides its role once, when it starts: a rebuild from
\*     the source documents if the node holds every collection the view reads,
\*     a full pull from peers otherwise;
\*   - the switch, one transaction that makes the finished build the served
\*     generation and returns every refresh waiting on it;
\*   - a peer, which pushes a version of the view to this node, which admits
\*     it into its live generations or refuses it with ViewMaintainedHere.
\*
\* What can happen: a view-only pull is running when the user adds the
\* collection; writes to the new collection race a build starting; a refresh
\* arrives while a build of the other role runs; a peer pushes while the node
\* serves its pulled output and builds a maintained one.
\*
\* What must never happen: a generation that maintains the view is missing a
\* committed source write, with no note owed for it either (that write would
\* never show in the view); a refresh called once the node holds every
\* collection returns from a view-only pull, so its caller sees output that
\* leaves out the node's own documents. And once a refresh asks for it, the
\* node eventually serves a generation it maintains. A generation the node
\* maintains never holds another node's version (admission on maintaining
\* nodes is not built yet), and a push is refused with ViewMaintainedHere only
\* when no live generation would take it, so a node still serving pulled
\* output while it rebuilds keeps taking pushes into that output.
\*
\* The rules this model checks (#3647, Which nodes maintain a view):
\*   1. a build's role is fixed when it starts, and a running build goes on in
\*      the role it started with;
\*   2. a refresh joins a running build only if that build has the role the
\*      node would choose now; otherwise it replaces the build, and the
\*      refreshes waiting on the old build wait on the new one;
\*   3. a source write validates its read of h/vg/, so a write that decided
\*      "no note" before a maintaining build started aborts and runs again;
\*   4. the receiving generation's role decides admission: a push goes into
\*      every live view-only generation and into no maintained one, and is
\*      refused with ViewMaintainedHere only when every live generation
\*      maintains the view (defra.view.sync.admission.maintained_refusal).
\*
\* Abstractions. One view, one definition, one group: the definition and its
\* activation are ViewSwitch.tla's and ViewGeneration.tla's, and admission of
\* pushed versions is ViewPull.tla's. A generation's content is the set of
\* source writes it reflects (a view-only generation reflects none of this
\* node's own writes). A view-only pull and a rebuild's pages both end in one
\* Switch step; that they complete at all is ViewSwitch.tla's and
\* ViewGeneration.tla's to show. A push carries one version of the one
\* definition; whether it is valid, and whether its definition is served, is
\* ViewPush.tla's and ViewEligibility.tla's. A refresh of an All-scope view queues a
\* follow-up instead of joining (ViewGeneration.tla); the role rule applies to
\* both the same way, so only the join is modelled.
\*
\* Code it models (planned code is marked so; the rest exists today and changes):
\*   crates/database/db/src/view/ops.rs               DB::refresh_views (refresh: join or replace)
\*   crates/database/db/src/collection/ops/version.rs DB::set_active_collection_version (a build starts)
\*   crates/database/db/src/view/switch.rs      DB::split_by_role (the role decided in the
\*                                              transaction that starts the build, from the
\*                                              definitions held, through
\*                                              crates/database/views/src/role.rs view_role)
\*   crates/database/db/src/view/builds.rs      DB::run_view_builds (a view-only build starts a
\*                                              switch, DB::start_view_switch, and no rebuild)
\*   crates/database/views/src/generation/switch.rs start_switch, with
\*                                              crates/database/views/src/generation/build.rs
\*                                              start_build (a switch joins one of its
\*                                              definition; a rebuild replaces it)
\*   crates/database/views/src/generation/switch.rs complete_switch, with
\*                                              crates/database/db/src/view/switch_run.rs
\*                                              DB::complete_view_switch (a pull's Switch step,
\*                                              returning every refresh waiting on it) and
\*                                              DB::settle_view_switches (refreshes waiting on a
\*                                              pull a rebuild replaced return with the rebuild)
\*   crates/database/views/src/generation/record.rs GenerationRecord (h/vg/, with each
\*                                              generation's role)
\*   crates/database/views/src/sync/maintained.rs taking_generations, maintained_here (the
\*                                              receiving generation's role decides: a version
\*                                              goes only to live view-only generations, and
\*                                              is refused only when every live one maintains)
\*   crates/database/db/src/view/push.rs          DB::view_push_arrival (a direct push's verdict
\*                                              reads taking_generations and maintained_here)
\* Planned code, named by module path as no file exists yet:
\*   planned: db::owed::view_note::append_view_note (the note, after a validated read of h/vg/)
\*   planned: db::view::maintenance::drain::drain_view_notes
EXTENDS Naturals, FiniteSets

CONSTANTS
  MaxWrites,  \* how many source writes the run may commit
  Refreshes,  \* how many refreshes the user may call
  JoinRule,   \* "Role": join only a build of the role chosen now | "Any" (bug): join any running build
  RoleAt,     \* "Start": a build's role is fixed when it starts | "Switch" (bug): decided again at the switch
  WriteCheck, \* "On": a write validates its read of h/vg/ | "Off" (bug): it commits on a stale read
  MaxPushes,  \* how many pushes peers may send
  PushRule    \* "Gen": each generation's role decides | "Node" (bug): refuse if any live generation maintains | "All" (bug): admit into every live generation

\* Each switch is one of the values its comment lists.
ASSUME JoinRule \in {"Role", "Any"}
\* Same for the role rule.
ASSUME RoleAt \in {"Start", "Switch"}
\* Same for the write's check.
ASSUME WriteCheck \in {"On", "Off"}
\* Same for the push rule.
ASSUME PushRule \in {"Gen", "Node", "All"}

VARIABLES
  hasSrc,     \* whether the node holds every collection the view reads
  writes,     \* how many source writes have committed (write i is the i-th)
  pending,    \* a source write between its read of h/vg/ and its commit (on), or none (NoWrite)
  genVer,     \* a counter bumped on every change to h/vg/, so a read can be validated
  serving,    \* the served generation: its role and the writes it reflects
  building,   \* the running build: its role and the writes it reflects (on), or none (NoBuild)
  notes,      \* writes with a maintenance note owed and not yet drained
  waiters,    \* refreshes waiting on the running build: TRUE for one called once hasSrc held
  returned,   \* refreshes that returned: what they wanted and the role they were served
  refreshes,  \* how many refreshes the user has called
  pushes,     \* how many pushes peers have sent
  badRefusal  \* TRUE once a push was refused while a live view-only generation would have taken it

vars == <<hasSrc, writes, pending, genVer, serving, building, notes, waiters, returned, refreshes, pushes, badRefusal>>

\* No write in flight (a record, so TLC can compare it with a write that is).
NoWrite == [on |-> FALSE, owes |-> FALSE, ver |-> 0]
\* No build running (a record of the same shape as a build).
NoBuild == [on |-> FALSE, role |-> "ViewOnly", refl |-> {}, peer |-> FALSE]
\* The two roles a generation can have.
Roles == {"ViewOnly", "Maintain"}
\* The writes the node has committed so far.
Committed == 1..writes
\* The role a build starting now would take: maintain if every source is held.
RoleNow == IF hasSrc THEN "Maintain" ELSE "ViewOnly"
\* Whether some live generation, served or building, maintains the view.
LiveMaintains == \/ serving.role = "Maintain"
                 \/ building.on /\ building.role = "Maintain"
\* A new build of role r: a rebuild reads every committed write; a pull reads none.
NewBuild(r) == [on |-> TRUE, role |-> r, refl |-> IF r = "Maintain" THEN Committed ELSE {},
                peer |-> FALSE]
\* Whether some live generation, served or building, is view-only and would take a push.
LiveViewOnly == \/ serving.role = "ViewOnly"
                \/ building.on /\ building.role = "ViewOnly"
\* Generation g with a pushed version admitted into it, if it is live.
Admit(g) == IF g.on THEN [g EXCEPT !.peer = TRUE] ELSE g
\* Generation g with a pushed version admitted into it if it is live and view-only.
AdmitViewOnly(g) == IF g.role = "ViewOnly" THEN Admit(g) ELSE g

TypeOK ==
  \* hasSrc is a yes or no.
  /\ hasSrc \in BOOLEAN
  \* At most MaxWrites writes commit.
  /\ writes \in 0..MaxWrites
  \* A write in flight remembers whether it owes a note and the h/vg/ it read.
  /\ pending \in [on : BOOLEAN, owes : BOOLEAN, ver : Nat]
  \* The h/vg/ counter is a number.
  /\ genVer \in Nat
  \* The served generation has a role and a set of reflected writes.
  \* (and whether it holds another node's version).
  /\ serving \in [on : {TRUE}, role : Roles, refl : SUBSET (1..MaxWrites), peer : BOOLEAN]
  \* The building generation is the same shape, with a flag saying whether a build runs.
  /\ building \in [on : BOOLEAN, role : Roles, refl : SUBSET (1..MaxWrites), peer : BOOLEAN]
  \* Notes name committed writes.
  /\ notes \subseteq 1..MaxWrites
  \* Each waiter says whether it was called once the node held every source.
  /\ waiters \subseteq BOOLEAN
  \* Each returned refresh says what it wanted and what role served it.
  /\ returned \subseteq [want : BOOLEAN, role : Roles]
  \* The refresh count stays within its bound.
  /\ refreshes \in 0..Refreshes
  \* The push count stays within its bound.
  /\ pushes \in 0..MaxPushes
  \* The wrong-refusal flag is a yes or no.
  /\ badRefusal \in BOOLEAN

Init ==
  \* The node starts without the view's second source collection...
  /\ hasSrc = FALSE
  \* ...so no write to it has happened...
  /\ writes = 0
  \* ...and none is in flight.
  /\ pending = NoWrite
  \* h/vg/ has its first value.
  /\ genVer = 0
  \* The node serves a pulled generation, as a view-only peer.
  /\ serving = [on |-> TRUE, role |-> "ViewOnly", refl |-> {}, peer |-> FALSE]
  \* No build runs.
  /\ building = NoBuild
  \* No note is owed.
  /\ notes = {}
  \* No refresh waits...
  /\ waiters = {}
  \* ...or has returned...
  /\ returned = {}
  \* ...or has been called.
  /\ refreshes = 0
  \* No push has been sent...
  /\ pushes = 0
  \* ...or wrongly refused.
  /\ badRefusal = FALSE

\* The user adds the missing collection. It is empty, so no write exists yet.
AddCollection ==
  \* It happens once.
  /\ ~hasSrc
  \* The node now holds every collection the view reads.
  /\ hasSrc' = TRUE
  \* Nothing else changes: a running build goes on as it started.
  /\ UNCHANGED <<writes, pending, genVer, serving, building, notes, waiters, returned, refreshes, pushes, badRefusal>>

\* A source write reads h/vg/ to learn whether it owes the view a note.
WriteRead ==
  \* There is a collection to write to.
  /\ hasSrc
  \* One write is in flight at a time (enough to show the race).
  /\ ~pending.on
  \* The run's write bound is not yet reached.
  /\ writes < MaxWrites
  \* It owes a note if some live generation maintains the view, and remembers what it read.
  /\ pending' = [on |-> TRUE, owes |-> LiveMaintains, ver |-> genVer]
  \* Nothing else changes yet.
  /\ UNCHANGED <<hasSrc, writes, genVer, serving, building, notes, waiters, returned, refreshes, pushes, badRefusal>>

\* The write commits, with its note if it decided it owes one.
WriteCommit ==
  \* A write is in flight.
  /\ pending.on
  \* It ends either way.
  /\ pending' = NoWrite
  \* Under the guard, a changed h/vg/ aborts the attempt, which runs again from WriteRead.
  /\ IF WriteCheck = "On" /\ pending.ver # genVer
       \* Aborted: nothing commits.
       THEN UNCHANGED <<writes, notes>>
       \* Committed: one more write, and its note in the same transaction if owed.
       ELSE /\ writes' = writes + 1
            /\ notes' = IF pending.owes THEN notes \cup {writes + 1} ELSE notes
  \* Nothing else changes.
  /\ UNCHANGED <<hasSrc, genVer, serving, building, waiters, returned, refreshes, pushes, badRefusal>>

\* Fold generation g's reflected writes with write n if g maintains the view.
Fold(g, n) == IF g.on /\ g.role = "Maintain" THEN [g EXCEPT !.refl = @ \cup {n}] ELSE g

\* The drain applies one owed note to every live generation that maintains the view.
Drain ==
  \* Some note is owed; take any.
  /\ \E n \in notes :
       \* The served generation takes it if it maintains.
       /\ serving' = Fold(serving, n)
       \* So does the building one.
       /\ building' = Fold(building, n)
       \* The note is drained.
       /\ notes' = notes \ {n}
  \* Nothing else changes.
  /\ UNCHANGED <<hasSrc, writes, pending, genVer, waiters, returned, refreshes, pushes, badRefusal>>

\* The user refreshes the view.
Refresh ==
  \* The run's refresh bound is not yet reached.
  /\ refreshes < Refreshes
  \* One more refresh.
  /\ refreshes' = refreshes + 1
  \* It waits on a build; it remembers whether the node held every source at its call.
  /\ waiters' = waiters \cup {hasSrc}
  \* Which build it waits on:
  /\ IF building.on /\ (JoinRule = "Any" \/ building.role = RoleNow)
       \* A build of the right role runs: join it; h/vg/ does not change.
       THEN UNCHANGED <<building, genVer>>
       \* No build runs, or one of the other role does: start a build of the
       \* role chosen now, replacing any running build (its waiters stay, and
       \* now wait on the new one). Starting a build is a write to h/vg/.
       ELSE /\ building' = NewBuild(RoleNow)
            /\ genVer' = genVer + 1
  \* Nothing else changes.
  /\ UNCHANGED <<hasSrc, writes, pending, serving, notes, returned, pushes, badRefusal>>

\* The running build completes and the node switches to it.
Switch ==
  \* A build runs.
  /\ building.on
  \* The new served generation: the build's role, or (bug) a role decided again now.
  /\ serving' = [on |-> TRUE, role |-> IF RoleAt = "Switch" THEN RoleNow ELSE building.role,
                 refl |-> building.refl, peer |-> building.peer]
  \* No build runs now.
  /\ building' = NoBuild
  \* The switch writes h/vg/.
  /\ genVer' = genVer + 1
  \* Every waiting refresh returns, served by the switched generation's role.
  /\ returned' = returned \cup {[want |-> w, role |-> serving'.role] : w \in waiters}
  \* No refresh waits any more.
  /\ waiters' = {}
  \* Nothing else changes.
  /\ UNCHANGED <<hasSrc, writes, pending, notes, refreshes, pushes, badRefusal>>

\* A peer pushes a version of the view to this node.
Push ==
  \* The run's push bound is not yet reached.
  /\ pushes < MaxPushes
  \* One more push.
  /\ pushes' = pushes + 1
  \* How the node answers it:
  /\ CASE PushRule = "Gen" ->
            \* The rule: each live view-only generation takes it, no maintained one
            \* does, and it is refused only when no live generation is view-only.
            /\ serving' = AdmitViewOnly(serving)
            /\ building' = AdmitViewOnly(building)
            /\ badRefusal' = badRefusal
       [] PushRule = "Node" ->
            \* Bug: one node-wide flag; any live maintained generation refuses the
            \* push, even while the node serves pulled output that would take it.
            IF LiveMaintains
              THEN /\ UNCHANGED <<serving, building>>
                   /\ badRefusal' = (badRefusal \/ LiveViewOnly)
              ELSE /\ serving' = Admit(serving)
                   /\ building' = Admit(building)
                   /\ badRefusal' = badRefusal
       [] PushRule = "All" ->
            \* Bug: no role check; every live generation takes it, a maintained one too.
            /\ serving' = Admit(serving)
            /\ building' = Admit(building)
            /\ badRefusal' = badRefusal
  \* Nothing else changes.
  /\ UNCHANGED <<hasSrc, writes, pending, genVer, notes, waiters, returned, refreshes>>

Next == AddCollection \/ WriteRead \/ WriteCommit \/ Drain \/ Refresh \/ Switch \/ Push

\* Writes, the drain and switches are not left waiting forever.
Fairness == WF_vars(WriteCommit) /\ WF_vars(Drain) /\ WF_vars(Switch)

Spec == Init /\ [][Next]_vars /\ Fairness

\* A generation that maintains the view misses no committed write: each is in
\* it already or owed to it by a note.
Complete(g) == g.on /\ g.role = "Maintain" => Committed \subseteq g.refl \cup notes

\* No maintaining generation, served or building, has lost a write.
INV_NoLostWrite == Complete(serving) /\ Complete(building)

\* A refresh called once the node held every source returns only from a
\* generation the node maintains.
INV_RefreshMaintains == \A r \in returned : r.want => r.role = "Maintain"

\* A generation the node maintains holds no other node's version.
NoPeer(g) == g.on /\ g.role = "Maintain" => ~g.peer

\* No maintained generation, served or building, took another node's version.
INV_MaintainedTakesNoPeer == NoPeer(serving) /\ NoPeer(building)

\* No push was refused while a live view-only generation would have taken it.
INV_RefuseOnlyIfNoneTakes == ~badRefusal

\* All the safety properties.
Safety == /\ INV_NoLostWrite /\ INV_RefreshMaintains
          /\ INV_MaintainedTakesNoPeer /\ INV_RefuseOnlyIfNoneTakes

\* Once a refresh asks for it, the node eventually serves a maintained generation.
PROP_BecomesMaintainer == (TRUE \in waiters) ~> (serving.role = "Maintain")
====
