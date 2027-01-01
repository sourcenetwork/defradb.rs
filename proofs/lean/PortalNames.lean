/-!
A client binds a named and an unnamed portal to different queries in either order.
Even the literal name POSTGRESQL_DEFAULT_NAME must never select the unnamed slot.
A description, execution or close must not read or remove the other result. A named page
must remain resumable and occupy its own place in the paging budget.
A missing portal must be reported under the name the client actually sent.

Rust: crates/database/pg-compat/src/wire/process.rs
`portal_key`, `dispatch`, `run`
-/
namespace PortalNames -- A client binds a named and an unnamed portal to different queries in either order.

def key (literal : String) : Option String → String -- A missing name means the unnamed slot.
  | none => literal -- The library uses this spelling for its unnamed portal.
  | some name => if name = literal then "" else name -- Empty text is not a possible named wire input.

-- A nonempty named input never resolves to the library’s unnamed key.
theorem separate (literal name : String) (h : literal ≠ "") : -- The internal marker is nonempty.
    key literal (some name) ≠ key literal none := by -- Compare the two possible spellings.
  simp only [key] -- Reduce the two option constructors before comparing keys.
  split -- Only the literal spelling needs translation.
  · exact Ne.symm h -- The empty internal name is different from the marker.
  · assumption -- An ordinary name already differs from it.

-- The encoding never merges two different named wire inputs.
theorem unique (literal a b : String) (ha : a ≠ "") (hb : b ≠ "") -- The wire decodes an empty name as none.
    (same : key literal (some a) = key literal (some b)) : a = b := by -- Equal keys must identify the same client name.
  simp only [key] at same -- Compare only the two named translations.
  split at same <;> split at same <;> simp_all -- A lone marker cannot equal an ordinary name.

def reported (literal stored : String) : String := -- Decode a missing portal's internal key for the client.
  if stored = "" then literal else if stored = literal then "" else stored -- Undo both special spellings, leaving ordinary names alone.

-- An empty wire name decodes to none. Every other name is a named portal.
theorem diagnostic (literal wire : String) (h : literal ≠ "") : -- The library's marker cannot itself be empty.
    reported literal (key literal (if wire = "" then none else some wire)) = wire := by -- Round-trip the wire name exactly.
  by_cases empty : wire = "" -- The unnamed portal uses the library marker.
  · simp [reported, key, empty, h] -- Convert that marker back to the empty client spelling.
  by_cases marker : wire = literal -- Only the literal spelling is escaped on input.
  · simp [reported, key, marker, h] -- Convert its escaped key back to the literal.
  · simp [reported, key, empty, marker] -- Other names pass through in both directions.

end PortalNames -- Named and unnamed results remain independent.
