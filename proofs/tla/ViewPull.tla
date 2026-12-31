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
\* * a staged version's marker records the work bringing it in, its owners:
\*   a direct push (kept with the peer that sent it), a broadcast, a
\*   sync_documents call, or a view-only peer's switch or refresh. Each owner
\*   lets go when its work ends: the call when it returns, the switch when it
\*   completes or is abandoned, the push once the pusher itself answers that
\*   it no longer serves the version and no connected peer serves it either,
\*   and the broadcast once no connected peer serves it, whether or not its
\*   sender is connected: a broadcast was never acknowledged, so nothing is
\*   owed to its sender. No clock is read anywhere. This model keeps every
\*   direct pusher as an owner; the code keeps only the latest, which
\*   ViewStagedOwner explains;
\* * the node restarts: no call survives it, so calls let go, while pushes
\*   and the switch go on from what is on disk;
\* * a responder goes offline and comes back; a responder holds a version
\*   with an invalid item, which counts as not serving it;
\* * the sweep reclaims staged versions by its cases (a definition not live,
\*   an ancestor of an admitted head, no owner left), planning on a snapshot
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
\* * a head is an ancestor of another head (a lagging version came back),
\*   unless the history between them is invalid or held by no connected peer;
\* * a version pushed here is given up while its pusher can still supply it:
\*   the push was acknowledged, so the pusher never sends it again;
\* * an invalid version or item is stored;
\* and, liveness: a building generation eventually becomes serving, and a
\* version nobody can supply does not stay staged for good.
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
\*    pull.
\*
\* 3. A cleanup that looks only at who serves a version starves a pull. With
\*    no deadline, dropping a staged version as soon as no peer serves it
\*    lets a pull whose responder moved on fetch the header, the sweep drop
\*    it, and the pull fetch it again, forever (SwitchCompletes fails in
\*    MC_ViewPull_Red_DropWhilePulled.cfg). Fix (DropRule = "Owned"): a
\*    version is dropped only once nothing owns it, and the running pull does.
\*
\* 4. History nobody can supply blocks a group for good. #3647 left a version
\*    staged while a header on its walk could not be fetched. If that header
\*    is invalid, or its only holder is gone, every later version waits on it
\*    too, and a switch never completes (MC_ViewPull_Red_WaitForHistory.cfg).
\*    Fix (OnMissing = "Compete"): the walk ends there and the version is
\*    admitted beside the head it could not be compared with. The head choice
\*    serves the one with the higher priority, so never the ancestor.
\*
\* A clarification the model also needs: the exception's "their blocks are
\* local" does not always hold (the sweep drops the items of a header that is
\* no longer a head), so a pull first decides, without a fetch, every entry
\* whose version is already a head or an ancestor of one in its generation
\* (Superseded), and fetches only the rest.
\*
\* Rust anchors.
\* * Answer: crates/database/views/src/sync/answer.rs pull_answer (from the
\*   serving tree as one snapshot: AnswerFrom = "Serving") and served_blocks,
\*   served on the pull's stream by crates/surfaces/p2p-adapter/src/view_pull/source.rs
\*   ViewPullSource::answer and ViewPullNodes::page.
\* * Pull: crates/surfaces/p2p-adapter/src/view_pull/puller.rs
\*   ViewPuller::pull_from and Run::walk (the walk over
\*   crates/foundation/prolly/src/diff.rs and the pinc prolly pull, a page of
\*   differences at a time; an entry only the local tree has is never acted
\*   on: ActOnAbsence = FALSE), Run::fetch (items and headers without
\*   recursion), Run::admit (the ancestry headers, fetched at the edge by
\*   view_pull/history.rs History, modeled in ViewHistoryFetch.tla, before
\*   the admission transaction: Walk = "Fetch"); ViewPuller::sync, the
\*   sync_documents call (it completes only once every entry is admitted or
\*   superseded: CompletionTest = "Snapshot").
\* * Whole versions and the checks: crates/database/views/src/sync/received.rs
\*   Assembly (AdmitComplete, CheckValid) and check_ancestor.
\* * Ancestry: crates/database/views/src/sync/ancestry.rs Headers::is_ancestor
\*   and missing_ancestors; a header nobody supplies ends the walk and the
\*   version competes (OnMissing = "Compete").
\* * Admission: crates/database/views/src/sync/admit.rs admit_versions (into
\*   every live generation of the definition, read with a validated get of the
\*   generation record: CheckGen) and Group::admit (Merge); their generations
\*   from crates/database/views/src/sync/target.rs pull_target.
\* * Staging: a pull stores nothing before it admits a version: a version it
\*   fetched is held at the edge, in memory, until its admission stores it
\*   whole, so a call that ends drops what it fetched (its claim lets go) and
\*   writes no marker. planned: the d/vt/ markers, the staged count and the
\*   reclaim cases for pushes (#4711) and for a switch's attempts across
\*   restarts (#4708), under crates/database/views/src/.
\* Existing code they build on: crates/foundation/prolly/src/tree.rs
\* Tree::root, crates/database/p2p/src/sync/receive_gate.rs, and the generic
\* contract proofs/tla/ProllySync.tla, whose root-as-entries abstraction this
\* model reuses (a snapshot is its entries).
EXTENDS Integers, FiniteSets

\* How many generations the puller can ever allocate.
CONSTANTS MaxGen
\* RMax1, RMax2: the furthest version under A responder 1 and responder 2
\* move their group to (responder 2 lags behind responder 1).
CONSTANTS RMax1, RMax2
\* Feature switches, to keep each run small: sync_documents pulls, whole
\* pushes, deferred pushes, local maintenance, and pulls failing at will.
CONSTANTS SyncPulls, Pushes, Deferred, Maintains, AllowFail
\* Broadcasts: a responder can broadcast the header of its current version
\* (over the inline budget), which the puller stages and fetches.
CONSTANTS Broadcasts
\* Offline: responder 1 can go offline and come back. MaxBoot: how many times
\* the puller can restart.
CONSTANTS Offline, MaxBoot
\* Copies with an invalid item, r*10+v (a cfg file cannot spell a pair):
\* responder r's copy of version v. Another responder's copy can be good.
CONSTANTS BadCopies
\* BadVer: versions whose header is invalid. NoHdr: versions whose header no
\* connected peer can supply when the ancestry walk asks for it.
CONSTANTS BadVer, NoHdr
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
\* "Owned" (the fix): a staged version is dropped only once nothing owns it;
\* "Unserved": as soon as no connected peer serves it, a running pull's or
\* not; "Never": a version is never dropped for having no owner.
CONSTANTS DropRule
\* TRUE: a push lets go only when the pusher itself answered; FALSE: an
\* offline pusher counts as no longer serving the version.
CONSTANTS AskPusher
\* FALSE (the fix): a broadcast lets go once no connected peer serves its
\* version; TRUE: it waits, as a push does, for its sender to answer, so a
\* sender that stays offline keeps the version staged for good.
CONSTANTS BcastWaits
\* TRUE: the end of a call lets go of the call's own claim only; FALSE: of
\* every claim on the versions it fetched.
CONSTANTS EndOwnOnly
\* TRUE: a restart lets go of the claims of the calls it cut short.
CONSTANTS BootClears
\* TRUE: a peer whose copy is invalid counts as not serving the version.
CONSTANTS BadIsUnserved
\* TRUE: every block is checked before it is stored.
CONSTANTS CheckValid
\* "Compete" (the fix): history nobody can supply ends the walk; "Wait": the
\* version is not admitted until that history arrives.
CONSTANTS OnMissing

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
  \* own: who is bringing a staged version in, kept in its marker, as pairs
  \* <<version, owner>>: 1 or 2 a direct push by that responder, 3 a
  \* sync_documents call, 4 the switch or refresh, 5 or 6 a broadcast by
  \* responder 1 or 2 (owner minus 4).
  own,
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
  \* up: the responders that are connected. boots: the puller's restarts.
  up, boots,
  \* Ghosts: bad events, set when they happen.
  droppedAnc, lost, badSwitch, partialServed, wroteDead, gaveUp, storedBad

\* Every variable, for stuttering.
vars == <<hdr, itm, mk, mki, own, stagedC, admd, heads, genDef, serving, building,
          nextGen, act, dead, pl, rc, rdef, rbld, rcur, up, boots,
          droppedAnc, lost, badSwitch, partialServed, wroteDead, gaveUp, storedBad>>

\* The puller's state that pulls, pushes and writes change.
store == <<hdr, itm, mk, mki, own, stagedC, admd, heads>>
\* The responders' state.
resp == <<rdef, rbld, rcur, up, boots>>
\* The ghosts.
ghosts == <<droppedAnc, lost, badSwitch, partialServed, wroteDead, gaveUp, storedBad>>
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
\* The ancestors a fetching walk finds: a version's parents, which its header
\* names, and theirs, except past a header nobody can supply.
RECURSIVE FA(_)
\* The named parents, and what each parent whose header can be read names.
FA(v) == VPar[v] \cup UNION {FA(p) : p \in VPar[v] \ ((BadVer \cup NoHdr) \ hdr)}
\* The ancestry admission compares with: true history once the missing
\* headers are fetched (the fix), or only what local headers show.
AncW(v) == IF Walk = "Fetch" THEN FA(v) ELSE LA(v)
\* The versions on the walk back from v that nobody can supply and the puller
\* does not hold.
Missing(v) == {w \in FA(v) : w \in (BadVer \cup NoHdr) \ hdr}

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
                       \/ (w \in FA(h) \ Missing(h) /\ Prio(w) >= Prio(v))
                       \/ (w \in FA(v) \ Missing(v) /\ Prio(w) >= Prio(h))} \ ({v} \cup mk)
\* The walk between v and the heads needs a header nobody can supply: with
\* the fix that ends the walk; as first written it holds v back.
Blocked(v, G) == /\ OnMissing = "Wait"
                 /\ \E g \in G : \E h \in heads[g] :
                      \/ \E w \in Missing(v) : Prio(w) >= Prio(h)
                      \/ \E w \in Missing(h) : Prio(w) >= Prio(v)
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
            /\ own' = {o \in own : o[1] # v}
            /\ stagedC' = IF StagedRule = "Blind" \/ v \in mk THEN stagedC - 1 ELSE stagedC
       \* Ignored as an ancestor everywhere: it stays staged, for reclaim.
       ELSE /\ admd' = admd \cup P
            /\ UNCHANGED <<mk, mki, own, stagedC>>
  \* A write into a generation that is no longer live is recorded.
  /\ wroteDead' = (wroteDead \/ (G \cap dead # {} /\ Takes(v, G \cap dead)))

\* Store a block of version v not yet admitted, for owner o: its marker comes
\* first, in the same transaction, naming its owner, with the count raised
\* only when the marker did not exist.
Stage(v, o) ==
            /\ mk' = mk \cup {v}
            /\ own' = own \cup {<<v, o>>}
            /\ stagedC' = IF v \in mk THEN stagedC ELSE stagedC + 1

\* ---- The responders ----

\* The header and items a responder still holds for a version: every header
\* of its history, but items only for its current version (its sweep drops
\* the rest), so a snapshot's items can vanish before a pull fetches them.
\* r holds v's header: v is r's current version or one of its ancestors.
RHasHeader(r, v) == LET c == rcur[r][VDef[v]] IN c # 0 /\ (v = c \/ v \in Anc(c))
\* r holds v's items: v is r's current version.
RHasItems(r, v) == rcur[r][VDef[v]] = v
\* r's copy of v is valid: its header and its items.
GoodCopy(r, v) == v \notin BadVer /\ (r * 10 + v) \notin BadCopies
\* What the puller stores from r passed the check, or (the bug) was not checked.
Passes(r, v) == CheckValid => GoodCopy(r, v)
\* r is connected and can supply v (with the bug, even if its copy is invalid).
Serves(r, v) == r \in up /\ RHasItems(r, v) /\ (BadIsUnserved => GoodCopy(r, v))

\* Responder 1 loses its connection, or gets it back.
Connect == /\ Offline
           /\ up' = IF 1 \in up THEN up \ {1} ELSE up \cup {1}
           /\ UNCHANGED <<store, gens, pl, rc, rdef, rbld, rcur, boots, ghosts>>

\* Responder r's group moves on to the next version of what it serves under A.
RAdvance(r) ==
  /\ rdef[r] = "A"
  /\ rcur[r]["A"] < (IF r = 1 THEN RMax1 ELSE RMax2)
  /\ rcur' = [rcur EXCEPT ![r]["A"] = ChildA(@)]
  /\ UNCHANGED <<store, gens, pl, rc, rdef, rbld, up, boots, ghosts>>

\* Responder 1 activates B and starts rebuilding; its rebuild writes b1; once
\* complete, B's generation becomes its serving one.
RStartBuild == /\ rdef[1] = "A" /\ ~rbld[1]
               /\ rbld' = [rbld EXCEPT ![1] = TRUE]
               /\ UNCHANGED <<store, gens, pl, rc, rdef, rcur, up, boots, ghosts>>
\* The rebuild passes the group.
RBuildStep == /\ rbld[1] /\ rcur[1]["B"] = 0
              /\ rcur' = [rcur EXCEPT ![1]["B"] = 4]
              /\ UNCHANGED <<store, gens, pl, rc, rdef, rbld, up, boots, ghosts>>
\* The rebuild is complete: B serves.
RSwitch == /\ rbld[1] /\ rcur[1]["B"] # 0
           /\ rdef' = [rdef EXCEPT ![1] = "B"]
           /\ rbld' = [rbld EXCEPT ![1] = FALSE]
           /\ UNCHANGED <<store, gens, pl, rc, rcur, up, boots, ghosts>>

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
  /\ Pushes /\ r \in up /\ v # 0 /\ Targets(v) # {} /\ IsNew(v)
  \* A push with an invalid header or item is refused whole (no step at all).
  /\ Passes(r, v) /\ ~Blocked(v, Targets(v))
  /\ Takes(v, Targets(v))
  /\ itm' = itm \cup Items(v)
  /\ AdmitInto(v, Targets(v))
  /\ storedBad' = (storedBad \/ ~GoodCopy(r, v))
  /\ UNCHANGED <<gens, pl, rc, resp, droppedAnc, lost, badSwitch, partialServed, gaveUp>>

\* Responder r pushes only the header of its current version (over the
\* inline budget): the puller stages it, unadmitted.
DeferredPush(r) ==
  LET v == rcur[r][rdef[r]] IN
  /\ Deferred /\ r \in up /\ v # 0 /\ Targets(v) # {} /\ IsNew(v) /\ <<v, r>> \notin own
  \* An invalid header is refused; a version that cannot become a head is not
  \* staged. One a pull is already fetching gains this push as an owner.
  /\ v \notin BadVer /\ Takes(v, Targets(v))
  /\ Stage(v, r)
  /\ hdr' = hdr \cup {v}
  /\ UNCHANGED <<itm, mki, admd, heads, gens, pl, rc, resp, ghosts>>

\* Responder r broadcasts the header of its current version (over the inline
\* budget): the puller stages it, unadmitted, owned by the broadcast. Nothing
\* is acknowledged, so the sender owes nothing and is owed nothing.
Broadcast(r) ==
  LET v == rcur[r][rdef[r]] IN
  /\ Broadcasts /\ r \in up /\ v # 0 /\ Targets(v) # {} /\ IsNew(v) /\ <<v, r + 4>> \notin own
  \* An invalid header is dropped; a version that cannot become a head is not
  \* staged. One already staged gains this broadcast as an owner.
  /\ v \notin BadVer /\ Takes(v, Targets(v))
  /\ Stage(v, r + 4)
  /\ hdr' = hdr \cup {v}
  /\ UNCHANGED <<itm, mki, admd, heads, gens, pl, rc, resp, ghosts>>

\* The group fetch brings one item of a staged version from a responder that
\* still serves it, recorded under the marker.
GroupItem(v, i) ==
  /\ Deferred /\ v \in mk /\ <<v, i>> \in Items(v) /\ <<v, i>> \notin itm
  \* Only a push's or a broadcast's fetch goes on by itself; a pull fetches its own.
  /\ \E o \in own : o[1] = v /\ o[2] \in Resp \cup {5, 6}
  /\ \E r \in up : RHasItems(r, v) /\ Passes(r, v)
                   /\ storedBad' = (storedBad \/ ~GoodCopy(r, v))
  /\ itm' = itm \cup {<<v, i>>}
  /\ mki' = IF RecordItems THEN mki \cup {<<v, i>>} ELSE mki
  /\ UNCHANGED <<hdr, mk, own, stagedC, admd, heads, gens, pl, rc, resp,
                 droppedAnc, lost, badSwitch, partialServed, wroteDead, gaveUp>>

\* A staged version whose blocks are all local is admitted, by any route.
AdmitStaged(v) ==
  /\ v \in mk /\ Ready(v) /\ Targets(v) # {} /\ ~Blocked(v, Targets(v))
  /\ AdmitInto(v, Targets(v))
  /\ UNCHANGED <<itm, gens, pl, rc, resp, droppedAnc, lost, badSwitch, partialServed,
                 gaveUp, storedBad>>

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
       /\ own' = {o \in own : o[1] # v}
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
  /\ pl.ph = "idle" /\ r \in up
  /\ kind = "full" \/ SyncPulls
  /\ e # 0
  /\ pl' = [ph |-> "run", kind |-> kind, r |-> r, e |-> e, snap |-> a.snap,
            need |-> VersOf(a.snap), partial |-> a.partial]
  \* With the bug, a sync pull deletes the entries the answer lacks.
  /\ IF ActOnAbsence /\ kind = "sync" /\ a.snap = {} /\ heads[e] # {}
       THEN /\ heads' = [heads EXCEPT ![e] = {}]
            /\ lost' = TRUE
       ELSE UNCHANGED <<heads, lost>>
  /\ UNCHANGED <<hdr, itm, mk, mki, own, stagedC, admd, gens, rc, resp,
                 droppedAnc, badSwitch, partialServed, wroteDead, gaveUp, storedBad>>

