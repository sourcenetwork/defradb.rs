---- MODULE CertifiedCompaction ----
\* A receiver stages a notice, fetches its certified heads, then installs it.
\* Fresh replicas may start at any cut; older cuts only add witnesses.
\* Merges need retained history, and a retirement fence prevents stale rows.
\* Rust: checkpoint.rs restore_staged_checkpoint_with_profile, plan_pruning;
\* block/compaction/snapshot.rs LwwCheckpointSnapshot::install;
\* dag_fetcher.rs recover_checkpoint, poll_fetch_blocks_rotating;
\* watermark.rs install_collection_watermark. Paths are in the registry.
EXTENDS Naturals, FiniteSets, Sequences, TLC

\* Each switch removes only its named production guard.
CONSTANTS AllowOverwrite, AllowAdvanceOverLive, AllowSkip, AllowPendingPrune, AllowResurrection,
          AllowWrongEpochParent, AllowExtraRetry, AllowRepeatRestore, RestoreLimit,
          AllowUnrelatedHistory, AllowHistoricalReplay
\* RestoreLimit is 128 in the production-bound run and 2 in boundary runs.
\* Three distinct pairs suffice to cross the small boundary; failures spend no slot.
\* A pair identifies both the missing block and its certifying cut.
Pairs == {<<0, 1>>, <<0, 2>>, <<1, 2>>}
\* One record keeps unchanged state explicit through EXCEPT.
VARIABLE s
\* The complete state is this record.
vars == <<s>>

\* Heads 1 and 2 are checkpoint cuts; 3 is native history and 4 a merged head.
\* A replica starts empty or with native heads that must not be overwritten.
Init ==
    /\ s \in {[phase |-> "idle", heads |-> heads, nativeHeads |-> heads, active |-> 0,
               proposed |-> 0, parent |-> 0, pair |-> <<0, 1>>,
               restored |-> <<>>, pending |-> FALSE, retained |-> {"old", "unneeded"},
               witnesses |-> {}, cuts |-> <<>>, epochs |-> <<>>,
               watermarkInstalled |-> FALSE, uncovered |-> FALSE,
               retired |-> FALSE, row |-> TRUE, attempt |-> 0]
              : heads \in {{}, {3}}}

\* A notice may name a fresh, current, successor, or historical cut.
Stage ==
    /\ s.phase = "idle"
    /\ Len(s.restored) < RestoreLimit \/ (AllowExtraRetry /\ Len(s.restored) = RestoreLimit)
    /\ \E pair \in Pairs, prior \in 0..1:
        /\ pair \notin {s.restored[i] : i \in 1..Len(s.restored)} \/ AllowRepeatRestore
        /\ prior < pair[2]
        /\ s' = [s EXCEPT !.phase = "staged", !.pair = pair,
                          !.proposed = pair[2], !.parent = prior]

\* All certified heads land before installation is attempted.
FetchHeads ==
    /\ s.phase = "staged"
    /\ s' = [s EXCEPT !.phase = "heads"]

\* Failed staging, fetching or installation consumes no successful-restore slot.
Retry ==
    /\ s.phase \in {"staged", "heads"}
    /\ s' = [s EXCEPT !.phase = "idle"]

\* A new fetch attempt owns a new dedup set, not a lifetime retry counter.
NewAttempt ==
    /\ s.phase = "idle" /\ s.attempt = 0
    /\ s' = [s EXCEPT !.restored = <<>>, !.attempt = 1]

\* Installation changes state only for a fresh replica or a successor.
Install ==
    /\ s.phase = "heads"
    \* The fresh-replica and post-install advancement guards have independent
    \* RED switches so each guard can be refuted on its own trace.
    /\ (IF s.active = 0
        THEN AllowOverwrite \/ s.heads = {}
        ELSE AllowAdvanceOverLive \/ s.proposed <= s.active \/ s.heads = {s.active})
    /\ (s.active = 0 \/ s.proposed <= s.active \/ s.parent = s.active \/ AllowSkip)
    \* Historical recovery needs a stored ancestry link, not just a smaller number.
    /\ IF s.proposed < s.active
       THEN s.cuts[Len(s.cuts)].parent = s.proposed \/ AllowUnrelatedHistory ELSE TRUE
    /\ LET replaces == s.active = 0 \/ s.proposed > s.active
                       \/ (AllowHistoricalReplay /\ s.proposed < s.active)
           \* Each active checkpoint stores its cut and its actual parent link.
           checkpoint == [cut |-> s.proposed, parent |-> s.parent]
       IN s' = [s EXCEPT !.active = IF replaces THEN s.proposed ELSE @,
                         !.heads = IF replaces THEN {s.proposed} ELSE @,
                         !.witnesses = @ \cup {s.proposed},
                         !.cuts = IF replaces THEN Append(@, checkpoint) ELSE @,
                         !.restored = Append(@, s.pair), !.phase = "idle"]

