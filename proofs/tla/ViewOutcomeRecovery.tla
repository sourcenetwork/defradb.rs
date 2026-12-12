---- MODULE ViewOutcomeRecovery ----
\* A request checkpoints its action batch, then tries to commit a view.
\* The commit reply and reconciliation both fail. Maintenance or restart
\* can find its batch again, but never takes a live request's lease.
\* Rust: database/action/view_outcome.rs DB::reconcile_view_actions,
\* called by txn/registry/views.rs add_view_collections and view/ops.rs
\* refresh_views_as; database/action/view_recovery.rs checkpoints the batch
\* and its drive.rs runs recovery via the existing owed::Drive.
\* The event bus and the store cannot commit together. This model proves
\* publication precedes acknowledgment, not exactly-once event delivery.
CONSTANT Guard
\* Guard names one rule to remove, or "all" to keep every rule.
VARIABLES step, lease, landed, status, live, sent, ack, announced
\* These are the request phase, lease, durable outcome and status, live
\* catalog, whether the event has been sent, and the durable acknowledgment.
\* announced survives a process change in this observer; sent does not.
vars == <<step, lease, landed, status, live, sent, ack, announced>>
\* Begin after the batch is durable but before materialization.
Init ==
  /\ step = "prepared" /\ lease = "request"
  /\ landed = FALSE /\ status = "in progress"
  /\ live = FALSE /\ sent = FALSE /\ ack = FALSE /\ announced = FALSE
\* The attempted commit may land. Landing deletes its own action status.
Attempt ==
  /\ step = "prepared" /\ step' = "uncertain"
  /\ landed' \in BOOLEAN
  /\ status' = IF landed' THEN "absent" ELSE status
  /\ UNCHANGED <<lease, live, sent, ack, announced>>
\* Both synchronous reconciliation paths fail; the journal survives.
Abandon ==
  /\ step \in {"prepared", "uncertain"} /\ lease = "request"
  /\ lease' = "free"
  /\ step' = IF step = "prepared" THEN "unattempted" ELSE step
  /\ UNCHANGED <<landed, status, live, sent, ack, announced>>
\* Recovery acquires the same lease, not a separate lock.
Take ==
  /\ Guard /= "no drain" /\ step \in {"unattempted", "uncertain"} /\ lease /= "drive"
  /\ (Guard = "lease" \/ lease = "free")
  /\ lease' = "drive"
  /\ UNCHANGED <<step, landed, status, live, sent, ack, announced>>
\* A new execution cannot recycle action keys while this batch is owed.
Overwrite ==
  /\ lease = "free" /\ (Guard = "overwrite" \/ ack)
  /\ step' = "overwritten"
  /\ UNCHANGED <<lease, landed, status, live, sent, ack, announced>>
\* In a validated transaction, only an intact record proves nonlanding.
Decide ==
  /\ step \in {"unattempted", "uncertain"} /\ lease = "drive"
  /\ step' = "decided"
  /\ status' = IF status /= "absent" \/ Guard = "outcome"
                 THEN "errored" ELSE status
  /\ UNCHANGED <<lease, landed, live, sent, ack, announced>>
\* Recovery reloads the cache for a landed batch. An outage can delay this.
Reload ==
  /\ step = "decided" /\ landed /\ ~live
  /\ live' = TRUE
  /\ UNCHANGED <<step, lease, landed, status, sent, ack, announced>>
\* Notification of success waits for the catalog; errors need only status.
Notify ==
  /\ step = "decided" /\ ~sent
  /\ (~landed \/ live \/ Guard = "reload")
  /\ sent' = TRUE /\ announced' = TRUE
  /\ UNCHANGED <<step, lease, landed, status, live, ack>>
\* A durable ack may retire this event only after the send.
Acknowledge ==
  /\ step = "decided" /\ (sent \/ Guard = "ack")
  /\ step' = "done" /\ lease' = "free" /\ ack' = TRUE
  /\ UNCHANGED <<landed, status, live, sent, announced>>
\* A crash before ack loses the local send memory even if a listener heard it.
\* Recovery may send that same completion again; ack still cannot precede send.
Restart ==
  /\ step = "decided" /\ lease = "drive"
  /\ step' = "uncertain" /\ lease' = "free"
  /\ sent' = FALSE /\ live' = FALSE
  /\ UNCHANGED <<landed, status, ack, announced>>
\* These are the only steps that alter the journal or its projection.
Next == Attempt \/ Abandon \/ Take \/ Overwrite \/ Decide \/ Reload \/ Notify \/ Acknowledge \/ Restart
\* Safety permits storage or the process to stop at any point.
Spec == Init /\ [][Next]_vars
\* A drain may change the lease only when the request has released it.
NoLeaseSteal == (Take => lease = "free")
INV_NoLeaseSteal == [][NoLeaseSteal]_vars
\* No action key is reused before the old batch is acknowledged.
INV_NoOverwrite == step = "overwritten" => ack
\* An unknown reply never turns a durable success into failure.
INV_LandedNotFailed == landed => status = "absent"
\* A sent completion must point to live catalog state.
INV_VisibleBeforeEvent == (landed /\ sent) => live
\* The journal does not acknowledge an unsent event.
INV_AckAfterEvent == ack => announced
\* The healthy suffix permits no further crashes, and enabled recovery work
\* including its storage and reload steps eventually runs.
HealthyNext == Attempt \/ Abandon \/ Take \/ Overwrite \/ Decide \/ Reload \/ Notify \/ Acknowledge
HealthySpec == Init /\ [][HealthyNext]_vars
               /\ WF_vars(Abandon) /\ WF_vars(Take) /\ WF_vars(Decide)
               /\ WF_vars(Reload) /\ WF_vars(Notify) /\ WF_vars(Acknowledge)
\* Once the request has tried its commit, healthy maintenance must settle it.
LIVE_RecoveredWhenHealthy == (step \in {"unattempted", "uncertain"}) ~> ack
====