\* Version v is already a head, or an ancestor of one, in the pull's
\* generation: the entry is superseded there and needs no block.
Superseded(v) == v \in heads[pl.e] \/ \E h \in heads[pl.e] : v \in AncW(h)
\* The pull goes on for version v: not superseded in its generation, and new,
\* or held admitted but taken by the full pull's exception.
Proceed(v) == ~Superseded(v) /\ (IsNew(v) \/ (pl.kind = "full" /\ Exception))

\* The owner a pull's versions get.
PullOwner == IF pl.kind = "full" THEN 4 ELSE 3
\* The pull fetches one item the snapshot names, without recursion, from the
\* responder, which must still hold it. The marker comes first.
FetchItem(v, i) ==
  /\ pl.ph = "run" /\ <<i, v>> \in pl.snap /\ v \in pl.need /\ <<v, i>> \notin itm
  /\ Proceed(v) /\ pl.r \in up /\ RHasItems(pl.r, v) /\ Passes(pl.r, v)
  /\ Stage(v, PullOwner)
  /\ storedBad' = (storedBad \/ ~GoodCopy(pl.r, v))
  /\ itm' = itm \cup {<<v, i>>}
  /\ mki' = IF RecordItems THEN mki \cup {<<v, i>>} ELSE mki
  /\ UNCHANGED <<hdr, admd, heads, gens, pl, rc, resp,
                 droppedAnc, lost, badSwitch, partialServed, wroteDead, gaveUp>>

