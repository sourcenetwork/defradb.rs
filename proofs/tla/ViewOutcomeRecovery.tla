---- MODULE ViewOutcomeRecovery ----
\* A request checkpoints its action batch, then tries to commit a view.
\* The commit reply and reconciliation both fail. Maintenance or restart
\* can find its batch again, but never takes a live request's lease.
\* A request may still hold an owned lease for the same action key while
\* recovery holds its unowned lease: recovery's reconcile must skip that
\* claim and leave the batch and owner keys, never acknowledge over it.
\* A public registration may not replace an owed action. Retiring the view
\* deletes the old action record and owner key in one commit, so a
\* replacement may start; recovery of the retired batch acknowledges only
\* itself and releases its claim without touching a replacement. Cleanup
\* evidence is modeled separately by ViewRetiredBatch.
\* Rust: database/action/view_outcome.rs DB::reconcile_view_actions,
\* called by view/builds.rs run_view_builds, the build AddView and RefreshViews
\* start once they have committed; database/action/view_recovery.rs batch_owns_action and
\* its drive.rs runs recovery via the existing owed::Drive; action.rs
\* retirement deletes the owner key and WriteAction::run checks it inside the
\* action start transaction. The event bus and the store cannot commit
\* together. This model proves publication precedes acknowledgment, not
\* exactly-once event delivery.
CONSTANT Guard
\* Guard names one rule to remove, or "all" to keep every rule.
VARIABLES step, lease, landed, status, live, sent, ack, announced, owner, retired
\* These are the request phase, lease, durable outcome and status, live
\* catalog, whether the event has been sent, the durable acknowledgment,
\* whether an owned request lease for this action key is live beside recovery,
\* and whether retirement removed the old action record and owner key.
\* announced survives a process change in this observer; sent does not.
vars == <<step, lease, landed, status, live, sent, ack, announced, owner, retired>>
\* Begin after the batch is durable but before materialization.
Init ==
  /\ step = "prepared" /\ lease = "request"
  /\ landed = FALSE /\ status = "in progress"
  /\ live = FALSE /\ sent = FALSE /\ ack = FALSE /\ announced = FALSE
  /\ owner = FALSE /\ retired = FALSE
\* The attempted commit may land. Landing deletes its own action status.
Attempt ==
  /\ step = "prepared" /\ step' = "uncertain"
  /\ landed' \in BOOLEAN
  /\ status' = IF landed' THEN "absent" ELSE status
  /\ UNCHANGED <<lease, live, sent, ack, announced, owner, retired>>
\* Both synchronous reconciliation paths fail; the journal survives.
Abandon ==
  /\ step \in {"prepared", "uncertain", "retired"} /\ lease = "request"
  /\ lease' = "free"
  /\ step' = IF step = "prepared" THEN "unattempted" ELSE step
  /\ UNCHANGED <<landed, status, live, sent, ack, announced, owner, retired>>
\* Recovery acquires the same lease, not a separate lock.
Take ==
  /\ Guard /= "no drain" /\ step \in {"unattempted", "uncertain"} /\ lease /= "drive"
  /\ (Guard = "lease" \/ lease = "free")
  /\ lease' = "drive"
  /\ UNCHANGED <<step, landed, status, live, sent, ack, announced, owner, retired>>
\* A new execution cannot recycle action keys while this batch is owed,
\* unless retirement removed its action record and owner key. A retired batch
\* keeps its retired path so AcknowledgeRetired can settle it. The RED
\* overwrite guard drops that retirement exception and the RED retire guard
\* lets Overwrite move a retired batch out of its retired path.
Overwrite ==
  /\ lease = "free" /\ (Guard = "overwrite" \/ ack \/ retired)
  /\ (Guard /= "retire" => step /= "retired") /\ step' = "overwritten"
  /\ UNCHANGED <<lease, landed, status, live, sent, ack, announced, owner, retired>>
\* Retirement removes the old action record and owner key in one commit so a
\* replacement can start. Retirement is an external committed mutation; it
\* does not release the live request's or recovery's in-process lease. An
\* acknowledged batch has no keys left to retire; the RED retire-ack guard
\* drops that check. The RED retire-lease guard frees a held lease.
Retire ==
  /\ step /= "done" /\ step /= "retired" /\ ~retired /\ (~ack \/ Guard = "retire ack")
  /\ step' = "retired" /\ status' = "absent" /\ retired' = TRUE
  /\ lease' = IF Guard = "retire lease" THEN "free" ELSE lease
  /\ UNCHANGED <<landed, live, sent, ack, announced, owner>>
\* In a validated transaction, only an intact record proves nonlanding.
Decide ==
  /\ step \in {"unattempted", "uncertain"} /\ lease = "drive"
  /\ (~owner \/ Guard = "owner")
  /\ step' = "decided"
  /\ status' = IF status /= "absent" \/ Guard = "outcome"
                 THEN "errored" ELSE status
  /\ UNCHANGED <<lease, landed, live, sent, ack, announced, owner, retired>>
\* Recovery reloads the cache for a landed batch. An outage can delay this.
Reload ==
  /\ step = "decided" /\ landed /\ ~live
  /\ live' = TRUE
  /\ UNCHANGED <<step, lease, landed, status, sent, ack, announced, owner, retired>>
