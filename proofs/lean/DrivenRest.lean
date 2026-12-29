-- Rust: crates/foundation/workers/src/pool/driven.rs turn
-- Rust: crates/foundation/workers/src/worker/run.rs rest
-- Rust: crates/foundation/workers/src/worker/signal.rs notify
namespace DrivenRest

-- A caller stops driving when a round reports idle. A submission made
-- before parking cannot count on a wake, so a rejected park needs another
-- round. A finished worker has no next round to run.
def retry (worked finished parked : Bool) :=              -- outcome of the empty check
  !worked && !finished && !parked                          -- only a live refused park retries

theorem lostWake (parked : Bool) :                        -- no separate wake while running
    retry false false parked = true ↔ parked = false := by -- rejected parking cannot end the turn
  cases parked <;> decide                                 -- both results of the final check

theorem finishedStops (worked parked : Bool) :             -- shutdown ends the driver
    retry worked true parked = false := by                 -- even if parking fails
  simp [retry]                                            -- a finished worker never retries

theorem busyYields (finished parked : Bool) :              -- keep the caller's round budget
    retry true finished parked = false := by               -- do not drain a busy pool in one call
  simp [retry]                                            -- report the real progress

end DrivenRest