\* The pull fetches a header the snapshot names, without recursion; for an
\* empty version it is the first block, so its marker is written here.
FetchHeader(v) ==
  /\ pl.ph = "run" /\ v \in pl.need /\ v \notin hdr
  /\ Proceed(v) /\ pl.r \in up /\ RHasHeader(pl.r, v) /\ v \notin BadVer
  /\ Stage(v, PullOwner)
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
       ELSE /\ Ready(v) /\ ~Blocked(v, Targets(v))
            /\ AdmitInto(v, IF CheckGen THEN Targets(v) ELSE Targets(v) \cup {pl.e})
            /\ UNCHANGED itm
  /\ UNCHANGED <<gens, rc, resp, droppedAnc, lost, badSwitch, partialServed,
                 gaveUp, storedBad>>

\* Every snapshot entry is admitted in generation e or superseded there, as
\* the code can tell (by its walk) and as it truly is (for the invariant).
DoneBy(e, anc(_)) == \A v \in VersOf(pl.snap) : v \in heads[e] \/ \E h \in heads[e] : v \in anc(h)
\* All the snapshot's blocks are local.
Fetched == \A x \in pl.snap : x[2] \in hdr /\ (x[1] = Res \/ <<x[2], x[1]>> \in itm)

\* The claims left once the running pull ends. A sync_documents call lets go
\* of its own claim; with the bug, of every claim on a version it claimed. A
\* full pull's claims belong to the switch, which its retries go on with.
OwnAfterPull ==
  IF pl.kind = "full" THEN own
  ELSE IF EndOwnOnly THEN {o \in own : o[2] # 3}
  ELSE {o \in own : <<o[1], 3>> \notin own}
\* A push's claim on a version its pusher can still supply, among claims C.
Owing(C) == {o \in C : o[2] \in Resp /\ RHasItems(o[2], o[1]) /\ GoodCopy(o[2], o[1])}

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
  /\ own' = OwnAfterPull
  /\ gaveUp' = (gaveUp \/ Owing(own \ own') # {})
  /\ UNCHANGED <<hdr, itm, mk, mki, stagedC, admd, heads, genDef, nextGen, act, rc, resp,
                 droppedAnc, lost, wroteDead, storedBad>>

