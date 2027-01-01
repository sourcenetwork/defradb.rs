---- MODULE ViewGroupState ----
\* THE STORY. A view's output is split into groups. Each group has versions,
\* and the node keeps, per generation of the view, a head key for each group
\* (h/vh/): the set of the group's current versions, its heads. Usually there
\* is one head; while two writers' versions compete there are several. The
\* node serves the group from position keys (d/vi/), one per output of the
\* group, and they must always hold the outputs of exactly one head: the
\* winner, picked by the head-choice rule (higher priority first, then the
\* greater CID compared as binary bytes). Two counters ride along: the split
\* count (h/vs/), how many groups have heads with different member roots, and
\* the entry count (h/vn/), how many position keys the generation has,
\* counting the reserved marker an empty group's winner leaves: +1 per put
\* at a position that did not exist, -1 per delete of a position that did.
\*
\* WHO ACTS. Source writes change what a group's members are; the drain that
\* follows them sees the members' state they leave, any root. Transactions,
\* two at a time, change a group's heads: a maintenance drain (which writes
\* to the serving generation and, during a rebuild, to the building one too),
\* a rebuild step (building generation only), the adoption of a version
\* another writer made, and the drop of a head another head's history covers.
\* Every such transaction reads the head key with a validated get, plans a new
\* head set, and ends with the serving-the-winner step: puts for the winner's
\* positions, deletes for the positions past its count, and blind counter
\* merges for the split and entry counts, all in the same transaction. Any
\* attempt can abort and run again. A rebuild opens a new generation; when it
\* has passed every group it becomes the serving one, and the sweep range
\* deletes the old generation's keys, its counters included.
\*
\* Locally (stage 1) no other writer exists, and the validated head-key read
\* orders every local writer of a group, so a node alone never splits a group
\* (Green_Generations checks it). Versions from another writer (AdoptGroups)
\* stand for what stage 2 brings over P2P; they go through the same step and
\* are what makes the split count move.
\*
\* AN EXCEPTION TO THE HOUSE RULES, ON PURPOSE. AGENTS.md says a head set is
\* read with one get_parts(key, &[]) point read, never validated. That rule is
\* written for a document's head set, which a merge only adds blocks to and
\* which decides nothing in the transaction that reads it. A view group's head
\* key is different: the transaction that reads it decides from it which head
\* wins, so which position keys to put and delete, and the split and entry
\* counter deltas. It is a decision on a whole value, so the read is a get of
\* h/vh/ (an Ordinary key in crates/engine/storage/src/backends/regolith/
\* classifier.rs), validated at commit; the write stays a blind merge of the
\* head-set operand. Two attempts on one group then conflict and one runs
\* again; attempts on different groups never conflict. No other mechanism
\* fits: without the validation two attempts plan from the same heads, the
\* merge keeps both new versions, and the positions and the split count go
\* stale (Red_UnvalidatedHeadRead); counters folded in commit order would
\* still leave the positions written from a stale winner.
\*
\* WHAT MUST NEVER HAPPEN. The split count differs from the number of split
\* groups; the entry count differs from the number of position keys; a
\* position key holds something other than the chosen head's outputs; the
\* chosen head is not the one every node applying the rule would choose; an
\* aborted attempt leaves a trace in a counter; a swept generation keeps a key.
\*
\* RUST CORRESPONDENCE. A Single view's rebuild step is
\* crates/database/views/src/single/page.rs write_single_page: it reads the
\* serving generation's head key with a validated get (current_heads) and
\* writes the building generation's with a blind merge of the head-set
\* operand, keeping the heads when one of them has the member root it computes. It ends
\* with the serving-the-winner step,
\* crates/database/views/src/single/winner.rs serve_winner: puts for the
\* winner's positions (d/vi/), deletes for the positions only the old winner
\* had, worked out from the heads read, and one blind counter merge of the
\* entry count (h/vn/); the head-choice rule is choose_head in the same
\* file. A rebuild's generation is new, so its step starts from no heads.
\* Queries read the positions in key order
\* (crates/database/views/src/position_read.rs PositionPages). The split
\* count is not written yet: a node alone never splits a group. Planned:
\* db::view::group::drain drain_group (maintenance), db::view::generation
\* (switch and the sweep of an old generation). The head key is folded by
\* the head-set operand of
\* crates/engine/storage/src/backends/regolith/merge/head_set.rs; the
\* two counters are counter operands of DefraMergeOperator
\* (crates/engine/storage/src/backends/regolith/merge/mod.rs) with an exact
\* partial_merge; the rule mirrors crates/building-blocks/crdt/src/field/lww.rs
\* LwwField, which breaks ties on the greater value bytes.
EXTENDS Integers, FiniteSets

