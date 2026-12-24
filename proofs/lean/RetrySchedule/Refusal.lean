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

The retry pass is another matter. A replay the gate refused returns success to
the pass, and the pass counts every success as progress. A pass that made
progress and also had a replay fail restarts the peer at the first rung
(`Restart`); a pass that only failed climbs one rung. So a pass with one
refusal and one failure restarts the clock though nothing was delivered. That
is the code as it is; `refused_pass_restarts` states it, and
`MC_RetrySchedule_Red_RefusalIsProgress` shows it against the promise that
only a delivery lowers the rung.

What is promised:
* completing a marker with no acknowledged heads while others are left keeps
  the clock (`refusal_keeps_clock`);
* completing the last marker deletes the clock, acknowledged or not
  (`last_completion_deletes`);
* completing with acknowledged heads is a delivery (`ack_restarts`);
* a pass that only failed climbs one rung (`failed_pass_climbs`).

What the code does, stated so that it cannot change unseen:
* a pass whose only success was a refusal, and which had a failure, ends on the
  first rung at most (`refused_pass_restarts`).

Rust anchors, one file per line:
* `crates/engine/storage/src/stores/peerstore.rs`: `PeerstoreRetryAttempt::CompleteMarker`, `Restart`, `complete_retry_scope`;
* `crates/surfaces/p2p-adapter/src/retry.rs`: `run_retry_pass`, whose locals progressed and failed decide the end;
* `crates/database/db/src/merge/push_docs.rs`: `retry_doc`, where a refusal completes the scope with no heads and returns success;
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

-- The end of one retry pass (`run_retry_pass`). `progressed`: some replay
-- returned success, landed or refused; `failed`: some replay failed.
def passEnd (progressed failed : Bool) (now delay : Nat) (c : Clock) : Clock :=
  -- A failure after progress: a fresh first-rung clock (`Restart`).
  if failed && progressed then restartAfterDelivery now delay c
  -- A failure and nothing else: one rung up (`Reschedule`).
  else if failed then bump now delay c
  -- No failure: the pass leaves the clock.
  else c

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

-- What the code does: a pass whose only success was a refused replay, and
-- which had a failure, counts the refusal as progress and restarts the clock,
-- though the peer took no delivery.
theorem refused_pass_restarts (now delay : Nat) (c : Clock) :
    (passEnd true true now delay c).rung ≤ 1 := by
  -- The first branch is the delivery restart, bounded by `restart_rung_le_one`.
  exact restart_rung_le_one now delay c

end RetrySchedule
