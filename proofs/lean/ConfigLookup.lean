-- Rust: cli/src/config/mod.rs. Absence is the single lookup outcome that
-- selects defaults and permits a first-run write.
namespace ConfigLookup -- Preserve the selected path and cause on a failure.

inductive Lookup where -- Separate absence from all other filesystem errors.
  | absent
  | present (contents : String)
  | failed (path cause : String)

def load : Lookup → Except (String × String) (Option String)
  | .absent => .ok none -- Read-only defaults.
  | .present text => .ok (some text) -- Parse the contents, even if empty.
  | .failed path cause => .error (path, cause) -- No defaults on failure.

def mayCreate (result : Lookup) : Bool :=
  match load result with
  | .ok none => true -- The path was absent.
  | _ => false -- Neither an existing file nor a lookup error permits a write.

theorem onlyAbsent (r : Lookup) : mayCreate r = true ↔ r = .absent := by
  cases r <;> simp [mayCreate, load] -- Exhaust the three lookup outcomes.

theorem existing (text : String) : load (.present text) = .ok (some text) := rfl

theorem retains (path cause : String) : load (.failed path cause) = .error (path, cause) := rfl

end ConfigLookup -- Parsing and flag precedence follow a successful lookup.
