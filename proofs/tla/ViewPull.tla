------------------------------ MODULE ViewPull ------------------------------
\* THE STORY, in plain words.
\*
\* Who acts. One node, the puller, holds a view with one group. Two other
\* nodes, the responders, hold the same view and answer its pulls and push
\* its versions. A version of the group is a header (which names its parents
\* and its view definition) and the view items its output count names. The
\* versions that can ever exist are fixed below: three under definition A,
\* each the child of the one before (the last one has no output, so the tree
\* names its header under the reserved index), and one under definition B.
\*
\* What can happen, in any order:
\* * a responder moves its group on to the next version, builds and then
\*   serves definition B, pushes its current version (whole, or the header
\*   alone with the items fetched afterwards from its position keys);
\* * the puller maintains the view itself (a local write), when it does;
\* * the user activates a definition or asks for a refresh: a building
\*   generation starts, filled by a full pull;
\* * a pull runs: the responder answers from a snapshot of its serving tree
\*   (the definition and the entries), the puller fetches the snapshot's
\*   items and headers without recursion, writing a staging marker (d/vt/)
\*   for a version before storing its first block and recording each item
\*   under it; a version is admitted, compared with the group's heads and
\*   written to the head key, only once its header and all its items are
\*   local; a full pull completes, and its generation becomes the serving
\*   one, only when every entry of the snapshot is admitted there or
\*   superseded by a newer admitted version. A pull can fail at any point and
\*   start again; what it already stored stays staged;
\* * the sweep reclaims staged versions by its cases, planning on a snapshot
\*   and committing with a validated read of the marker and the head keys.
\*
\* What must never happen:
\* * a version whose header or items are not all local is a head (a partial
\*   admission, or a reclaim that dropped an admitted version's items);
\* * the staged count differs from the number of marker keys;
\* * a local item belongs to no admitted version and no marker;
\* * reclaim drops the header of a staged version it found to be an ancestor
\*   of an admitted head;
\* * a sync_documents pull removes an entry because the answer lacks it;
\* * a full pull switches before every snapshot entry is admitted or
\*   superseded, or switches to a tree a responder had not finished building;
\* * a generation that is no longer serving or building is written to;
\* * a head is an ancestor of another head (a lagging version came back);
\* and, liveness, a building generation eventually becomes serving.
\*
\* DESIGN ERRORS this model records, each with its fix modeled as GREEN and
\* the design as written as a RED.
\*
\* 1. The ancestry walk needs headers a view-only peer never fetched. #3647
\*    says a node sent an old header "already holds it and ignores it", and
\*    compares a received version with its heads by walking history. A
\*    view-only peer fetches headers without recursion, so it often lacks the
\*    headers between two versions, and a walk over local headers stops at the
\*    first one missing. The peer pulls a1, then a3 (a2 never fetched): the
\*    walk back from a3 stops at a2, so a3 does not replace a1 and both stay
\*    heads; the same happens when a lagging responder sends a1 after a3. A
\*    version is kept beside its own descendant (NoLaggingHead fails in
\*    MC_ViewPull_Red_AsWritten_LocalWalk.cfg). Fix (Walk = "Fetch"): before
\*    the admission transaction, at the network edge, the puller fetches the
\*    missing headers on the walk, headers only, back to the lower of the two
\*    priorities, so the comparison sees true ancestry.
\*
\* 2. Reclaim's ancestor case starves a refresh. #3647 drops a staged
\*    version's items once it is an ancestor of an admitted head. During a
\*    refresh on a view-only peer, a1 can be an ancestor of the serving
\*    generation's head a2 while the refresh's full pull, answered by a
\*    lagging responder, still needs a1 in the building generation: each
\*    attempt fetches a1's item and the sweep drops it again, so the refresh
\*    never completes (SwitchCompletes fails in
\*    MC_ViewPull_Red_AsWritten_AncAnyGen.cfg). Fix (AncAllGens = TRUE): the
\*    ancestor case applies only when the version is an ancestor of a head in
\*    every live generation of its definition; otherwise it is left to its
\*    pull, or to the deadline.
\*
\* A clarification the model also needs: the exception's "their blocks are
\* local" does not always hold (the sweep drops the items of a header that is
\* no longer a head), so a pull first decides, without a fetch, every entry
\* whose version is already a head or an ancestor of one in its generation
\* (Superseded), and fetches only the rest.
\*
\* Rust anchors. The pull is not written yet (#3726); planned: a module
\* view_pull under crates/database/p2p/src/sync/ (answer, walk, item and
\* header fetch, admission), and modules staging (d/vt/ markers, the staged
\* count) and reclaim (the sweep's reclaim cases) under
\* crates/database/db/src/view/. Existing code they build on:
\* crates/foundation/prolly/src/diff.rs diff, crates/foundation/prolly/src/tree.rs
\* Tree::root, crates/database/p2p/src/message/car.rs CarFetchRequest
\* (selective_blocks), crates/database/p2p/src/sync/receive_gate.rs, and the
\* generic contract proofs/tla/ProllySync.tla, whose root-as-entries
\* abstraction this model reuses (a snapshot is its entries).
EXTENDS Integers, FiniteSets

\* How many generations the puller can ever allocate.
CONSTANTS MaxGen
\* RMax1, RMax2: the furthest version under A responder 1 and responder 2
\* move their group to (responder 2 lags behind responder 1).
CONSTANTS RMax1, RMax2
\* Feature switches, to keep each run small: sync_documents pulls, whole
\* pushes, deferred pushes, local maintenance, and pulls failing at will.
CONSTANTS SyncPulls, Pushes, Deferred, Maintains, AllowFail
\* TtlFires: the staged deadline (view.staged_ttl) can pass at any moment.
\* The liveness runs set it FALSE: the deadline, 24 hours, is far longer than
\* a pull attempt, so it cannot keep dropping what each attempt fetches.
CONSTANTS TtlFires
\* Guards. GREEN sets each to its correct value; each RED breaks one.
\* TRUE: admission needs the header and every item local (FALSE: header only).
CONSTANTS AdmitComplete
\* TRUE: the reclaim commit validates the marker and head keys it read.
CONSTANTS ValidateMarker
\* TRUE: reclaim keeps the header of a staged version that is an ancestor.
CONSTANTS KeepAncestorHeader
\* "Existing": the staged count drops only when a marker existed; "Blind": on every range delete.
CONSTANTS StagedRule
\* TRUE: each fetched item is recorded under its version's marker.
CONSTANTS RecordItems
\* FALSE: a sync pull never acts on an entry the answer lacks.
CONSTANTS ActOnAbsence
\* "Snapshot": a full pull switches only once every snapshot entry is decided
\* and admitted or superseded; "Walk": once the blocks are fetched.
CONSTANTS CompletionTest
\* TRUE: a full pull admits snapshot entries whose headers are held and admitted.
CONSTANTS Exception
\* "Serving": a responder answers from its serving tree; "Building": from the one it builds.
CONSTANTS AnswerFrom
\* TRUE: admission checks with a validated read that its generation is still live.
CONSTANTS CheckGen
\* TRUE (the fix): reclaim's ancestor case needs the version to be an
\* ancestor of a head in every live generation of its definition.
CONSTANTS AncAllGens
\* "Fetch": the ancestry walk fetches missing headers first (the fix); "Local": local headers only.
CONSTANTS Walk

\* The two responders.
Resp == {1, 2}
\* The generations.
Gens == 1..MaxGen
\* The view definitions.
Defs == {"A", "B"}
\* The versions: 1 = a1, 2 = a2, 3 = a3 (no output), 4 = b1.
Ver == 1..4
\* Each version's definition.
VDef == <<"A", "A", "A", "B">>
\* Each version's parents, named in its header.
VPar == <<{}, {1}, {2}, {}>>
\* Each version's output count.
VCount == <<1, 1, 0, 2>>
\* The reserved output index (0xFFFFFFFF in the code).
Res == 9

\* Every version a version descends from (the true history).
RECURSIVE Anc(_)
\* Its parents, and their ancestors.
Anc(v) == VPar[v] \cup UNION {Anc(p) : p \in VPar[v]}
\* A version's priority: its height in the group's history.
Prio(v) == Cardinality(Anc(v)) + 1
\* The item blocks of a version, as <<version, index>>.
Items(v) == {<<v, i>> : i \in 0..(VCount[v] - 1)}
\* The tree entries for a version served as the group's winner: one per item,
\* or the reserved entry naming the header of an empty version; none for 0.
Entries(v) == IF v = 0 THEN {}
              ELSE IF VCount[v] = 0 THEN {<<Res, v>>}
              ELSE {<<i, v>> : i \in 0..(VCount[v] - 1)}
\* The versions a set of entries names.
VersOf(S) == {e[2] : e \in S}
\* The next version of definition A after v (0 means none yet).
ChildA(v) == v + 1

VARIABLES
  \* hdr: the headers the puller holds.
  hdr,
  \* itm: the item blocks the puller holds.
  itm,
  \* mk: the versions with a staging marker d/vt/[view]/[header CID].
  mk,
  \* mki: the item keys recorded under markers.
  mki,
  \* stagedC: the staged count (the defradb.view.staged gauge's source).
  stagedC,
  \* admd: headers held as admitted (admitted, or kept as admitted ancestors).
  admd,
  \* heads[g]: the group head key in generation g.
  heads,
  \* genDef[g]: the definition generation g builds ("none" before allocation).
  genDef,
  \* serving, building: the generation key h/vg/ (building 0: none).
  serving, building,
  \* nextGen: the next generation Db::allocate hands out.
  nextGen,
  \* act: the puller's active definition.
  act,
  \* dead: generations neither serving nor building any more.
  dead,
  \* pl: the one pull slot.
  pl,
  \* rc: a reclaim page's plan, between its snapshot and its commit.
  rc,
  \* rdef[r], rbld[r], rcur[r][d]: what responder r serves, whether it builds
  \* B, and its current version under each definition (0: none).
  rdef, rbld, rcur,
  \* Ghosts: bad events, set when they happen.
  droppedAnc, lost, badSwitch, partialServed, wroteDead

\* Every variable, for stuttering.
vars == <<hdr, itm, mk, mki, stagedC, admd, heads, genDef, serving, building,
          nextGen, act, dead, pl, rc, rdef, rbld, rcur,
          droppedAnc, lost, badSwitch, partialServed, wroteDead>>

\* The puller's state that pulls, pushes and writes change.
store == <<hdr, itm, mk, mki, stagedC, admd, heads>>
\* The responders' state.
resp == <<rdef, rbld, rcur>>
\* The ghosts.
ghosts == <<droppedAnc, lost, badSwitch, partialServed, wroteDead>>
\* The generation key and the activation state.
gens == <<genDef, serving, building, nextGen, act, dead>>

\* An idle pull slot.
IdlePull == [ph |-> "idle", kind |-> "none", r |-> 0, e |-> 0, snap |-> {}, need |-> {}, partial |-> FALSE]
\* No reclaim plan.
NoRc == [v |-> 0, c |-> "none"]

\* The live generations: serving, and building when there is one.
Live == {serving} \cup (IF building # 0 THEN {building} ELSE {})
\* The live generations of a version's definition: where it may be admitted.
Targets(v) == {g \in Live : genDef[g] = VDef[v]}

\* The ancestors a walk over local headers finds: a held header names its
\* parents; a parent whose header is not held ends the walk there.
RECURSIVE LA(_)
\* The parents a held header names, and what their own held headers name.
LA(v) == IF v \in hdr THEN VPar[v] \cup UNION {LA(p) : p \in VPar[v]} ELSE {}
\* The ancestry admission compares with: true history once the missing
\* headers are fetched (the fix), or only what local headers show.
AncW(v) == IF Walk = "Fetch" THEN Anc(v) ELSE LA(v)

\* The existence check: a header held, admitted and not staged is never new.
IsNew(v) == ~(v \in hdr /\ v \in admd /\ v \notin mk)
\* All of a version's blocks are local.
Complete(v) == v \in hdr /\ Items(v) \subseteq itm
\* What admission needs local: everything, or (the bug) the header alone.
Ready(v) == IF AdmitComplete THEN Complete(v) ELSE v \in hdr

\* The head key after comparing v with heads H: a head or an ancestor of one
\* is ignored; otherwise v joins, replacing the heads it descends from.
Merge(H, v) == IF v \in H \/ \E h \in H : v \in AncW(h) THEN H
               ELSE {h \in H : h \notin AncW(v)} \cup {v}
\* The headers the fix fetches before admitting v into G: those on the walk
\* between v and each head, back to the lower priority of the two.
Path(v, G) == IF Walk # "Fetch" THEN {}
              ELSE {w \in Ver : \E g \in G : \E h \in heads[g] :
                       \/ (w \in Anc(h) /\ Prio(w) >= Prio(v))
                       \/ (w \in Anc(v) /\ Prio(w) >= Prio(h))} \ ({v} \cup mk)
\* v joins the heads of at least one generation of G.
Takes(v, G) == \E g \in G : Merge(heads[g], v) # heads[g]

\* Admit v into generations G, in one transaction: write each head key, and
\* when v is taken anywhere, record it admitted and delete its marker range
\* with one blind range delete. The staged count drops when a marker existed
\* (or, with the bug, on every range delete).
AdmitInto(v, G) ==
  \* The fetched path headers are held, as admitted ancestors.
  LET P == Path(v, G) IN
  /\ heads' = [g \in Gens |-> IF g \in G THEN Merge(heads[g], v) ELSE heads[g]]
  /\ hdr' = hdr \cup P \cup {v}
  /\ IF Takes(v, G)
       THEN /\ admd' = admd \cup P \cup {v}
            /\ mk' = mk \ {v}
            /\ mki' = {it \in mki : it[1] # v}
            /\ stagedC' = IF StagedRule = "Blind" \/ v \in mk THEN stagedC - 1 ELSE stagedC
       \* Ignored as an ancestor everywhere: it stays staged, for reclaim.
       ELSE /\ admd' = admd \cup P
            /\ UNCHANGED <<mk, mki, stagedC>>
  \* A write into a generation that is no longer live is recorded.
  /\ wroteDead' = (wroteDead \/ (G \cap dead # {} /\ Takes(v, G \cap dead)))

\* Store a block of version v not yet admitted: its marker comes first, in
\* the same transaction, with the count raised only when it did not exist.
Stage(v) == /\ mk' = mk \cup {v}
            /\ stagedC' = IF v \in mk THEN stagedC ELSE stagedC + 1

\* ---- The responders ----

\* The header and items a responder still holds for a version: every header
\* of its history, but items only for its current version (its sweep drops
\* the rest), so a snapshot's items can vanish before a pull fetches them.
\* r holds v's header: v is r's current version or one of its ancestors.
RHasHeader(r, v) == LET c == rcur[r][VDef[v]] IN c # 0 /\ (v = c \/ v \in Anc(c))
\* r holds v's items: v is r's current version.
RHasItems(r, v) == rcur[r][VDef[v]] = v

\* Responder r's group moves on to the next version of what it serves under A.
RAdvance(r) ==
  /\ rdef[r] = "A"
  /\ rcur[r]["A"] < (IF r = 1 THEN RMax1 ELSE RMax2)
  /\ rcur' = [rcur EXCEPT ![r]["A"] = ChildA(@)]
  /\ UNCHANGED <<store, gens, pl, rc, rdef, rbld, ghosts>>

\* Responder 1 activates B and starts rebuilding; its rebuild writes b1; once
\* complete, B's generation becomes its serving one.
RStartBuild == /\ rdef[1] = "A" /\ ~rbld[1]
               /\ rbld' = [rbld EXCEPT ![1] = TRUE]
               /\ UNCHANGED <<store, gens, pl, rc, rdef, rcur, ghosts>>
\* The rebuild passes the group.
RBuildStep == /\ rbld[1] /\ rcur[1]["B"] = 0
              /\ rcur' = [rcur EXCEPT ![1]["B"] = 4]
              /\ UNCHANGED <<store, gens, pl, rc, rdef, rbld, ghosts>>
\* The rebuild is complete: B serves.
RSwitch == /\ rbld[1] /\ rcur[1]["B"] # 0
           /\ rdef' = [rdef EXCEPT ![1] = "B"]
           /\ rbld' = [rbld EXCEPT ![1] = FALSE]
           /\ UNCHANGED <<store, gens, pl, rc, rcur, ghosts>>

\* The answer r gives: its serving definition and a snapshot of that tree;
\* with the bug, while it builds B, B's possibly partial tree.
Answer(r) ==
  IF AnswerFrom = "Building" /\ rbld[r]
    THEN [d |-> "B", snap |-> Entries(rcur[r]["B"]), partial |-> rcur[r]["B"] = 0]
    ELSE [d |-> rdef[r], snap |-> Entries(rcur[r][rdef[r]]), partial |-> FALSE]

\* ---- Pushes and local maintenance ----

\* Responder r pushes its current version whole. A definition the puller
\* neither serves nor builds is refused; a version it holds admitted, or one
\* older than its heads, is acknowledged and nothing is stored; otherwise
\* header and items are stored and admitted in one transaction.
Push(r) ==
  LET v == rcur[r][rdef[r]] IN
  /\ Pushes /\ v # 0 /\ Targets(v) # {} /\ IsNew(v)
  /\ Takes(v, Targets(v))
  /\ itm' = itm \cup Items(v)
  /\ AdmitInto(v, Targets(v))
  /\ UNCHANGED <<gens, pl, rc, resp, droppedAnc, lost, badSwitch, partialServed>>

\* Responder r pushes only the header of its current version (over the
\* inline budget): the puller stages it, unadmitted.
DeferredPush(r) ==
  LET v == rcur[r][rdef[r]] IN
  /\ Deferred /\ v # 0 /\ Targets(v) # {} /\ IsNew(v) /\ v \notin hdr
  /\ Stage(v)
  /\ hdr' = hdr \cup {v}
  /\ UNCHANGED <<itm, mki, admd, heads, gens, pl, rc, resp, ghosts>>

\* The group fetch brings one item of a staged version from a responder that
\* still serves it, recorded under the marker.
GroupItem(v, i) ==
  /\ Deferred /\ v \in mk /\ <<v, i>> \in Items(v) /\ <<v, i>> \notin itm
  /\ \E r \in Resp : RHasItems(r, v)
  /\ itm' = itm \cup {<<v, i>>}
  /\ mki' = IF RecordItems THEN mki \cup {<<v, i>>} ELSE mki
  /\ UNCHANGED <<hdr, mk, stagedC, admd, heads, gens, pl, rc, resp, ghosts>>

\* A staged version whose blocks are all local is admitted, by any route.
AdmitStaged(v) ==
  /\ v \in mk /\ Ready(v) /\ Targets(v) # {}
  /\ AdmitInto(v, Targets(v))
  /\ UNCHANGED <<itm, gens, pl, rc, resp, droppedAnc, lost, badSwitch, partialServed>>

\* The puller, maintaining the view, writes the next version on its serving
\* heads: it computes header and items, so they are local, and admits it.
LocalWrite(v) ==
  /\ Maintains /\ VDef[v] = genDef[serving] /\ VPar[v] = heads[serving] /\ IsNew(v)
  /\ itm' = itm \cup Items(v)
  /\ LET G == Targets(v) IN
       /\ heads' = [g \in Gens |-> IF g \in G THEN Merge(heads[g], v) ELSE heads[g]]
       /\ hdr' = hdr \cup {v}
       /\ admd' = admd \cup {v}
       /\ mk' = mk \ {v}
       /\ mki' = {it \in mki : it[1] # v}
       /\ stagedC' = IF StagedRule = "Blind" \/ v \in mk THEN stagedC - 1 ELSE stagedC
  /\ UNCHANGED <<gens, pl, rc, resp, ghosts>>

\* ---- Activation and refresh ----

\* The user activates definition d. Serving A and building another, A
\* abandons the build; any other definition gets a new building generation,
\* abandoning the one before. Activating the one being built, or the served
\* one with nothing building, changes nothing (a stutter, left out).
Activate(d) ==
  /\ d # act
  /\ IF d = genDef[serving]
       THEN /\ building # 0
            /\ building' = 0
            /\ dead' = dead \cup {building}
            /\ UNCHANGED <<genDef, nextGen>>
       ELSE /\ nextGen <= MaxGen
            /\ genDef' = [genDef EXCEPT ![nextGen] = d]
            /\ building' = nextGen
            /\ nextGen' = nextGen + 1
            /\ dead' = IF building # 0 THEN dead \cup {building} ELSE dead
  /\ act' = d
  /\ UNCHANGED <<store, serving, pl, rc, resp, ghosts>>

\* A refresh on a view-only peer with no build running: a full pull of the
\* active definition into a new building generation. One already running is
\* joined (a stutter, left out).
Refresh ==
  /\ building = 0 /\ nextGen <= MaxGen
  /\ genDef' = [genDef EXCEPT ![nextGen] = act]
  /\ building' = nextGen
  /\ nextGen' = nextGen + 1
  /\ UNCHANGED <<store, serving, act, dead, pl, rc, resp, ghosts>>

\* ---- The pull ----

\* A pull starts: the responder answers with its definition and a snapshot of
\* its tree. A full pull goes to the building generation when the answer is
\* its definition; a sync pull to whichever live generation the answer's
\* definition is. Any other definition is not pulled.
PullStart(kind, r) ==
  LET a == Answer(r)
      e == IF kind = "full" THEN (IF building # 0 /\ genDef[building] = a.d THEN building ELSE 0)
           ELSE IF genDef[serving] = a.d THEN serving
           ELSE IF building # 0 /\ genDef[building] = a.d THEN building ELSE 0
  IN
  /\ pl.ph = "idle"
  /\ kind = "full" \/ SyncPulls
  /\ e # 0
  /\ pl' = [ph |-> "run", kind |-> kind, r |-> r, e |-> e, snap |-> a.snap,
            need |-> VersOf(a.snap), partial |-> a.partial]
  \* With the bug, a sync pull deletes the entries the answer lacks.
  /\ IF ActOnAbsence /\ kind = "sync" /\ a.snap = {} /\ heads[e] # {}
       THEN /\ heads' = [heads EXCEPT ![e] = {}]
            /\ lost' = TRUE
       ELSE UNCHANGED <<heads, lost>>
  /\ UNCHANGED <<hdr, itm, mk, mki, stagedC, admd, gens, rc, resp,
                 droppedAnc, badSwitch, partialServed, wroteDead>>

\* Version v is already a head, or an ancestor of one, in the pull's
\* generation: the entry is superseded there and needs no block.
Superseded(v) == v \in heads[pl.e] \/ \E h \in heads[pl.e] : v \in AncW(h)
\* The pull goes on for version v: not superseded in its generation, and new,
\* or held admitted but taken by the full pull's exception.
Proceed(v) == ~Superseded(v) /\ (IsNew(v) \/ (pl.kind = "full" /\ Exception))

\* The pull fetches one item the snapshot names, without recursion, from the
\* responder, which must still hold it. The marker comes first.
FetchItem(v, i) ==
  /\ pl.ph = "run" /\ <<i, v>> \in pl.snap /\ v \in pl.need /\ <<v, i>> \notin itm
  /\ Proceed(v) /\ RHasItems(pl.r, v)
  /\ Stage(v)
  /\ itm' = itm \cup {<<v, i>>}
  /\ mki' = IF RecordItems THEN mki \cup {<<v, i>>} ELSE mki
  /\ UNCHANGED <<hdr, admd, heads, gens, pl, rc, resp, ghosts>>

\* The pull fetches a header the snapshot names, without recursion; for an
\* empty version it is the first block, so its marker is written here.
FetchHeader(v) ==
  /\ pl.ph = "run" /\ v \in pl.need /\ v \notin hdr
  /\ Proceed(v) /\ RHasHeader(pl.r, v)
  /\ Stage(v)
  /\ hdr' = hdr \cup {v}
  /\ UNCHANGED <<itm, mki, admd, heads, gens, pl, rc, resp, ghosts>>

\* The pull decides version v: one held admitted is skipped (outside the
\* exception); otherwise, once ready, it is compared with the heads of every
\* live generation of its definition in one transaction, which first checks
\* with a validated read that the pull's generation is still live.
AdmitPulled(v) ==
  /\ pl.ph = "run" /\ v \in pl.need
  /\ CheckGen => pl.e \in Live
  /\ pl' = [pl EXCEPT !.need = @ \ {v}]
  /\ IF ~Proceed(v)
       THEN UNCHANGED <<store, wroteDead>>
       ELSE /\ Ready(v)
            /\ AdmitInto(v, IF CheckGen THEN Targets(v) ELSE Targets(v) \cup {pl.e})
            /\ UNCHANGED itm
  /\ UNCHANGED <<gens, rc, resp, droppedAnc, lost, badSwitch, partialServed>>

\* Every snapshot entry is admitted in generation e or superseded there, as
\* the code can tell (by its walk) and as it truly is (for the invariant).
DoneBy(e, anc(_)) == \A v \in VersOf(pl.snap) : v \in heads[e] \/ \E h \in heads[e] : v \in anc(h)
\* All the snapshot's blocks are local.
Fetched == \A x \in pl.snap : x[2] \in hdr /\ (x[1] = Res \/ <<x[2], x[1]>> \in itm)

\* The pull ends. A full pull that passes the completion test switches: the
\* building generation becomes serving, with a validated read of h/vg/. A
\* full pull that does not pass ends, to be retried; so does a sync pull.
PullFinish ==
  /\ pl.ph = "run"
  /\ IF CompletionTest = "Snapshot" THEN pl.need = {} ELSE Fetched
  /\ pl' = IdlePull
  /\ IF pl.kind = "full" /\ pl.e = building
        /\ (CompletionTest = "Walk" \/ DoneBy(pl.e, AncW))
       THEN /\ serving' = pl.e
            /\ building' = 0
            /\ dead' = dead \cup {serving}
            /\ badSwitch' = (badSwitch \/ ~DoneBy(pl.e, Anc))
            /\ partialServed' = (partialServed \/ pl.partial)
       ELSE UNCHANGED <<serving, building, dead, badSwitch, partialServed>>
  /\ UNCHANGED <<store, genDef, nextGen, act, rc, resp, droppedAnc, lost, wroteDead>>

\* A needed block the responder no longer holds: the pull cannot go on.
Stuck == \E x \in pl.snap :
           /\ x[2] \in pl.need /\ Proceed(x[2])
           /\ \/ (x[2] \notin hdr /\ ~RHasHeader(pl.r, x[2]))
              \/ (x[1] # Res /\ <<x[2], x[1]>> \notin itm /\ ~RHasItems(pl.r, x[2]))

\* The pull fails partway and ends; what it stored stays staged. It fails at
\* will (AllowFail), when stuck, or when its generation is gone.
PullFail ==
  /\ pl.ph = "run"
  /\ AllowFail \/ Stuck \/ pl.e \notin Live
  /\ pl' = IdlePull
  /\ UNCHANGED <<store, gens, rc, resp, ghosts>>

\* ---- Reclaiming staged versions ----

\* v is an ancestor of an admitted head, by a walk over local headers: in
\* every live generation of its definition (the fix), or in any one of them
\* (as #3647 words it).
AncIn(v) == IF AncAllGens
              THEN \A g \in Targets(v) : \E h \in heads[g] : v \in LA(h)
              ELSE \E g \in Targets(v) : \E h \in heads[g] : v \in LA(h)

\* The case the sweep picks for a staged version, as of now: its definition
\* neither served nor built; an ancestor of an admitted head of a live
\* generation of its definition, by a walk over local headers; or past the
\* deadline (the deadline can pass at any time, so it is a choice).
Case(v) == IF VDef[v] \notin {genDef[g] : g \in Live} THEN "def"
           ELSE IF AncIn(v) THEN "anc"
           ELSE "ttl"

\* A reclaim page plans on its snapshot.
RPlan(v) ==
  /\ rc = NoRc /\ v \in mk
  \* Past the deadline only where the deadline can pass.
  /\ Case(v) # "ttl" \/ TtlFires
  /\ rc' = [v |-> v, c |-> Case(v)]
  /\ UNCHANGED <<store, gens, pl, resp, ghosts>>

\* The page commits. With the guard, its validated reads abort it when the
\* marker is gone or the case changed (an admission or a head move committed
\* first). Then: "anc" keeps the header as an admitted ancestor and drops the
\* marker range and the recorded items; "def" and "ttl" drop all of it.
RCommit ==
  LET v == rc.v
      its == {it \in mki : it[1] = v}
  IN
  /\ rc # NoRc
  /\ rc' = NoRc
  /\ IF ValidateMarker /\ (v \notin mk \/ Case(v) # rc.c)
       THEN UNCHANGED <<store, droppedAnc>>
       ELSE /\ itm' = itm \ its
            /\ mki' = mki \ its
            /\ mk' = mk \ {v}
            /\ stagedC' = IF v \in mk THEN stagedC - 1 ELSE stagedC
            /\ IF rc.c = "anc" /\ KeepAncestorHeader
                 THEN /\ admd' = admd \cup {v}
                      /\ UNCHANGED <<hdr, droppedAnc>>
                 ELSE /\ hdr' = hdr \ {v}
                      /\ admd' = admd \ {v}
                      /\ droppedAnc' = (droppedAnc \/ rc.c = "anc")
            /\ UNCHANGED heads
  /\ UNCHANGED <<gens, pl, resp, lost, badSwitch, partialServed, wroteDead>>

\* ---- The whole system ----

\* The start: the puller holds nothing.
Init ==
  \* No block, marker, count or admitted header yet.
  /\ hdr = {} /\ itm = {} /\ mk = {} /\ mki = {} /\ stagedC = 0 /\ admd = {}
  \* Generation 1 serves A, with nothing in it yet.
  /\ heads = [g \in Gens |-> {}]
  /\ genDef = [g \in Gens |-> IF g = 1 THEN "A" ELSE "none"]
  /\ serving = 1 /\ building = 0 /\ nextGen = 2 /\ act = "A" /\ dead = {}
  \* No pull runs and no reclaim page is open.
  /\ pl = IdlePull /\ rc = NoRc
  \* Both responders serve A: responder 1 at a1, responder 2 has never heard of the group.
  /\ rdef = [r \in Resp |-> "A"]
  /\ rbld = [r \in Resp |-> FALSE]
  /\ rcur = [r \in Resp |-> [d \in Defs |-> IF r = 1 /\ d = "A" THEN 1 ELSE 0]]
  \* No bad event has happened.
  /\ droppedAnc = FALSE /\ lost = FALSE /\ badSwitch = FALSE
  /\ partialServed = FALSE /\ wroteDead = FALSE

\* The steps of a pull, as one group for fairness.
PullStep ==
  \/ \E r \in Resp : PullStart("full", r)
  \/ \E v \in Ver, i \in 0..1 : FetchItem(v, i)
  \/ \E v \in Ver : FetchHeader(v) \/ AdmitPulled(v)
  \/ PullFinish
  \/ (PullFail /\ ~AllowFail)

\* Every step anyone can take.
Next ==
  \/ \E r \in Resp : RAdvance(r) \/ Push(r) \/ DeferredPush(r)
  \/ RStartBuild \/ RBuildStep \/ RSwitch
  \/ \E v \in Ver, i \in 0..1 : GroupItem(v, i) \/ FetchItem(v, i)
  \/ \E v \in Ver : AdmitStaged(v) \/ LocalWrite(v) \/ FetchHeader(v) \/ AdmitPulled(v) \/ RPlan(v)
  \/ \E d \in Defs : Activate(d)
  \/ Refresh
  \/ \E k \in {"full", "sync"}, r \in Resp : PullStart(k, r)
  \/ PullFinish \/ PullFail \/ RCommit

\* The safety runs.
Spec == Init /\ [][Next]_vars

\* The liveness run: pulls make progress, and responder 1 finishes building B.
Fairness == /\ WF_vars(PullStep)
            /\ WF_vars(RStartBuild) /\ WF_vars(RBuildStep) /\ WF_vars(RSwitch)
\* The liveness behaviour.
LiveSpec == Spec /\ Fairness

\* ---- Invariants ----

\* Every variable holds the kind of value it should.
TypeOK ==
  /\ hdr \subseteq Ver /\ mk \subseteq Ver /\ admd \subseteq Ver
  /\ stagedC \in Int
  /\ serving \in Gens /\ building \in 0..MaxGen

\* No partial version is a head: every head of a live generation has its
\* header and every item local (no partial admission; no reclaim of an
\* admitted version's items).
AdmittedComplete == \A g \in Live : \A v \in heads[g] : v \in hdr /\ Items(v) \subseteq itm

\* The staged count equals the number of marker keys.
StagedExact == stagedC = Cardinality(mk)

\* Every local item belongs to an admitted version or is recorded under its
\* version's marker, so reclaim can always find it.
ItemsAccounted == \A it \in itm : it[1] \in admd \/ (it[1] \in mk /\ it \in mki)

\* Reclaim never dropped the header of a staged version it found to be an
\* ancestor of an admitted head.
AncestorHeaderKept == ~droppedAnc

\* A sync pull never removed an entry because its answer lacked it.
SyncNoAbsence == ~lost

\* Every switch came after every snapshot entry was admitted or superseded.
FullPullComplete == ~badSwitch

\* No switch was filled from a tree its responder had not finished building.
SwitchFromServedTree == ~partialServed

\* No generation was written to after it stopped being serving or building.
AbandonedFrozen == ~wroteDead

\* Every head of a generation is of that generation's definition.
GenDefPure == \A g \in Gens : \A v \in heads[g] : VDef[v] = genDef[g]

\* No head is an ancestor of another head: a lagging version never comes back.
NoLaggingHead == \A g \in Live : \A h1, h2 \in heads[g] : h1 \notin Anc(h2)

\* Liveness: a building generation eventually serves, or is abandoned.
SwitchCompletes == (building # 0) ~> (building = 0)
=============================================================================
