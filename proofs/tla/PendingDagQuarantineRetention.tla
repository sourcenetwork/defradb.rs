---- MODULE PendingDagQuarantineRetention ----
\* Use natural numbers for budgets and finite sets for records and roots.
EXTENDS Naturals, FiniteSets

\* A peer pays for a root when the receiver accepts its push. On a terminal
\* rejection the live obligation becomes evidence, but the admission is still
\* paid for. A later push of that root starts a new live obligation on the same
\* admission. Either record can go first; neither can take the other's capacity.
\* The evidence has room for only so many records and bytes. A sweep can plan a
\* removal, but its snapshot must not let it delete a replacement.
\*
\* PendingDagQuarantine checks which outcomes go to quarantine. This model checks
\* what happens after that decision, for readable records with paid admission.
\* In crates/database/p2p/src/sync/pending_store/store.rs: register/take_new is
\* Push; quarantine/make_quarantine_room is Reject; discharge is RemoveLive;
\* expire_quarantined/retain_page is PlanRetention/CommitRetention. Store
\* transactions commit atomically except that the plan comes from an earlier read.
\* One selected row represents one entry of a retention page. Its symbolic
\* payload distinguishes values even when their size and stamp agree. Rust
\* compares a digest of the whole value. Spec excludes legacy and slotless rows.
\* StartupSpec checks the survivor floor on over-budget legacy snapshots;
\* RetentionRaceSpec checks a concurrent replacement against one such plan.

\* Each Red selects one broken rule; a Green selects none.
CONSTANT Bug

\* Four roots ordered like the storage keys. Three share a pushing peer, so
\* a fresh root can hit the peer share before the global slot limit.
Roots == 1..4
\* The four roots are all charged to one of these two peers.
Peers == {1, 2}
\* Only the last root is owned by the second peer.
Peer(r) == IF r = 4 THEN 2 ELSE 1
\* Small independent bounds: three small rows break count but not bytes;
\* two larger rows break bytes but not count. Size 4 cannot fit even alone.
CountLimit == 2
\* Keep at most three bytes in addition to the separate two-row ceiling.
ByteLimit == 3
\* Exercise small, large-but-fitting, and individually oversized rows.
SizeChoices == {1, 2, 4}
\* Three live or quarantined admissions fit in the durable ledger.
SlotLimit == 3
\* A single peer cannot use all the durable admission slots.
PeerLimit == 2
\* Use two ticks to cross the strict age boundary, without an unbounded clock.
LastTick == 2
\* A row is still recent one tick after it was stamped.
KeepFor == 1

\* Store the live obligations, evidence, paid roots, ledger, clock and sweep plan.
VARIABLES live, evidence, paid, charges, now, planned
\* Use the same state tuple for stuttering and action properties.
vars == <<live, evidence, paid, charges, now, planned>>

\* `live` lists the roots still owed a merge, including acknowledged re-pushes.
\* Each evidence row carries its root, footprint, rejection time and payload.
\* `paid` tracks durable slot ownership independently of the live/evidence rows;
\* `charges` is the ledger used to admit another root of the same peer.
\* `planned` holds the snapshot row a retention page will try to remove.
InitAt(t) ==
    \* Start without live obligations, occupied slots or outstanding deletions.
    /\ live = {} /\ paid = {} /\ planned = {}
    \* Every peer begins with an empty charge ledger.
    /\ charges = [p \in Peers |-> 0]
    \* Pick the modeled start time for this scenario.
    /\ now = t

\* The normal run also starts with no evidence.
Init == InitAt(0) /\ evidence = {}

\* Find all evidence at one stable root key.
Rows(r, rows) == {row \in rows : row.root = r}
\* Ignore the record contents when testing which roots are retained.
RootsOf(rows) == {row.root : row \in rows}
\* Select the roots that count against a particular peer's share.
ForPeer(p, roots) == {r \in roots : Peer(r) = p}
\* Use size for the budget and payload to distinguish equal-sized writes.
Row(root, size, stamp, payload) ==
    [root |-> root, size |-> size, stamp |-> stamp, payload |-> payload]

\* Storage footprint includes the key as well as the value.
RECURSIVE Bytes(_)
Bytes(rows) ==
    \* An empty set takes no space.
    IF rows = {} THEN 0
    \* Pick any row; addition makes the traversal order immaterial.
    ELSE LET row == CHOOSE q \in rows : TRUE
         \* Count the selected row once and add the rest.
         IN row.size + Bytes(rows \ {row})

\* Eviction breaks equal-stamp ties by storage key, not by traversal order.
Before(a, b) == a.stamp < b.stamp \/ (a.stamp = b.stamp /\ a.root < b.root)
\* Pick a row before every other row unless this Red reverses the scan.
Victim(rows) == CHOOSE a \in rows :
    \A b \in rows \ {a} : IF Bug = "NewestFirst" THEN Before(b, a) ELSE Before(a, b)

