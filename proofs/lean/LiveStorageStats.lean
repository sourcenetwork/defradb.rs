/-!
An operator can see byte counts and can ask to count field history. Both
commands use the same report. Changing the option fills in the history
columns while leaving the byte counts alone. The live CLI reads the same
boolean from its flag that the HTTP route reads from the query string.

The theorems apply to the definitions below. The model takes byte totals
as inputs and defines its own parser. The storage stats scenarios exercise
the real scan, CLI and HTTP parser.

Rust owners: crates/database/db/src/database/storage_stats.rs FieldStats, collect;
crates/surfaces/http/src/handlers/storage_stats.rs get;
crates/entry-points/cli/src/commands/client/storage.rs execute.
-/
namespace LiveStorageStats

-- A field's logical key count, key bytes and value bytes.
structure Counts where
  keys : Nat
  keyBytes : Nat
  valueBytes : Nat

-- The three history counts the report can show for a field.
structure History where
  documents : Nat
  versions : Nat
  maximum : Nat

-- A field always shows byte counts and may also show its history.
structure Field where
  blocks : Counts
  history : Option History

-- Keep the same aggregates for either choice of history detail.
def field (blocks : Counts) (history : History) (versions : Bool) : Field :=
  ⟨blocks, if versions then some history else none⟩

-- The default leaves history absent, and the explicit option includes it.
theorem history_opt_in (blocks : Counts) (history : History) :
    (field blocks history false).history = none ∧
    (field blocks history true).history = some history := by
  -- Substituting each choice reduces the optional history directly.
  exact ⟨rfl, rfl⟩

-- Switching on history preserves the exact same byte counts.
theorem same_counts (blocks : Counts) (history : History) :
    (field blocks history false).blocks = (field blocks history true).blocks := by
  -- The first field is the supplied count in both reports.
  rfl

-- The wire accepts an omitted value or one of the two boolean spellings.
def query (value : Option String) : Option Bool :=
  match value with
  | none => some false
  | some value => if value = "true" then some true else
                  if value = "false" then some false else none

-- The HTTP default agrees with leaving off the CLI flag.
theorem default_off : query none = some false := by
  -- No query value selects false.
  rfl

-- Either explicit CLI flag state survives the trip to the HTTP handler.
theorem cli_round_trip (versions : Bool) :
    query (some (if versions then "true" else "false")) = some versions := by
  -- Each boolean has one spelling, which the handler reads back.
  cases versions <;> decide

end LiveStorageStats
