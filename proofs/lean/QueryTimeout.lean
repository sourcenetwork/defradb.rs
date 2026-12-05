/-!
# QueryTimeout: what a C host's timeout setting does to the node's limit

The story, in plain words. A C host sets one number, the seconds a step of a
request may run. Zero is what an all-zero struct holds, so zero must mean "the
default", and a negative number turns the limit off. The number travels in three
steps. The C options turn it into nothing set, or a duration (zero for off). The
node rounds a duration up to whole seconds. The runner stops a step after that
many seconds, and never when they are zero.

What must never happen:
* a host that set nothing gets a limit other than the default
  (`unset_keeps_default`);
* a host that turned the limit off is stopped (`negative_turns_off`);
* a host that set a limit gets another one, or none (`positive_is_the_limit`);
* a duration shorter than a second rounds to zero, which means no limit
  (`a_short_duration_still_limits`);
* rounding makes a limit shorter than asked, or a second or more longer
  (`rounding_never_shortens`, `rounding_adds_less_than_a_second`).

Durations are nanoseconds, modelled as natural numbers.

Rust anchors: `query_timeout` in `crates/entry-points/ffi/src/node/options.rs`,
`timeout_secs` in `crates/entry-points/defra-node/src/lib.rs`, `QueryRunner::deadline`
in `crates/engine/query/src/runner/turn.rs`.
-/

namespace QueryTimeout

-- Nanoseconds in a second.
def second : Nat := 1000000000

-- The seconds the node uses when nothing is set.
def defaultSecs : Nat := 30

-- The duration a C host's number sets, `none` for nothing: `query_timeout`.
def fromC (secs : Int) : Option Nat :=
  -- Zero sets nothing, a negative number a zero duration, a positive one its seconds.
  if secs = 0 then none else if secs < 0 then some 0 else some (secs.toNat * second)

-- A duration rounded up to whole seconds: `timeout_secs`.
def roundUp (nanos : Nat) : Nat :=
  -- Whole seconds, and one more for any part of a second left.
  nanos / second + (if nanos % second > 0 then 1 else 0)

-- The whole seconds the runner is given.
def runnerSecs (duration : Option Nat) : Nat :=
  -- Nothing set keeps the default; a duration is rounded up.
  match duration with
  -- Nothing set.
  | none => defaultSecs
  -- A duration.
  | some nanos => roundUp nanos

-- The limit the runner enforces, `none` for no limit: `QueryRunner::deadline`.
def deadline (secs : Nat) : Option Nat :=
  -- Zero seconds means no limit.
  if secs = 0 then none else some secs

-- The limit a C host's number ends up as.
def limit (secs : Int) : Option Nat := deadline (runnerSecs (fromC secs))

-- Promise (unset_keeps_default): a host that set nothing gets the default limit.
theorem unset_keeps_default : limit 0 = some defaultSecs := by
  -- Compute it.
  decide

-- Promise (negative_turns_off): a negative number means no limit.
theorem negative_turns_off (secs : Int) (h : secs < 0) : limit secs = none := by
  -- It is not zero,
  have hz : secs ≠ 0 := by omega
  -- so it sets a zero duration, which the runner reads as no limit.
  simp [limit, fromC, hz, h, runnerSecs, roundUp, deadline]

-- Promise (positive_is_the_limit): a positive number is the limit, in seconds.
theorem positive_is_the_limit (secs : Int) (h : 0 < secs) : limit secs = some secs.toNat := by
  -- It is neither zero nor negative,
  have hz : secs ≠ 0 := by omega
  have hn : ¬ secs < 0 := by omega
  -- and not zero as a natural number either.
  have hp : secs.toNat ≠ 0 := by omega
  -- A whole number of seconds rounds to itself.
  simp [limit, fromC, hz, hn, runnerSecs, roundUp, deadline, second, hp]

-- Promise (a_short_duration_still_limits): any duration above zero, however
-- short, rounds to at least one second, so it is never taken for "no limit".
theorem a_short_duration_still_limits (nanos : Nat) (h : 0 < nanos) :
    deadline (roundUp nanos) ≠ none := by
  -- Either there is a whole second, or a part of one is left.
  have hr : roundUp nanos ≠ 0 := by
    -- Look at the part left over.
    unfold roundUp second
    split <;> omega
  -- So the runner keeps a limit.
  simp [deadline, hr]

-- Promise (rounding_never_shortens): the limit is at least the duration asked for.
theorem rounding_never_shortens (nanos : Nat) : nanos ≤ roundUp nanos * second := by
  -- Look at the part left over.
  unfold roundUp second
  split <;> omega

-- Promise (rounding_adds_less_than_a_second): and less than a second longer.
theorem rounding_adds_less_than_a_second (nanos : Nat) :
    roundUp nanos * second < nanos + second := by
  -- Look at the part left over.
  unfold roundUp second
  split <;> omega

end QueryTimeout