\* Groups are small numbers, so a version's stand-in CID can be computed from them.
CONSTANTS Groups
\* Member tree roots a group can have; Count says how many outputs each gives.
CONSTANTS Roots
\* No version is taller than this, which keeps the model finite.
CONSTANTS MaxPrio
\* The transaction slots that can hold an attempt at the same time.
CONSTANTS Txns
\* How many generations the view can ever have (generation 1 is the first build).
CONSTANTS MaxGen
\* The index the reserved empty-group entry sits at (0xFFFFFFFF in the code).
CONSTANTS Reserved
\* The groups versions made by another writer arrive for ({} when the node is alone).
CONSTANTS AdoptGroups
\* The bug switches. GREEN sets each to its correct value; each RED breaks one.
\* "Binary" (correct) or "String": how the step compares two heads' CIDs.
CONSTANTS Compare
\* TRUE (correct): counters move inside the transaction that changes the heads.
CONSTANTS CounterInTxn
\* TRUE (correct): a group is split only when its heads' member roots differ.
CONSTANTS SplitByRoots
\* How the entry count goes down: "Existing" (correct), by one per delete of a
\* position that existed (the reserved marker only when it is there); "None",
\* never; "Blind", by one per blind delete, whether the position existed or not.
CONSTANTS EntryRule
\* TRUE (correct): the step deletes the positions past the winner's last output.
CONSTANTS DeleteLoser
\* TRUE (correct): the commit validates the head keys it read (a get, not the
\* unvalidated get_parts a document's head set uses: see the exception above).
CONSTANTS ValidateHeads
\* TRUE (correct): the commit validates the generation key h/vg/ it read.
CONSTANTS ValidateGen
\* What a write does when a head other than the winner has the root it computes:
\* "Keep" (correct), it keeps the heads and the winner goes on serving; "Fail"
\* (the bug), it fails, and since it changed nothing it fails every time.
CONSTANTS LosingMatch

\* heads[e][g]: the head key of group g in generation e, a set of versions.
VARIABLES heads
\* pos[e]: generation e's position keys, as triples <<group, index, value>>.
VARIABLES pos
\* splitC[e]: generation e's split count key, h/vs/.
VARIABLES splitC
\* entryC[e]: generation e's entry count key, h/vn/.
VARIABLES entryC
\* The generation key h/vg/: which generation serves, and which builds (0 for none).
VARIABLES serving, building
\* The next generation number Db::allocate would hand out.
VARIABLES nextGen
\* The groups the running rebuild has already passed.
VARIABLES passed
\* The generations the sweep has already removed.
VARIABLES swept
\* txn[t]: what transaction slot t is doing: idle, or an attempt it has planned.
VARIABLES txn

\* All the variables, for stuttering steps.
vars == <<heads, pos, splitC, entryC, serving, building, nextGen, passed, swept, txn>>

\* Every generation number the model can use.
Gens == 1..MaxGen

\* How many outputs a member root gives: root 1 gives two, 2 gives one, 3 gives none.
\* Equal inputs give equal outputs, so the count depends on the root alone.
Count(r) == (2 * r) % 3

\* The output indices any group can use.
Indices == 0..1

\* A slot with no attempt in it.
Idle == [ph |-> "idle"]

\* ---- Versions and their CIDs ----
\* A version is its content: its group, its member root and its parents, which
\* are versions themselves. Equal content is the same version, as equal bytes
\* are the same CID: that is what content addressing means.
\* Its priority, its height in the group's history: 1 for a root, else one more
\* than its tallest parent.
RECURSIVE Prio(_)
\* A version with no parents has priority 1; otherwise one above its highest parent.
Prio(v) == IF v.par = {} THEN 1
           ELSE 1 + (CHOOSE m \in {Prio(p) : p \in v.par} :
                        \A n \in {Prio(p) : p \in v.par} : m >= n)

\* Every version a version descends from, through any number of parent links.
RECURSIVE Anc(_)
\* Its parents, and each parent's own ancestors.
Anc(v) == v.par \cup UNION {Anc(p) : p \in v.par}

\* A stand-in for the CID's binary bytes: a 10-bit number mixed from the content.
\* SHA-256 is assumed collision free; NoCidCollision checks the stand-in is too.
RECURSIVE Hash(_), SumHash(_)
\* Mix the group, the root and the parents' own hashes, then keep 10 bits.
Hash(v) == (v.g * 97 + v.root * 389 + SumHash(v.par) * 13 + 5) % 1024
\* The sum of the hashes of a set of versions (the order of a sum does not matter).
SumHash(S) == IF S = {} THEN 0
              ELSE LET x == CHOOSE y \in S : TRUE IN Hash(x) + SumHash(S \ {x})

\* A base32 symbol as a string character: letters a-z are symbols 0..25 and
\* come after the digits 2-7 (symbols 26..31) in ASCII, but before them in the
\* alphabet, which is the binary order. This maps a symbol to its ASCII rank.
Ascii(s) == IF s >= 26 THEN s - 26 ELSE s + 6
\* The two 5-bit symbols of the stand-in CID, compared as a string compares them.
StrKey(h) == Ascii(h \div 32) * 32 + Ascii(h % 32)
\* The key a comparison mode orders CIDs by: the bytes, or the string form.
Key(v, mode) == IF mode = "Binary" THEN Hash(v) ELSE StrKey(Hash(v))

\* w beats x: a higher priority, or an equal one and a greater CID key.
Beats(w, x, mode) == \/ Prio(w) > Prio(x)
                     \/ (Prio(w) = Prio(x) /\ Key(w, mode) > Key(x, mode))
\* The heads in H that beat every other head of H under a mode.
Best(H, mode) == {w \in H : \A x \in H \ {w} : Beats(w, x, mode)}
\* The head-choice rule: the one head that beats every other.
Winner(H, mode) == CHOOSE w \in Best(H, mode) : TRUE

\* ---- What a group serves ----
\* The position keys a head set calls for: none for no heads; the reserved
\* marker naming the winner when it has no output; else one key per output,
\* each naming the winner's item at that index.
Serve(g, H, mode) ==
  IF H = {} THEN {}
  ELSE LET w == Winner(H, mode) IN
       IF Count(w.root) = 0 THEN {<<g, Reserved, w>>}
       ELSE {<<g, i, <<w, i>>>> : i \in 0..(Count(w.root) - 1)}
\* The keys (group and index) of a set of position entries, without values.
Keys(S) == {<<p[1], p[2]>> : p \in S}

\* A group is split when its heads name different member roots. Equivalent
\* heads, equal roots, are not split: either one's items are already the
\* merged state. The RED switch counts any two heads as split.
Split(H) == IF SplitByRoots THEN Cardinality({h.root : h \in H}) > 1
            ELSE Cardinality(H) > 1
\* The split a head set really has, by the design's definition, for the invariant.
TrulySplit(H) == Cardinality({h.root : h \in H}) > 1
\* 1 for a split head set, 0 otherwise, to add up as a counter delta.
SplitBit(H) == IF Split(H) THEN 1 ELSE 0

\* ---- The serving-the-winner step ----
\* What the step writes when group g's heads go from hr (as read) to nh, in
\* one generation: puts of the new winner's positions, and deletes of every
\* position the old winner had that the new one does not. The step works out
\* the old positions from the heads it read, so it reads no position key.
PutKeys(g, hr, nh) == Keys(Serve(g, nh, Compare))
\* The positions to delete: the old winner's that the new winner does not put.
DelKeys(g, hr, nh) == IF DeleteLoser
                      THEN Keys(Serve(g, hr, Compare)) \ PutKeys(g, hr, nh)
                      ELSE {}
\* The position keys after the step: replaced and deleted keys go, new ones come.
PosAfter(P, g, hr, nh) ==
  {p \in P : <<p[1], p[2]>> \notin PutKeys(g, hr, nh) \cup DelKeys(g, hr, nh)}
    \cup Serve(g, nh, Compare)
\* Every key a step could blindly delete for group g: each output index and
\* the reserved one, except those it puts. The "Blind" RED counts all of them.
BlindDelKeys(g, hr, nh) ==
  {<<g, i>> : i \in Indices \cup {Reserved}} \ PutKeys(g, hr, nh)
\* The entry count's delta: plus each put at a position that did not exist,
\* minus each delete of a position that existed. The old winner's keys are
\* the ones that exist, so DelKeys holds only existing positions.
EntryDelta(g, hr, nh) ==
  Cardinality(PutKeys(g, hr, nh) \ Keys(Serve(g, hr, Compare)))
    - (CASE EntryRule = "Existing" -> Cardinality(DelKeys(g, hr, nh))
         [] EntryRule = "None"     -> 0
         [] EntryRule = "Blind"    -> Cardinality(BlindDelKeys(g, hr, nh)))
\* The split count's delta: +1 when the group becomes split, -1 when it settles.
SplitDelta(hr, nh) == SplitBit(nh) - SplitBit(hr)
\* The head key after a blind merge of the head-set operand: remove the heads
\* the writer replaced, add the ones it introduced. Validated, this equals nh;
\* unvalidated, a concurrent writer's head survives beside it.
HeadMerge(cur, hr, nh) == (cur \ (hr \ nh)) \cup (nh \ hr)

\* ---- What a transaction can plan ----
\* The generations a drain writes to: the serving one, and the building one.
Live == {serving} \cup (IF building = 0 THEN {} ELSE {building})
\* The heads a write in generation e builds on: its own heads, or, for a group
\* the building generation does not have yet, the serving generation's, since
\* a rebuild under the same definition links a changed group to its heads.
Base(e, g) == IF heads[e][g] # {} \/ e # building THEN heads[e][g]
              ELSE heads[serving][g]
\* The new versions of group g with member root r over any of the parent
\* sets in PS, leaving out any taller than the model allows.
NewVersions(g, r, PS) ==
  {v \in {[g |-> g, root |-> r, par |-> P] : P \in PS} : Prio(v) <= MaxPrio}
\* The parents a local write can list over base heads B: none for a group's
\* first version; else every head (a merge, when every source version they
\* name is held) or the one head it computed from (when some are missing,
\* so the other heads stay and so does the split).
LocalParents(B) == IF B = {} THEN {{}} ELSE {B} \cup {{b} : b \in B}
\* The head sets a local write (a drain or a rebuild step) can leave in
\* generation e, when the group's members give root r: when a base head's root
\* already matches, keep the base heads, all of them, whichever wins
\* (Equivalent group versions: no query, no lens, no new version); write nothing for a group that has no version and no
\* output; else a new version over the parents above.
LocalChoices(e, g, r) ==
  LET H == heads[e][g]
      B == Base(e, g)
      match == {h \in B : h.root = r}
  IN IF match # {}
       THEN IF LosingMatch = "Fail" /\ Winner(B, Compare) \notin match THEN {}
            ELSE {IF H = {} THEN B ELSE H}
     ELSE IF B = {} /\ Count(r) = 0 THEN {H}
     ELSE {(H \ v.par) \cup {v} : v \in NewVersions(g, r, LocalParents(B))}
\* The parents another writer's version can list: every head the node has
\* (a descendant of them all); the parents of one head (a sibling of it,
\* written concurrently with it, a first version beside a first version
\* included); or the parents of an older version (a branch forked off that
\* point of the group's history). A second first version beside a taller
\* history is left out to keep the model small; none for a group's first.
OtherParents(H) ==
  IF H = {} THEN {{}}
  ELSE {H} \cup {h.par : h \in H} \cup ({a.par : a \in UNION {Anc(h) : h \in H}} \ {{}})
\* The versions another writer could have made of group g, any root, that
\* the node does not already hold as a head or an ancestor of one.
OtherVersions(e, g) ==
  LET H == heads[e][g]
  IN {v \in UNION {NewVersions(g, r, OtherParents(H)) : r \in Roots} :
        v \notin H \cup UNION {Anc(h) : h \in H}}
\* Adopting such a version: it replaces the heads it descends from, and
\* stands beside the others.
Adopted(H, v) == {h \in H : h \notin Anc(v)} \cup {v}
\* A head is covered when another head's history holds a version with its root.
Covered(H) == {h \in H : \E o \in H \ {h} : \E a \in Anc(o) : a.root = h.root}

\* ---- Actions ----
\* Plan an attempt in slot t: remember what it read (the heads of each
\* generation it writes, and h/vg/) and the heads it will leave. With the RED
\* switch CounterInTxn off, the counters move here, outside the transaction.
Plan(t, kind, g, T, nh) ==
  /\ txn' = [txn EXCEPT ![t] = [ph |-> "planned", kind |-> kind, g |-> g,
                                 gs |-> <<serving, building>>,
                                 hr |-> [e \in T |-> heads[e][g]], nh |-> nh]]
  /\ IF CounterInTxn THEN UNCHANGED <<splitC, entryC>>
     ELSE /\ splitC' = [e \in Gens |-> IF e \in T
                          THEN splitC[e] + SplitDelta(heads[e][g], nh[e]) ELSE splitC[e]]
          /\ entryC' = [e \in Gens |-> IF e \in T
                          THEN entryC[e] + EntryDelta(g, heads[e][g], nh[e]) ELSE entryC[e]]
  /\ UNCHANGED <<heads, pos, serving, building, nextGen, passed, swept>>

