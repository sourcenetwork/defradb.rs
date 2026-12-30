-- Rust: crates/foundation/workers/src/clock.rs, EnvClock::new and now_micros.
-- Each observation updates the retained high-water mark, not the wall clock.
namespace EnvReading -- Times are nonnegative ticks.

def read (last : Nat) : Option Nat → Nat -- The adapter starts at the first present reading.
  | none => last -- An unavailable clock supplies no evidence of elapsed time.
  | some tick => max last tick -- Publish the greatest observation.

-- No read moves time backwards, including the first read after construction.
theorem monotone (last : Nat) (sample : Option Nat) : last ≤ read last sample := by -- Cover both source states.
  cases sample with -- Split missing from present readings.
  | none => exact Nat.le_refl last -- The retained tick is unchanged.
  | some tick => exact Nat.le_max_left last tick -- The maximum includes the retained tick.

-- A missing or stale sample must not make a pending timer ready.
theorem pending (last due : Nat) (sample : Option Nat) (h : last < due) -- The deadline has not passed.
    (early : ∀ n, sample = some n → n < due) : read last sample < due := by -- No new sample reaches it.
  cases sample with -- Absence and two small ticks both leave time below the deadline.
  | none => exact h -- No tick was supplied.
  | some tick => -- Both candidates precede the deadline.
    have before := early tick rfl -- Apply the bound to the concrete observation.
    change max last tick < due -- Expose the comparison between ticks.
    omega -- Whichever tick is larger still comes first.

-- Restoration above the high-water mark is visible immediately.
theorem resume (last tick : Nat) (h : last ≤ tick) : read last (some tick) = tick := by -- A normal advance.
  exact Nat.max_eq_right h -- A forward reading wins the comparison.

end EnvReading -- The real timer test also checks constructor rejection.
