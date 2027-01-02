/-!
Two CLI users can prepare schemas for the same missing file. An ordinary
creator must never truncate an older file, trust a stale absence check,
or report success after losing the race. A user who requests replacement
must not be refused just because the path is occupied.

Rust: crates/entry-points/cli/src/commands/sdl.rs
`SdlGenerateArgs::write_output`
-/
namespace CliSdlPublish -- Two CLI users can prepare schemas for the same missing file. An ordinary

def publish (old : Option Nat) (replace : Bool) (schema : Nat) : Option Nat × Bool := -- Return the final file and whether this caller won.
  if old.isSome && !replace then (old, false) else (some schema, true) -- Creation tests the name at publication time.

-- With no previous file, the first ordinary caller installs the complete schema.
theorem first (a : Nat) : publish none false a = (some a, true) := rfl -- One exclusive creation succeeds.

-- A second creator cannot overwrite the winner, even if it also started with an absent path.
theorem second (a b : Nat) : publish (publish none false a).1 false b = (some a, false) := rfl -- The live path wins over a stale observation.

-- Explicit permission still allows the user to replace an earlier schema.
theorem replace (a b : Nat) : publish (some a) true b = (some b, true) := rfl -- This caller requested replacement.

end CliSdlPublish -- A new schema claims the output once unless replacement is explicit.