\* A needed block the responder no longer holds, holds invalid, or cannot send
\* because it is offline, or (with the bug) history the version waits for:
\* the pull cannot go on.
Stuck == \E x \in pl.snap :
           /\ x[2] \in pl.need /\ Proceed(x[2])
           /\ \/ (x[2] \notin hdr /\ (~RHasHeader(pl.r, x[2]) \/ x[2] \in BadVer))
              \/ (x[1] # Res /\ <<x[2], x[1]>> \notin itm
                    /\ ~(RHasItems(pl.r, x[2]) /\ Passes(pl.r, x[2])))
              \/ pl.r \notin up
              \/ Blocked(x[2], Targets(x[2]))

\* The pull fails partway and ends. What a full pull stored stays staged for
\* the switch's next attempt; a sync_documents call lets go of its own. It
\* fails at will (AllowFail), when stuck, or when its generation is gone.
PullFail ==
  /\ pl.ph = "run"
  /\ AllowFail \/ Stuck \/ pl.e \notin Live
  /\ pl' = IdlePull
  /\ own' = OwnAfterPull
  /\ gaveUp' = (gaveUp \/ Owing(own \ own') # {})
  /\ UNCHANGED <<hdr, itm, mk, mki, stagedC, admd, heads, gens, rc, resp,
                 droppedAnc, lost, badSwitch, partialServed, wroteDead, storedBad>>

