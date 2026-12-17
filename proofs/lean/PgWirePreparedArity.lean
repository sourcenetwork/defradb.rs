-- Parse takes the larger of two counts. Neither count may be lost when
-- Describe sends that number over the wire. After an exact Bind every real
-- placeholder has a value, and text the lexer skipped must stay unchanged.
-- crates/database/pg-compat/src/bridge/params.rs: parameter_spans classifies
-- occurrences, parameter_number checks positions, count_params computes the
-- highest one, and substitute_params uses the same spans to look up values.
-- crates/database/pg-compat/src/handler/protocol.rs: DefraQueryParser::parse_sql
-- takes the maximum and DefraQueryHandler::on_bind requires that many values.
-- We assume the lexer's classification, not a particular SQL grammar.
namespace PgWirePreparedArity

-- The larger count survives a two-byte round trip exactly when both inputs fit.
theorem resolvedCount_roundTrips_iff (declared highest : Nat) :
    -- Start with the count Describe sends, then read it back.
    (UInt16.ofNat (max declared highest)).toNat = max declared highest ↔
      -- The client and SQL counts may each be zero but cannot exceed 65535.
      declared ≤ 65535 ∧ highest ≤ 65535 := by
  -- Writing and reading a wire count keeps only the remainder.
  rw [UInt16.toNat_ofNat]
  -- Two bytes allow 65536 distinct counts.
  change max declared highest % 65536 = max declared highest ↔ _
  -- First relate an unchanged remainder to the size of the larger count.
  have fits : max declared highest % 65536 = max declared highest ↔
      -- The first number that cannot fit is 65536.
      max declared highest < 65536 := by
    -- Prove the two directions separately.
    constructor
    -- Suppose the remainder is the original number.
    · intro h
      -- Any remainder is smaller than its positive divisor.
      have remainder := Nat.mod_lt (max declared highest) (by decide : 0 < 65536)
      -- Replace the remainder with the original number to obtain its bound.
      rwa [h] at remainder
    -- Conversely, a number below the divisor is already its own remainder.
    · exact Nat.mod_eq_of_lt
  -- A bound on the larger count is a bound on each input.
  rw [fits, Nat.max_lt]
  -- Below 65536 means at most 65535 for whole numbers.
  omega

-- Substitution needs a real placeholder and an available one-based slot.
def replaces (parameter : Bool) (position supplied : Nat) : Prop :=
  -- A lookalike is never a candidate, even if its number is in range.
  parameter = true ∧ 0 < position ∧ position ≤ supplied

-- After an exact Bind, Execute replaces an occurrence exactly when Parse counted it.
theorem replaces_iff_parameter (parameter : Bool) (position declared highest supplied : Nat)
    -- Parse checked each actual position and included it in the maximum.
    (checked : parameter = true → 0 < position ∧ position ≤ highest)
    -- Bind supplied the full count, including any extra declared slots.
    (bound : supplied = max declared highest) :
    -- No other occurrence is changed.
    replaces parameter position supplied ↔ parameter = true := by
  -- Show that replacement and classification each imply the other.
  constructor
  -- Every replacement passed the lexer's test.
  · exact fun replaced => replaced.1
  -- Conversely, consider a real placeholder.
  · intro real
    -- Its position is positive and no greater than the highest one.
    obtain ⟨positive, within⟩ := checked real
    -- Use the exact Bind count for the last comparison.
    rw [bound]
    -- The larger count covers the highest position and hence this one too.
    exact ⟨real, positive, Nat.le_trans within (Nat.le_max_right declared highest)⟩

end PgWirePreparedArity -- Both promises concern the same prepared statement.