\* Notification of success waits for the catalog; errors need only status.
Notify ==
  /\ step = "decided" /\ ~sent
  /\ (~landed \/ live \/ Guard = "reload")
  /\ sent' = TRUE /\ announced' = TRUE
  /\ UNCHANGED <<step, lease, landed, status, live, ack, owner, retired>>
\* A retired batch's missing old record needs no event; recovery acknowledges
\* only its own batch and releases its claim. A live owner is left to release
\* itself first.
AcknowledgeRetired ==
  /\ step = "retired" /\ ~ack /\ (lease /= "request" \/ Guard = "ack request")
  /\ (~owner \/ Guard = "owner")
  /\ step' = "done" /\ lease' = "free" /\ ack' = TRUE /\ announced' = TRUE
  /\ UNCHANGED <<landed, status, live, sent, owner, retired>>
\* A durable ack may retire this event only after the send.
Acknowledge ==
  /\ step = "decided"
  /\ (~owner \/ Guard = "owner")
  /\ (sent \/ Guard = "ack")
  /\ step' = "done" /\ lease' = "free" /\ ack' = TRUE
  /\ UNCHANGED <<landed, status, live, sent, announced, owner, retired>>
\* A crash before ack loses the local send memory even if a listener heard it.
\* Recovery may send that same completion again; ack still cannot precede send.
Restart ==
  /\ step = "decided" /\ lease = "drive"
  /\ step' = "uncertain" /\ lease' = "free"
  /\ sent' = FALSE /\ live' = FALSE
  /\ UNCHANGED <<landed, status, ack, announced, owner, retired>>
\* A live owned lease may appear beside recovery's unowned claim: an action key
\* carries its refresh owner, so the two claims do not exclude each other.
OwnerAppears ==
  /\ ~owner /\ lease = "drive" /\ step \in {"unattempted", "uncertain"}
  /\ owner' = TRUE
  /\ UNCHANGED <<step, lease, landed, status, live, sent, ack, announced, retired>>
\* A retired live request finishes and releases its owned lease; recovery of
\* its old batch may then acknowledge without touching a replacement.
OwnerLeaves ==
  /\ owner /\ step = "retired"
  /\ owner' = FALSE
  /\ UNCHANGED <<step, lease, landed, status, live, sent, ack, announced, retired>>
\* These are the only steps that alter the journal or its projection.
Next == Attempt \/ Abandon \/ Take \/ Overwrite \/ Retire \/ Decide \/ Reload \/ Notify \/ Acknowledge \/ AcknowledgeRetired \/ Restart \/ OwnerAppears \/ OwnerLeaves
\* Safety permits storage or the process to stop at any point.
Spec == Init /\ [][Next]_vars
\* A drain may change the lease only when the request has released it.
NoLeaseSteal == (Take => lease = "free")
INV_NoLeaseSteal == [][NoLeaseSteal]_vars
\* No action key is reused before the old batch is acknowledged, unless
\* retirement already removed its record and owner key.
INV_NoOverwrite == step = "overwritten" => (ack \/ retired)
\* An unknown reply never turns a durable success into failure.
INV_LandedNotFailed == landed => status = "absent"
\* A sent completion must point to live catalog state.
INV_VisibleBeforeEvent == (landed /\ sent) => live
\* The journal does not acknowledge an unsent event.
INV_AckAfterEvent == ack => announced
\* A live owner's overlap keeps its batch owed: it is never settled or
\* acknowledged under it. Without Guard = "owner", an overlapped claim is
\* skipped and its batch can be completed and acknowledged.
INV_LiveOwnerBatchKept == owner => (step /= "done" /\ ~ack)
\* The healthy suffix permits no further crashes, and enabled recovery work
\* including its storage and reload steps eventually runs.
\* Retirement is an external committed mutation, included here as an optional
\* healthy step so a retired batch can be observed settling; a healthy
\* recovery run keeps its batch until acknowledgment. Cleaning up the cleanup
\* evidence itself is modeled by ViewRetiredBatch.
HealthyNext == Attempt \/ Abandon \/ Take \/ Overwrite \/ Retire \/ Decide \/ Reload \/ Notify \/ Acknowledge \/ AcknowledgeRetired
HealthySpec == Init /\ [][HealthyNext]_vars
               /\ WF_vars(Abandon) /\ WF_vars(Take) /\ WF_vars(Decide)
               /\ WF_vars(Reload) /\ WF_vars(Notify) /\ WF_vars(Acknowledge)
               /\ WF_vars(AcknowledgeRetired)
\* Once the request has tried its commit, healthy maintenance must settle it.
LIVE_RecoveredWhenHealthy == (step \in {"unattempted", "uncertain"}) ~> ack
\* A retired batch that healthy maintenance has to settle is acknowledged.
LIVE_RetiredSettled == step = "retired" ~> ack
\* Retirement never releases a live request's or recovery's lease.
RetireKeepsLease == [][Retire => lease' = lease]_vars
\* Only unacknowledged batches are retired.
INV_RetiredUnacked ==
  step = "retired" => ~ack
\* Recovery never releases a live request's lease through AcknowledgeRetired.
AckRetiredOnlyReleasesOwnClaim == [][AcknowledgeRetired => lease = "drive" \/ lease' = lease]_vars
====