\* The replaced row has already been credited. Drop older rows until the
\* incoming one fits. Each guard can independently be broken by a mutant.
RECURSIVE MakeRoom(_, _)
MakeRoom(rows, size) ==
    \* If nothing remains, the caller has already checked that the new row fits alone.
    IF rows = {} \/
       \* Reserve a count entry for the incoming row.
       (/\ (Bug = "NoCount" \/ Cardinality(rows) + 1 <= CountLimit)
        \* Reserve the incoming row's exact footprint as well.
        /\ (Bug = "NoBytes" \/ Bytes(rows) + size <= ByteLimit))
    \* Existing rows are safe to keep only when both ceilings allow the replacement.
    THEN rows
    \* Otherwise, drop another victim and test the budgets again.
    ELSE MakeRoom(rows \ {Victim(rows)}, size)

\* Release only the paid victims of this transaction, and debit their peers.
Return(roots) ==
    \* Only a root that still owns a slot can give it back.
    LET released == paid \cap roots
    \* Free those slots and leave the others occupied.
    IN /\ paid' = paid \ released
       \* Debit each peer only for the released roots it paid for.
       /\ charges' = [p \in Peers |-> charges[p] - Cardinality(ForPeer(p, released))]

\* Peer(r) is the payer, not the current recovery provider. Changing the
\* provider of an already paid root leaves both charge ledgers unchanged.
\* A re-push can be acknowledged even at capacity. A fresh admission needs
\* both its own slot and room in its peer's share.
Push(r) ==
    \* A root already in the live set does not need another live record.
    /\ r \notin live
    \* The accepted root now has an outstanding obligation.
    /\ live' = live \cup {r}
    \* Reuse the existing payment, unless the mutant forces a fresh admission.
    /\ IF r \in paid /\ Bug # "ReadmitRepush" THEN UNCHANGED <<paid, charges>>
       \* An unpaid root needs one free slot globally.
       ELSE /\ Cardinality(paid) < SlotLimit
            \* It also needs capacity in its owner's share.
            /\ charges[Peer(r)] < PeerLimit
            \* Record the slot owner before accounting for the charge.
            /\ paid' = paid \cup {r}
            \* Increment only the submitting peer's charge.
            /\ charges' = [charges EXCEPT ![Peer(r)] = @ + 1]
    \* Admission does not consume evidence or a sweep plan, or advance time.
    /\ UNCHANGED <<evidence, now, planned>>

