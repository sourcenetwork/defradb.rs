-- Rust: crates/entry-points/cli/src/config/mod.rs, Config::load_from_file.
-- The postgres feature decides whether a requested listener can be retained.
namespace PgListener -- Classify a normalized optional address.

def load (enabled : Bool) (address : Option String) : String × Bool := -- Retained address and warning flag.
  let requested := address.getD "" -- Missing means disabled.
  if enabled then (requested, false) else ("", requested != "") -- Do not report a listener that was not requested.

-- An enabled build keeps exactly what was configured without warning.
theorem supported (address : Option String) : load true address = (address.getD "", false) := by -- Includes a missing value.
  rfl -- The feature branch is independent of the address.

-- A nonempty address is diagnosed if this build cannot serve it.
theorem unavailable (address : String) (h : address ≠ "") : load false (some address) = ("", true) := by -- An explicit request.
  simp [load, h] -- Nonempty is precisely the warning condition.

-- The two disabled forms stay quiet in both builds.
theorem quiet (enabled : Bool) : load enabled none = ("", false) ∧ load enabled (some "") = ("", false) := by -- Default and explicit empty values agree.
  cases enabled <;> decide -- Evaluate the two possible feature sets.

end PgListener -- The native fixture checks the printed warning as well as the loader.