\* A maintenance drain of group g, whose members now give root r (a source
\* write changed them, and its note led here): one transaction over every
\* live generation, each left with a head set the local-write rules allow. A
\* drain that would change nothing (its root already served) writes nothing.
Drain(t, g, r) ==
  /\ txn[t] = Idle
  /\ \E nh \in [Live -> UNION {LocalChoices(e, g, r) : e \in Live}] :
       /\ \A e \in Live : nh[e] \in LocalChoices(e, g, r)
       /\ \E e \in Live : nh[e] # heads[e][g]
       /\ Plan(t, "drain", g, Live, nh)

\* A rebuild step for a group it has not passed: the same local-write rules,
\* in the building generation only. It may write nothing (no output).
RebuildStep(t, g, r) ==
  /\ txn[t] = Idle
  /\ building # 0
  /\ g \notin passed
  /\ \E h \in LocalChoices(building, g, r) :
       Plan(t, "rebuild", g, {building}, [e \in {building} |-> h])

\* Adopt a version another writer made of group g, in one live generation.
Adopt(t, g, e) ==
  /\ g \in AdoptGroups
  /\ txn[t] = Idle
  /\ e \in Live
  /\ \E v \in OtherVersions(e, g) :
       Plan(t, "adopt", g, {e}, [x \in {e} |-> Adopted(heads[e][g], v)])

