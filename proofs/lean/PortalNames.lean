/-!
A client binds a named and an unnamed portal to different queries in either order.
Even the literal name POSTGRESQL_DEFAULT_NAME must never select the unnamed slot.
A description, execution or close must not read or remove the other result. A named page
must remain resumable and occupy its own place in the paging budget.

Rust: crates/database/pg-compat/src/wire/process.rs
`portal_key`, `dispatch`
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

end PortalNames -- Named and unnamed results remain independent.
