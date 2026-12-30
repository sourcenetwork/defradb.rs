/-!
A user can inherit a retry schedule from a YAML mapping or override it
with an explicit list. Loading must never discard an inherited setting,
let a later merge replace an explicit key, or accept a scalar merge source.

Rust: crates/entry-points/cli/src/config/yaml_value/mod.rs
`yaml_options`, `parse_yaml_value`
-/
namespace CliYamlMerge -- A user can inherit a retry schedule from a YAML mapping or override it

def lookupSetting (valid : Bool) (inherited explicit : Option (List Nat)) : Option (List Nat) := -- A failed parse has no configuration.
  if valid then some ((explicit.or inherited).getD [30,60,120,240,480,960,1920]) else none -- Only missing keys fall back to defaults.

-- An inherited schedule must reach the loader just like the same direct setting.
theorem inherited (xs : List Nat) : -- The schedule can contain any intervals.
    lookupSetting true (some xs) none = lookupSetting true none (some xs) := rfl -- The layout converter sees the same list.

-- A direct setting overrides an inherited list, not the other way round.
theorem direct (xs ys : List Nat) : -- Keep the lists separate, not concatenated.
    lookupSetting true (some xs) (some ys) = some ys := rfl -- The direct list wins in either order.

-- A non-mapping operand is an error rather than a missing key.
theorem invalid (x y : Option (List Nat)) : lookupSetting false x y = none := rfl -- No settings escape the failed parse.

end CliYamlMerge -- Resolve YAML inheritance before migrating configuration keys.