\* Drop a head another head's history covers, in one live generation.
DropCovered(t, g, e) ==
  /\ txn[t] = Idle
  /\ e \in Live
  /\ \E h \in Covered(heads[e][g]) :
       Plan(t, "drop", g, {e}, [x \in {e} |-> heads[e][g] \ {h}])

\* An attempt's reads still hold: each head key it read (a validated get, the
\* exception above) and h/vg/.
Valid(a) == /\ ValidateHeads => \A e \in DOMAIN a.hr : heads[e][a.g] = a.hr[e]
            /\ ValidateGen => a.gs = <<serving, building>>

\* Commit slot t's attempt: in every generation it wrote, merge the head-set
\* operand into the head key, write the winner's positions and delete the
\* rest, and merge the two counter deltas, all at once. A rebuild step also
\* records that it passed the group.
Commit(t) ==
  LET a == txn[t]
      T == DOMAIN a.hr
  IN /\ a.ph = "planned"
     /\ Valid(a)
     /\ heads' = [e \in Gens |-> IF e \in T
                    THEN [heads[e] EXCEPT ![a.g] = HeadMerge(@, a.hr[e], a.nh[e])]
                    ELSE heads[e]]
     /\ pos' = [e \in Gens |-> IF e \in T THEN PosAfter(pos[e], a.g, a.hr[e], a.nh[e])
                                         ELSE pos[e]]
     /\ IF CounterInTxn
          THEN /\ splitC' = [e \in Gens |-> IF e \in T
                               THEN splitC[e] + SplitDelta(a.hr[e], a.nh[e]) ELSE splitC[e]]
               /\ entryC' = [e \in Gens |-> IF e \in T
                               THEN entryC[e] + EntryDelta(a.g, a.hr[e], a.nh[e]) ELSE entryC[e]]
          ELSE UNCHANGED <<splitC, entryC>>
     /\ passed' = IF a.kind = "rebuild" THEN passed \cup {a.g} ELSE passed
     /\ txn' = [txn EXCEPT ![t] = Idle]
     /\ UNCHANGED <<serving, building, nextGen, swept>>

