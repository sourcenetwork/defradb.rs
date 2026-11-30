/- A client reads a commit answer as one of three values.
   The wire spelling preserves which promise the database made.
   CommitOutcome::as_str in crates/engine/query/src/error.rs supplies these
   names to the HTTP response. -/

-- These are the three possible answers.
inductive CommitOutcome where
  | committed -- The write is durable and visible.
  | notCommitted -- This attempt left no effect.
  | unknown -- The client needs more evidence.

-- Use the same spellings as the HTTP commit outcome header.
def CommitOutcome.encode : CommitOutcome → String
  | .committed => "committed" -- Acknowledged.
  | .notCommitted => "not_committed" -- Refused.
  | .unknown => "unknown" -- Indeterminate.

-- Read the header, rejecting other spellings.
def CommitOutcome.decode (value : String) : Option CommitOutcome :=
  if value == "committed" then some .committed -- Recognize acknowledgement.
  else if value == "not_committed" then some .notCommitted -- Recognize refusal.
  else if value == "unknown" then some .unknown -- Recognize uncertainty.
  else none -- An unfamiliar value conveys no promise.

-- Every encoded answer decodes to the same answer.
theorem commit_outcome_round_trip (outcome : CommitOutcome) :
    CommitOutcome.decode outcome.encode = some outcome := by
  cases outcome <;> rfl -- Check each of the three spellings.

-- Print the actual wire names so the Rust conformance test can compare them.
def main : IO Unit :=
  IO.println (String.intercalate " " (List.map CommitOutcome.encode
    [.committed, .notCommitted, .unknown])) -- Emit the names in a fixed order.