\* ---- Letting go ----

\* Pusher r's claim on v ends: r itself answers that it does not serve v (or,
\* with the bug, r is merely offline), and no connected peer serves it. A
\* peer that sent an invalid copy counts as not serving it.
LetGo(v, r) ==
  /\ <<v, r>> \in own
  /\ AskPusher => r \in up
  /\ \A q \in up : ~Serves(q, v)
  /\ own' = own \ {<<v, r>>}
  /\ gaveUp' = (gaveUp \/ Owing({<<v, r>>}) # {})
  /\ UNCHANGED <<hdr, itm, mk, mki, stagedC, admd, heads, gens, pl, rc, resp,
                 droppedAnc, lost, badSwitch, partialServed, wroteDead, storedBad>>

\* The broadcast by r of v lets go: no connected peer serves v, whether or not
\* r is connected (with the bug, r must be connected and answer, as for a push).
LetGoBcast(v, r) ==
  /\ <<v, r + 4>> \in own
  /\ BcastWaits => r \in up
  /\ \A q \in up : ~Serves(q, v)
  /\ own' = own \ {<<v, r + 4>>}
  /\ UNCHANGED <<hdr, itm, mk, mki, stagedC, admd, heads, gens, pl, rc, resp,
                 droppedAnc, lost, badSwitch, partialServed, wroteDead, gaveUp, storedBad>>