\* An attempt aborts: on a conflict, or for any other reason (a crash, a
\* failed read). Nothing it planned lands; its slot is free to run it again.
Abort(t) ==
  /\ txn[t].ph = "planned"
  /\ txn' = [txn EXCEPT ![t] = Idle]
  /\ UNCHANGED <<heads, pos, splitC, entryC, serving, building, nextGen, passed, swept>>

\* A refresh starts a rebuild in a fresh generation, whose keys start empty.
StartRebuild ==
  /\ building = 0
  /\ nextGen <= MaxGen
  /\ building' = nextGen
  /\ nextGen' = nextGen + 1
  /\ passed' = {}
  /\ UNCHANGED <<heads, pos, splitC, entryC, serving, swept, txn>>

\* The rebuild has passed every group: one write makes its generation serve.
Switch ==
  /\ building # 0
  /\ passed = Groups
  /\ serving' = building
  /\ building' = 0
  /\ UNCHANGED <<heads, pos, splitC, entryC, nextGen, passed, swept, txn>>

\* The sweep range-deletes a generation that neither serves nor builds: its
\* head keys, position keys, split count and entry count.
Sweep(e) ==
  /\ e < nextGen
  /\ e \notin {serving, building} \cup swept
  /\ heads' = [heads EXCEPT ![e] = [g \in Groups |-> {}]]
  /\ pos' = [pos EXCEPT ![e] = {}]
  /\ splitC' = [splitC EXCEPT ![e] = 0]
  /\ entryC' = [entryC EXCEPT ![e] = 0]
  /\ swept' = swept \cup {e}
  /\ UNCHANGED <<serving, building, nextGen, passed, txn>>

