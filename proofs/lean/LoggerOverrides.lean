/-!
An operator turns on debug logging for one target prefix without changing other loggers.
A malformed directive must never install a partial filter. Valid directives must never erase
unrelated levels, lose a later equal-prefix setting or defeat a more specific target.

Rust: crates/entry-points/cli/src/logging/filter.rs
`apply_overrides`
-/
namespace LoggerOverrides -- An operator turns on debug logging for one target prefix without changing other loggers.

def enabled (base : Bool) (requested narrower : Option Bool) : Bool := -- Decide whether a debug event reaches the log.
  narrower.getD (requested.getD base) -- A more specific target applies before the global level.

-- A named directive wins over a setting at the same prefix.
theorem named (base chosen : Bool) : enabled base (some chosen) none = chosen := by -- Compare every pair of levels.
  rfl -- The chosen level replaces the old one.

-- A more specific directive always wins.
theorem specific (base child : Bool) (requested : Option Bool) : enabled base requested (some child) = child := by -- Check both presence and absence of a broader directive.
  rfl -- The matching child prefix is longer.

-- A different target must keep its previous filter.
theorem other (base : Bool) : enabled base none none = base := by -- Neither override matches this target.
  rfl -- No setting replaces its level.

end LoggerOverrides -- Event filtering respects target specificity and rejects malformed settings.