\* The puller restarts: its pull and any open reclaim page are gone, and so
\* are the calls that were running, whose claims startup clears.
Restart ==
  /\ boots < MaxBoot
  /\ boots' = boots + 1
  /\ pl' = IdlePull /\ rc' = NoRc
  /\ own' = IF BootClears THEN {o \in own : o[2] # 3} ELSE own
  /\ UNCHANGED <<hdr, itm, mk, mki, stagedC, admd, heads, gens, rdef, rbld, rcur, up, ghosts>>

\* Something still owns v: a push, a broadcast or a call, or the switch while a build of
\* v's definition runs. With the bug only who serves v matters.
Owned(v) ==
  CASE DropRule = "Owned" -> \/ \E o \in own : o[1] = v /\ o[2] # 4
                             \/ <<v, 4>> \in own /\ building # 0 /\ genDef[building] = VDef[v]
    [] DropRule = "Unserved" -> \E q \in up : Serves(q, v)
    [] DropRule = "Never" -> TRUE

\* ---- Reclaiming staged versions ----

\* v is an ancestor of an admitted head, by a walk over local headers: in
\* every live generation of its definition (the fix), or in any one of them
\* (as #3647 once worded it).
AncIn(v) == IF AncAllGens
              THEN \A g \in Targets(v) : \E h \in heads[g] : v \in LA(h)
              ELSE \E g \in Targets(v) : \E h \in heads[g] : v \in LA(h)

\* The case the sweep picks for a staged version, as of now: its definition
\* neither served nor built; an ancestor of an admitted head of a live
\* generation of its definition, by a walk over local headers; or owned by
\* nothing any more. Any other staged version is kept.
Case(v) == IF VDef[v] \notin {genDef[g] : g \in Live} THEN "def"
           ELSE IF AncIn(v) THEN "anc"
           ELSE IF ~Owned(v) THEN "gone"
           ELSE "keep"

\* A reclaim page plans on its snapshot.
RPlan(v) ==
  /\ rc = NoRc /\ v \in mk
  /\ Case(v) # "keep"
  /\ rc' = [v |-> v, c |-> Case(v)]
  /\ UNCHANGED <<store, gens, pl, resp, ghosts>>

\* The page commits. With the guard, its validated reads abort it when the
\* marker is gone or the case changed (an admission or a head move committed
\* first). Then: "anc" keeps the header as an admitted ancestor and drops the
\* marker range and the recorded items; "def" and "gone" drop all of it.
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
            /\ own' = {o \in own : o[1] # v}
            /\ stagedC' = IF v \in mk THEN stagedC - 1 ELSE stagedC
            /\ IF rc.c = "anc" /\ KeepAncestorHeader
                 THEN /\ admd' = admd \cup {v}
                      /\ UNCHANGED <<hdr, droppedAnc>>
                 ELSE /\ hdr' = hdr \ {v}
                      /\ admd' = admd \ {v}
                      /\ droppedAnc' = (droppedAnc \/ rc.c = "anc")
            /\ UNCHANGED heads
  /\ UNCHANGED <<gens, pl, resp, lost, badSwitch, partialServed, wroteDead, gaveUp, storedBad>>

\* ---- The whole system ----

\* The start: the puller holds nothing.
Init ==
  \* No block, marker, count or admitted header yet.
  /\ hdr = {} /\ itm = {} /\ mk = {} /\ mki = {} /\ own = {} /\ stagedC = 0 /\ admd = {}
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
  \* Both are connected, and the puller has not restarted.
  /\ up = Resp /\ boots = 0
  \* No bad event has happened.
  /\ droppedAnc = FALSE /\ lost = FALSE /\ badSwitch = FALSE
  /\ partialServed = FALSE /\ wroteDead = FALSE /\ gaveUp = FALSE /\ storedBad = FALSE

\* The steps of a pull, as one group for fairness.
PullStep ==
  \/ \E r \in Resp : PullStart("full", r)
  \/ \E v \in Ver, i \in 0..1 : FetchItem(v, i)
  \/ \E v \in Ver : FetchHeader(v) \/ AdmitPulled(v)
  \/ PullFinish
  \/ (PullFail /\ ~AllowFail)

\* Every step anyone can take.
Next ==
  \/ \E r \in Resp : RAdvance(r) \/ Push(r) \/ DeferredPush(r) \/ Broadcast(r)
  \/ RStartBuild \/ RBuildStep \/ RSwitch \/ Connect \/ Restart
  \/ \E v \in Ver, r \in Resp : LetGo(v, r) \/ LetGoBcast(v, r)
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
\* The run for leftovers: the sweep keeps running, a push's fetch keeps asking
\* peers, and a failed attempt moves on to another peer, so responder 2 is
\* asked again and again. Calls and the switch run side by side in the design;
\* the model has one pull slot, so the switch gets its turn in it.
EndSpec == /\ LiveSpec
           /\ \A v \in Ver : SF_vars(RPlan(v))
           /\ WF_vars(RCommit)
           /\ \A v \in Ver, r \in Resp : WF_vars(LetGo(v, r)) /\ WF_vars(LetGoBcast(v, r))
           /\ SF_vars(\E r \in Resp : PullStart("full", r))
           /\ SF_vars(PullStart("full", 2))

\* ---- Invariants ----

\* Every variable holds the kind of value it should.
TypeOK ==
  /\ hdr \subseteq Ver /\ mk \subseteq Ver /\ admd \subseteq Ver
  /\ stagedC \in Int
  /\ own \subseteq Ver \X (1..6) /\ up \subseteq Resp /\ boots \in 0..MaxBoot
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

\* No head is an ancestor of another head: a lagging version never comes back,
\* except where the history between the two is invalid or nobody can supply it.
NoLaggingHead == \A g \in Live : \A h1, h2 \in heads[g] :
  h1 \in Anc(h2) => \E w \in BadVer \cup NoHdr : w \in Anc(h2) /\ h1 \in Anc(w)

\* Even then the older one is never served: the head choice takes the higher
\* priority, and an ancestor's is always lower.
AncestorNeverServed == \A g \in Live : \A h1, h2 \in heads[g] :
  h1 \in Anc(h2) => Prio(h1) < Prio(h2)

\* Only staged versions have owners.
OwnersMarked == \A o \in own : o[1] \in mk

\* No push was given up while its pusher could still supply the version.
PushNotGivenUp == ~gaveUp

\* No invalid header or item was ever stored.
OnlyValidStored == ~storedBad /\ hdr \cap BadVer = {}

\* Liveness: a building generation eventually serves, or is abandoned.
SwitchCompletes == (building # 0) ~> (building = 0)

\* Liveness: a version no peer can supply does not stay staged for good. It is
\* over, or some peer can supply it, or a switch is still running.
StagedEnds == \A v \in Ver :
  []<>(v \notin mk \/ building # 0 \/ \E r \in up : RHasItems(r, v) /\ GoodCopy(r, v))
=============================================================================