\* The first build is generation 1, serving, with nothing in it yet.
Init ==
  /\ heads = [e \in Gens |-> [g \in Groups |-> {}]]
  /\ pos = [e \in Gens |-> {}]
  /\ splitC = [e \in Gens |-> 0]
  /\ entryC = [e \in Gens |-> 0]
  /\ serving = 1
  /\ building = 0
  /\ nextGen = 2
  /\ passed = {}
  /\ swept = {}
  /\ txn = [t \in Txns |-> Idle]

\* Any of the actions, by any slot, on any group and generation.
Next ==
  \/ \E t \in Txns, g \in Groups, r \in Roots : Drain(t, g, r) \/ RebuildStep(t, g, r)
  \/ \E t \in Txns, g \in Groups, e \in Gens : Adopt(t, g, e) \/ DropCovered(t, g, e)
  \/ \E t \in Txns : Commit(t) \/ Abort(t)
  \/ StartRebuild
  \/ Switch
  \/ \E e \in Gens : Sweep(e)

\* The whole behaviour: start, then take steps.
Spec == Init /\ [][Next]_vars

\* ---- Invariants ----
\* The split count always equals the number of groups whose heads name
\* different member roots, in every generation (a swept one has none).
SplitExact == \A e \in Gens :
  splitC[e] = Cardinality({g \in Groups : TrulySplit(heads[e][g])})