\* A rejection retires the live obligation. A fitting row replaces its
\* evidence; an oversized row leaves every previous row in place. A victim
\* with a re-push in progress still owns its admission.
Reject(r, size) ==
    \* Only a live obligation can move into evidence.
    /\ r \in live
    \* Remove that obligation when the rejection commits.
    /\ live' = live \ {r}
    \* A replacement does not compete with the old value for the same key.
    /\ LET others == evidence \ Rows(r, evidence)
           \* Fit the new row, or avoid changing anything if it cannot fit alone.
           kept == IF size <= ByteLimit
                   THEN MakeRoom(others, size) \cup {Row(r, size, now, "replacement")}
                   \* Only the oversize Red forgets the old value on this path.
                   ELSE IF Bug = "DropPreviousOnOversize" THEN others ELSE evidence
           \* A removed root still owns a slot if a live obligation needs it.
           lost == (RootsOf(evidence) \cup {r}) \ (RootsOf(kept) \cup live')
       \* Publish the retained rows and return only charges no owner needs.
       IN /\ evidence' = kept
          \* Only the premature-release Red also returns a still-shared payment.
          /\ Return(IF Bug = "FreeOnReject" THEN lost \cup {r} ELSE lost)
    \* Rejection uses the current time and cannot change the sweep snapshot.
    /\ UNCHANGED <<now, planned>>

\* Merge completion or supersession removes the live row but not evidence.
RemoveLive(r) ==
    \* Only an outstanding live obligation can finish this way.
    /\ r \in live
    \* Retire the outstanding work.
    /\ live' = live \ {r}
    \* Release the payment if no evidence still shares it.
    /\ Return(IF Rows(r, evidence) = {} THEN {r} ELSE {})
    \* Completion leaves the evidence and any sweep plan alone.
    /\ UNCHANGED <<evidence, now, planned>>

\* Filter expired rows using the inclusive last usable tick.
Recent(rows) == {row \in rows : now <= row.stamp + KeepFor}
\* A recent row still cannot be kept if it exceeds the budget on its own.
Eligible(rows) == {row \in Recent(rows) : row.size <= ByteLimit}
\* Compare timestamp and stable key in the same order as eviction.
NewerThan(row, rows) == {other \in rows : Before(row, other)}

\* `expire_quarantined` admits only recent, individually fitting rows to
\* the count-capped candidates, then takes their newest-first byte prefix.
\* Its deletion pass also removes oversized rows that might sort above
\* the resulting floor.
StartupKeep(rows) ==
    \* Normally disqualify oversized rows before assigning count slots.
    LET candidates == IF Bug = "StartupNoOversizePrefilter"
                      THEN Recent(rows) ELSE Eligible(rows)
        \* Keep the newest rows that can claim a count slot.
        newest == {row \in candidates :
                       Cardinality(NewerThan(row, candidates)) < CountLimit}
        \* Keep only those whose complete newer prefix also fits the byte cap.
        prefix == {row \in newest :
                       Bytes(NewerThan(row, newest) \cup {row}) <= ByteLimit}
        \* Remove individually oversized rows even if they sort above the floor.
        keepable == IF Bug = "StartupKeepOversized"
                    THEN Recent(rows) ELSE Eligible(rows)
    \* An empty prefix leaves the Rust floor at the age cutoff; the
    \* deletion pass still removes rows that cannot fit by themselves.
    IN {row \in keepable : prefix = {} \/ (\E floor \in prefix : ~Before(row, floor))}

\* A sweep plans against its snapshot's survivor floor. A re-push or a
\* replacement may commit first. Only the value in the snapshot can go.
PlanRetention(row) ==
    \* Take one row from outside the survivor floor when no page is planned yet.
    /\ planned = {} /\ row \in evidence /\ row \notin StartupKeep(evidence)
    \* Save the whole selected value, not merely its key or timestamp.
    /\ planned' = {row}
    \* Planning only reads live records, evidence and charges.
    /\ UNCHANGED <<live, evidence, paid, charges, now>>

\* Finish a planned removal without deleting a new value or losing a live root.
CommitRetention ==
    \* Consume exactly one pending plan, even if the selected value has changed.
    /\ planned # {} /\ planned' = {}
    \* Read the sole row saved in that plan.
    /\ LET old == CHOOSE row \in planned : TRUE
           \* The stale-plan Red would remove every value now stored at that key.
           removed == CASE Bug = "StalePlan" -> Rows(old.root, evidence)
                        \* The timestamp Red mistakes a same-second write for the old row.
                        [] Bug = "TimestampOnly" ->
                             {row \in Rows(old.root, evidence) : row.stamp = old.stamp}
                        \* This Red discards the plan without removing the selected row.
                        [] Bug = "KeepExpired" -> {}
                        \* Correct removal requires the entire saved value to still match.
                        [] OTHER -> planned \cap evidence
       \* Erase only the rows that passed the commit-time check.
       IN /\ evidence' = evidence \ removed
          \* Unlike the dropped-repush Red, do not cancel the new live obligation.
          /\ live' = IF Bug = "DropRepush" THEN live \ RootsOf(removed) ELSE live
          \* Release a slot only if no live record shares the removed evidence.
          /\ Return(RootsOf(removed) \ live')
    \* The retention transaction itself does not advance time.
    /\ UNCHANGED now

\* Advance one tick until the small modeled clock stops.
Tick ==
    \* Increase the tick without exceeding the finite clock horizon.
    /\ now < LastTick /\ now' = now + 1
    \* Time changes age, not stored obligations, evidence, or the sweep snapshot.
    /\ UNCHANGED <<live, evidence, paid, charges, planned>>

\* The ordinary system can change one live record, plan or commit a sweep, or let time pass.
Next ==
    \/ \E r \in Roots : Push(r) \/ RemoveLive(r) \/ (\E size \in SizeChoices : Reject(r, size))
    \* The sweep may select a stored row for its next page.
    \/ \E row \in evidence : PlanRetention(row)
    \* A previously planned page may commit on its own step.
    \/ CommitRetention
    \* Time can pass between those transactions.
    \/ Tick

\* A normal run starts empty and any legal step may also stutter.
Spec == Init /\ [][Next]_vars

\* The retained rows really fit both ceilings after each committed write.
INV_CountBound == Cardinality(evidence) <= CountLimit
INV_ByteBound == Bytes(evidence) <= ByteLimit

\* The two ledgers agree: a root occupies a slot while either row exists,
\* and its peer pays once for that root, not once for each of its rows.
INV_PaidLifetime == paid = live \cup RootsOf(evidence)
    \* The count charged to each peer matches exactly the slots it owns.
    /\ \A p \in Peers : charges[p] = Cardinality(ForPeer(p, paid))

\* A root that already paid can re-push, even if no new admission would fit.
INV_ReusableAdmission == \A r \in RootsOf(evidence) \ live : ENABLED Push(r)

\* If a write evicts evidence, every victim except the replaced row is
\* older than any old, eligible row kept through the same write.
ACT_OldestEviction == [][
    \A incoming \in evidence' \ evidence, gone \in evidence \ evidence',
       kept \in evidence \cap evidence' :
        gone.root # incoming.root /\ kept.root # incoming.root => Before(gone, kept)
    ]_vars

\* A rejection with evidence too large to store keeps the previous evidence,
\* including any earlier rejection of the same root.
ACT_KeepPreviousOnOversize == [][
    \A r \in Roots, size \in SizeChoices :
        (size > ByteLimit /\ Reject(r, size)) => evidence' = evidence
    ]_vars

\* A retention page takes the old row if still present, never its replacement
\* or the acknowledged live re-push that now shares the admission.
ACT_RemoveExpired == [][planned # {} /\ planned' = {} => planned \cap evidence' = {}]_vars
ACT_KeepRefreshed == [][planned # {} /\ planned' = {} => (evidence \ planned) \subseteq evidence']_vars
ACT_KeepRepush == [][planned # {} /\ planned' = {} => live' = live]_vars

\* Start over the byte budget with two recent, individually fitting rows.
\* The older key is below the floor. A re-push followed by rejection can
\* replace it before the page commits, without advancing the clock or
\* changing the footprint. The new write, unlike the stale page, may evict
\* the other row to make space. Limit this witness to the one racing root.
\* The first stored key is the one this trace can replace.
RaceRoot == 1
\* The sweep sees the original value at the ordinary pre-replacement footprint.
RaceVictim == Row(RaceRoot, 2, 0, "original")
RetentionRaceInit ==
    \* Keep both the expiry clock and the pending plan at their initial values.
    /\ now = 0 /\ live = {} /\ planned = {}
    \* Both seed records fit alone but together exceed the byte ceiling.
    /\ evidence = {RaceVictim, Row(4, 2, 0, "neighbor")}
    \* Give both recorded roots their existing durable payment.
    /\ paid = RootsOf(evidence)
    \* Derive each peer's charge from those paid roots.
    /\ charges = [p \in Peers |-> Cardinality(ForPeer(p, paid))]

\* Explore the timings of the original plan, the re-push, the replacement, and completion.
RetentionRaceNext ==
    \/ PlanRetention(RaceVictim)
    \* Reopen the paid root without deleting the selected evidence.
    \/ Push(RaceRoot)
    \* Before the clock changes, retire that same root to a different value.
    \/ Reject(RaceRoot, 2)
    \* The pending page can attempt deletion before or after the replacement.
    \/ CommitRetention

\* The race starts in the over-budget legacy state and may pause between any two steps.
RetentionRaceSpec == RetentionRaceInit /\ [][RetentionRaceNext]_vars

\* Independently check the pure startup floor for all these small legacy
\* snapshots, including ones that have an individually oversized row.
LegacyChoices == [size : SizeChoices, stamp : 0..LastTick] \cup
    {[size |-> 0, stamp |-> 0]}
\* Enumerate storage snapshots at the final tick, using zero size for a missing record.
StartupInputs ==
    /\ InitAt(LastTick)
    \* The startup property depends only on the evidence and time.
    /\ evidence \in {
           \* Interpret each nonempty choice as one record at its stable key.
           {Row(r, input[r].size, input[r].stamp, "legacy") :
               r \in {k \in Roots : input[k].size # 0}} :
           \* Choose a legacy state independently for every key.
           input \in [Roots -> LegacyChoices]}

\* Check the pure startup prediction without changing the enumerated state.
StartupSpec == StartupInputs /\ [][UNCHANGED vars]_vars

\* Every kept record must be recent, fit on its own and fit under both total ceilings.
INV_StartupEligibleAndBounded ==
    \* Compute the retained snapshot once so all tests refer to the same set.
    LET kept == StartupKeep(evidence)
    \* No individually ineligible row appears among the retained values.
    IN /\ kept \subseteq Eligible(evidence)
       \* The number of retained records stays within the record ceiling.
       /\ Cardinality(kept) <= CountLimit
       \* Their combined footprint also stays within the byte ceiling.
       /\ Bytes(kept) <= ByteLimit

\* No newer eligible row is skipped, and another eligible row cannot be
\* appended within both bounds. In particular, if all eligible rows fit,
\* an individually oversized neighbor cannot cause any of them to go.
INV_StartupKeepsNewestThatFit ==
    LET kept == StartupKeep(evidence)
        \* Compare only individually eligible omitted rows with the kept ones.
        omitted == Eligible(evidence) \ kept
    IN /\ \A gone \in omitted, row \in kept : Before(gone, row)
       \* Test whether the newest omitted row could have fit along with the survivors.
       /\ \A next \in omitted :
             NewerThan(next, omitted) = {} =>
                 Cardinality(kept) = CountLimit \/ Bytes(kept) + next.size > ByteLimit
====
