--! An operator configures a block-sync timeout, and the fetch turns it into a
--! deadline on a clock that can only hold so much time.
--! An ordinary timeout lands exactly where it should, however long it is.
--! Only a timeout the clock cannot represent at all takes the fallback: it
--! lands thirty years out, a deadline no fetch reaches, and nothing panics.
--!
--! Rust owner: crates/database/p2p/src/sync/coordinator/dag_fetcher.rs
--! deadline_after; crates/surfaces/p2p-adapter/src/transport_version_syncer.rs
--! block_wait_deadline.
namespace Deadline

-- How far the fallback places a deadline from now, a `Duration` of thirty
-- years. The code only uses it when adding the wait to the clock is refused,
-- so it is a modelling constant, not a cap on ordinary waits.
def clockSpan : Nat := 86_400 * 365 * 30

-- The furthest ahead the clock can place a deadline from now, in seconds. Every
-- runtime's own range is far past `clockSpan`; a century stands in for that
-- range because no promise below depends on its exact value.
def clockRange : Nat := 86_400 * 365 * 100

-- The most a configured timeout may be: the CLI reads a `u64` of seconds.
def maxConfigured : Nat := 18_446_744_073_709_551_615

-- The wait a block gets: the timeout plus the completion grace, saturating at
-- the largest configured value instead of wrapping (Rust's `saturating_add`).
def waitFor (timeout grace : Nat) : Nat := min (timeout + grace) maxConfigured

-- The deadline the code places, in seconds from now: the wait itself whenever
-- the clock holds it, else the thirty-year fallback. `now.checked_add(wait)`
-- succeeds exactly in the first case.
def place (wait : Nat) : Nat := if wait ≤ clockRange then wait else clockSpan

-- The clock holds the fallback, or placing it would itself be past the range.
theorem clock_holds_the_fallback : clockSpan ≤ clockRange := by
  unfold clockSpan clockRange
  omega

-- Promise: a wait the clock holds is placed exactly where it was asked for,
-- however long it is; the fallback never shortens it.
theorem ordinary_wait_is_exact (wait : Nat) (fits : wait ≤ clockRange) : place wait = wait := by
  unfold place
  exact if_pos fits

-- Promise: a wait past the clock's range lands on the thirty-year fallback,
-- so the fetch waits rather than panicking.
theorem unrepresentable_wait_lands_at_the_edge (wait : Nat) (past : clockRange < wait) :
    place wait = clockSpan := by
  unfold place
  exact if_neg (Nat.not_le.mpr past)

-- Promise: a placed deadline never lies past what the clock holds, which is
-- why the addition cannot panic.
theorem place_within_clock (wait : Nat) : place wait ≤ clockRange := by
  unfold place
  by_cases fits : wait ≤ clockRange
  · exact if_pos fits ▸ fits
  · exact if_neg fits ▸ clock_holds_the_fallback

-- Promise: the grace never shortens the wait it is added to, so a completion
-- that arrives inside the timeout always keeps its landing window.
theorem grace_never_shortens (timeout grace : Nat) (configured : timeout ≤ maxConfigured) :
    timeout ≤ waitFor timeout grace := by
  unfold waitFor
  exact Nat.le_min.mpr ⟨Nat.le_add_right _ _, configured⟩

-- Promise: the widest timeout an operator can set still places a deadline no
-- fetch reaches.
theorem maximum_timeout_is_bounded : place (waitFor maxConfigured 5) ≤ clockRange :=
  place_within_clock _

-- Promise: the widest timeout an operator can set still keeps its grace.
theorem maximum_timeout_keeps_its_grace : maxConfigured ≤ waitFor maxConfigured 5 :=
  grace_never_shortens _ _ (Nat.le_refl _)

-- FetchWindow::deadline starts the provider wait at handoff, keeping the
-- previous absolute quantum for an attempt that already delivered a block.
def responseEnd (handoff wait : Nat) (quantum : Option Nat) : Nat :=
  match quantum with
  | none => handoff + place wait -- All of the response window is available.
  | some stop => min stop (handoff + place wait) -- The original stop still binds.

-- A response inside an ordinary window survives any preparation time.
theorem firstAnswerFits (handoff wait elapsed : Nat) (fits : wait ≤ clockRange)
    (onTime : elapsed ≤ wait) : handoff + elapsed ≤ responseEnd handoff wait none := by
  -- Remove the clock fallback, then shift both sides by the same start time.
  simp [responseEnd, ordinary_wait_is_exact wait fits, onTime]

-- No handoff or timeout can move the stop of a productive attempt later.
theorem quantumPreserved (handoff wait stop : Nat) :
    responseEnd handoff wait (some stop) ≤ stop := by
  exact Nat.min_le_left _ _ -- The first minimum operand is the absolute stop.

end Deadline