\* The entry count always equals the number of position keys, reserved
\* empty-group markers included.
EntryExact == \A e \in Gens : entryC[e] = Cardinality(pos[e])

\* The position keys always hold exactly what the chosen heads call for:
\* each group's winner's outputs, or its reserved marker, and nothing else.
PositionsExact == \A e \in Gens :
  pos[e] = UNION {Serve(g, heads[e][g], Compare) : g \in Groups}

\* The head served is the one the head-choice rule picks over binary CID
\* bytes, which every node applies: so every node serves the same head.
ServesRuleWinner == \A e \in Gens, g \in Groups :
  heads[e][g] # {} =>
    \A p \in pos[e] : p[1] = g =>
      (IF p[2] = Reserved THEN p[3] ELSE p[3][1]) = Winner(heads[e][g], "Binary")

\* The rule always picks exactly one head, and its pick is a function of the
\* head set alone, so arrival order cannot change it.
HeadChoiceDeterministic == \A e \in Gens, g \in Groups :
  heads[e][g] # {} => Cardinality(Best(heads[e][g], "Binary")) = 1

\* The stand-in CIDs never collide among the heads of one group (SHA-256 is assumed collision free).
NoCidCollision == \A e \in Gens, g \in Groups :
  \A a, b \in heads[e][g] : a # b => Hash(a) # Hash(b)

\* A swept generation keeps no key: no head key, no position, no counter.
SweptHoldsNothing == \A e \in swept :
  /\ \A g \in Groups : heads[e][g] = {}
  /\ pos[e] = {}
  /\ splitC[e] = 0
  /\ entryC[e] = 0

\* A rebuild never gets stuck on a group: whatever root the group's members
\* give, if a head it builds on has that root, the step has something to do.
RebuildNeverStuck == building # 0 =>
  \A g \in Groups \ passed, r \in Roots :
    (\E h \in Base(building, g) : h.root = r) => LocalChoices(building, g, r) # {}

\* With no other writer, a node alone never splits a group: its writes to a
\* group are ordered by the validated head-key read.
LocalNeverSplits == \A e \in Gens : splitC[e] = 0 /\ \A g \in Groups : Cardinality(heads[e][g]) <= 1

\* Keep the model finite: counters stay small (they would only run away under a bug).
StateBound == \A e \in Gens : splitC[e] \in -4..4 /\ entryC[e] \in -8..8
====
