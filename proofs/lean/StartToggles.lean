-- Rust: crates/entry-points/cli/src/commands/start/mod.rs, StartArgs,
-- and crates/entry-points/cli/src/cli.rs, bool_value_parser. Shell spellings
-- of a boolean resolve to the same override before configuration is applied.
namespace StartToggles -- Separate the token class from the resulting override.

inductive Flag where -- Command-line syntax after the shared parser classifies a token.
  | absent -- No flag.
  | bare -- A flag without an equals sign or value.
  | value (b : Bool) -- An explicit shell boolean after equals.
  | bad -- Unknown or separated value.

def resolve : Flag → Option Bool → Option (Option Bool) -- Outer none is a usage error.
  | .absent, env => some env -- Only an absent flag consults the environment.
  | .bare, _ => some (some true) -- A bare flag enables the option.
  | .value b, _ => some (some b) -- Explicit false must not disappear.
  | .bad, _ => none -- Do not accept an invalid spelling.

-- With no flag the environment or its absence is preserved.
theorem omitted (env : Option Bool) : resolve .absent env = some env := rfl -- Unset differs from false.

-- Both explicit boolean values override any environmental setting.
theorem explicitValue (env : Option Bool) (b : Bool) : resolve (.value b) env = some (some b) := rfl -- Preserve false too.

-- A bare flag enables the setting, whereas a malformed value is a usage error.
theorem flagSyntax (env : Option Bool) : resolve .bare env = some (some true) ∧ resolve .bad env = none := by -- Distinguish the two syntax classes.
  exact ⟨rfl, rfl⟩ -- Neither depends on configuration.

end StartToggles -- Testo checks the actual vocabulary and environment isolation.
