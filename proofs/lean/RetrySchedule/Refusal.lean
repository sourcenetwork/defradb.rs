import RetrySchedule.Delivery

/-!
# RetrySchedule.Refusal: what a share refusal does to the peer's retry clock

The story, in plain words. Every document here is under a policy, and the
replicator peer may hold no `share` on some of them in this node's log. When
the node is about to send such a document, live or from the retry sweep, it
sends nothing and completes the document's marker with no acknowledged heads.
Completing a marker is one step of the peerstore (`CompleteMarker`): with
acknowledged heads it is a delivery and restarts the clock; with none it only
removes the marker, and the clock is kept, or deleted with the last marker.
So a refusal on its own never moves the clock.

The retry pass counts each replay. A replay that landed is progress; one that
failed is a failure; one the gate refused is neither (`retry_doc` answers
`RetryOutcome::NotShared`, and `run_retry_pass` neither sets `progressed` nor
`failed` for it). A pass that made progress and also had a replay fail
restarts the peer at the first rung (`Restart`); a pass that only failed
climbs one rung. So a refusal changes nothing about how a pass ends, and a
pass with refusals and failures and nothing landed climbs a rung. Before the
fix a refusal counted as progress, and such a pass restarted the clock though
nothing was delivered; `MC_RetrySchedule_Red_RefusalIsProgress` plants that
old code in TLA+.

What is promised:
* completing a marker with no acknowledged heads while others are left keeps
  the clock (`refusal_keeps_clock`);
* completing the last marker deletes the clock, acknowledged or not
  (`last_completion_deletes`);
* completing with acknowledged heads is a delivery (`ack_restarts`);
* a pass that only failed climbs one rung (`failed_pass_climbs`);
* a refused replay, wherever it falls in a pass, changes nothing about how
  the pass ends (`refusal_is_neutral`);
* a pass with a failure, in which nothing landed, climbs one rung however
  many replays were refused (`refused_pass_climbs`).

Rust anchors, one file per line:
* `crates/engine/storage/src/stores/peerstore.rs`: `PeerstoreRetryAttempt::CompleteMarker`, `Restart`, `complete_retry_scope`;
* `crates/surfaces/p2p-adapter/src/retry.rs`: `run_retry_pass`, whose locals progressed and failed decide the end, and `Replayed`, the outcome of one replay;
* `crates/database/db/src/merge/push_docs.rs`: `retry_doc`, where a refusal completes the scope with no heads and returns `RetryOutcome::NotShared`;
* `crates/database/p2p/src/sync/coordinator/push_worker.rs`: `report_not_shared`, a live refusal the recorder completes with no heads.
-/

namespace RetrySchedule

-- `CompleteMarker`'s effect on the clock. `acked`: the completion names
-- acknowledged heads; `left`: other markers of the peer remain. `none` is a
-- deleted clock.
def complete (acked left : Bool) (now delay : Nat) (c : Clock) : Option Clock :=
  -- No marker left: the clock is deleted.
  if !left then none
  -- A delivery: back to the first rung, never later.
  else if acked then some (restartAfterDelivery now delay c)
  -- Neither: the clock is kept.
  else some c

-- What one replay of a pass did (`Replayed` in `run_retry_pass`, or an error).
inductive Replay where
  -- It landed: its marker's work is done (`Replayed::Done`).
  | landed
  -- The share gate refused it (`Replayed::NotShared`).
  | refused
  -- It failed (`Ok(Err(_))`, or a timeout).
  | failed

-- Whether a replay is progress: only one that landed.
def Replay.isProgress : Replay → Bool
  -- A landed replay sets `progressed`.
  | .landed => true
  -- A refusal does not, and neither does a failure.
  | _ => false

-- Whether a replay is a failure: only one that failed.
def Replay.isFailure : Replay → Bool
  -- A failed replay sets `failed`.
  | .failed => true
  -- A landed or refused one does not.
  | _ => false

-- The end of one retry pass (`run_retry_pass`) from its two flags.
-- `progressed`: some replay landed; `failed`: some replay failed.
def passEnd (progressed failed : Bool) (now delay : Nat) (c : Clock) : Clock :=
  -- A failure after progress: a fresh first-rung clock (`Restart`).
  if failed && progressed then restartAfterDelivery now delay c
  -- A failure and nothing else: one rung up (`Reschedule`).
  else if failed then bump now delay c
  -- No failure: the pass leaves the clock.
  else c

-- The end of a pass from the replays it made, in order.
def passOf (rs : List Replay) (now delay : Nat) (c : Clock) : Clock :=
  -- The two flags are "any replay was progress" and "any replay failed".
  passEnd (rs.any Replay.isProgress) (rs.any Replay.isFailure) now delay c

-- Promise: a refusal that leaves other markers leaves the clock as it was.
theorem refusal_keeps_clock (now delay : Nat) (c : Clock) :
    complete false true now delay c = some c := by
  -- Not the last, not acknowledged: the third branch.
  rfl

-- Promise: the last completion deletes the clock, whatever it acknowledged.
theorem last_completion_deletes (acked : Bool) (now delay : Nat) (c : Clock) :
    complete acked false now delay c = none := by
  -- The first branch, for either value of `acked`.
  cases acked <;> rfl

-- Promise: an acknowledged completion that leaves markers is a delivery, so
-- the clock ends on the first rung at most.
theorem ack_restarts (now delay : Nat) (c : Clock) :
    ∃ c', complete true true now delay c = some c' ∧ c'.rung ≤ 1 := by
  -- The delivery's clock, which `restart_rung_le_one` bounds.
  exact ⟨_, rfl, restart_rung_le_one now delay c⟩

-- Promise: a pass with a failure and no success climbs one rung.
theorem failed_pass_climbs (now delay : Nat) (c : Clock) :
    (passEnd false true now delay c).rung = c.rung + 1 := by
  -- The second branch is `bump`.
  rfl

-- Promise: a refused replay, anywhere in a pass, changes nothing about how
-- the pass ends.
theorem refusal_is_neutral (before after : List Replay) (now delay : Nat) (c : Clock) :
    passOf (before ++ Replay.refused :: after) now delay c
      = passOf (before ++ after) now delay c := by
  -- A refusal is neither progress nor failure, so both flags are unchanged.
  simp [passOf, List.any_append, Replay.isProgress, Replay.isFailure]

-- Promise: a pass that failed somewhere and landed nothing climbs one rung,
-- whatever it refused.
theorem refused_pass_climbs (rs : List Replay) (now delay : Nat) (c : Clock)
    (failed : rs.any Replay.isFailure = true)
    (nothingLanded : rs.any Replay.isProgress = false) :
    (passOf rs now delay c).rung = c.rung + 1 := by
  -- The flags are "failed, no progress": the second branch, which is `bump`.
  simp [passOf, passEnd, failed, nothingLanded, bump]

-- Promise, the case the old code got wrong: one refusal and one failure
-- climb one rung.
theorem refusal_and_failure_climb (now delay : Nat) (c : Clock) :
    (passOf [Replay.refused, Replay.failed] now delay c).rung = c.rung + 1 :=
  -- An instance of `refused_pass_climbs`.
  refused_pass_climbs _ now delay c rfl rfl

end RetrySchedule