\* A merge registers the old block it still needs before pruning plans run.
BeginMerge ==
    /\ ~s.pending /\ "old" \in s.retained
    /\ s' = [s EXCEPT !.pending = TRUE]

\* A stale merge may add a head but cannot recreate a retired index row.
CommitMerge ==
    /\ s.pending
    /\ s' = [s EXCEPT !.pending = FALSE, !.heads = @ \cup {4},
                      \* A merge adds a native head even after checkpoint installation.
                      !.nativeHeads = @ \cup {4},
                      !.row = IF ~s.retired \/ AllowResurrection THEN TRUE ELSE @,
                      \* A merge between watermark installation and reconciliation
                      \* adds a head outside that watermark's certified coverage.
                      !.uncovered = @ \/ s.watermarkInstalled]

\* Pruning removes history behind LIVE heads, excluding pending merge roots.
Prune ==
    /\ s.active > 0 /\ s.heads # {} \* A certified live cut permits pruning.
    /\ s' = [s EXCEPT !.retained =
        IF s.pending /\ ~AllowPendingPrune THEN s.retained \cap {"old"} ELSE {}]
        \* Keep the pending root's ancestry, but drop unrelated candidates.

\* Installing a watermark records its predecessor and pending epoch without
\* retiring the row. Reconciliation is a later transaction, so a merge can land
\* in between and leave an uncovered local head alive.
InstallWatermark ==
    /\ Len(s.epochs) < 2
    /\ \E predecessor \in 0..Len(s.epochs):
        /\ predecessor = Len(s.epochs) \/ AllowWrongEpochParent
        /\ s' = [s EXCEPT !.epochs = Append(@, predecessor),
                          !.watermarkInstalled = TRUE]

\* Reconciliation retires only a row whose local heads remain covered. An
\* uncovered head from the install window leaves the row in place, matching a
\* replica that already held divergent history; NoResurrection governs the
\* retirement fence once it is recorded.
ReconcileWatermark ==
    /\ s.watermarkInstalled
    /\ s' = [s EXCEPT !.watermarkInstalled = FALSE,
                      !.uncovered = FALSE,
                      !.retired = s.retired \/ ~s.uncovered,
                      !.row = IF s.retired \/ ~s.uncovered THEN FALSE ELSE @]

\* Any actor may take its next enabled step.
Next == Stage \/ FetchHeads \/ Retry \/ NewAttempt \/ Install
        \/ BeginMerge \/ CommitMerge \/ Prune \/ InstallWatermark
        \/ ReconcileWatermark
\* Stuttering permits an idle or stopped peer.
Spec == Init /\ [][Next]_vars

\* Native live heads remain in the document rather than being replaced by a cut.
NoOverwrite == s.nativeHeads \subseteq s.heads
\* Every installed successor actually links the preceding active checkpoint.
\* Historical witnesses append no activation and cannot lower the active cut.
NoSkippedCut ==
    /\ \A i \in 2..Len(s.cuts) :
        /\ s.cuts[i].parent = s.cuts[i - 1].cut
        /\ s.cuts[i].cut > s.cuts[i - 1].cut
    /\ IF Len(s.cuts) = 0 THEN s.active = 0
       ELSE s.active = s.cuts[Len(s.cuts)].cut
\* Every registered merge still has its required history available.
NoPendingPrune == s.pending => "old" \in s.retained
\* Once retired, a row cannot return through an older in-flight merge.
NoResurrection == s.retired => ~s.row
\* Each stored epoch links the immediately previous epoch, never an older one.
NoSkippedEpoch == \A i \in 1..Len(s.epochs) : s.epochs[i] = i - 1
\* Successful restores alone are capped and deduplicated within each attempt.
BoundedRetries == Len(s.restored) <= RestoreLimit
\* A successfully restored (missing, cut) pair is never restored twice per attempt.
NoRepeatedRestore == Cardinality({s.restored[i] : i \in 1..Len(s.restored)}) = Len(s.restored)
\* Every retained witness belongs to the installed active cut's certified ancestry.
NoUnrelatedWitness == s.witnesses \subseteq
    ({s.cuts[i].cut : i \in 1..Len(s.cuts)}
      \cup {s.cuts[i].parent : i \in 1..Len(s.cuts)}) \ {0}
\* A witness run deliberately refutes this: a fresh peer can start at cut 2.
FreshSuccessorAbsent == ~(
    Len(s.cuts) = 1 /\ s.cuts[1].cut = 2 /\ s.cuts[1].parent = 1)
\* A witness run refutes this too: cut 1 can add evidence without replaying state.
HistoricalWitnessAbsent == ~(
    Len(s.cuts) = 1 /\ s.cuts[1].cut = 2 /\ s.cuts[1].parent = 1
    /\ s.active = 2 /\ 1 \in s.witnesses)
====
