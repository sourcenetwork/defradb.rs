/-!
An HTTP client can supply several defaults for one name and override a different name.
Default values must never be dropped or reordered, appended to an explicit list or lost on an unrelated field.

Rust: crates/building-blocks/net/src/http/client.rs
`execute`, `default_headers`
-/
namespace HttpHeaderDefaults -- An HTTP client can supply several defaults for one name and override a different name.

abbrev Fields := Nat → List Nat                                      -- Each name maps to values in their original order.

def merged (defaults request : Fields) (name : Nat) : List Nat :=      -- Choose once per name rather than per value.
  match request name with                                               -- Only the caller's original values count as explicit.
  | [] => defaults name                                                 -- Carry the whole list when the request is silent.
  | first :: rest => first :: rest                                     -- Keep every explicitly provided value instead.

-- An absent header receives the entire configured list in order.
theorem all_values (d r : Fields) (k : Nat) (absent : r k = []) :      -- No earlier insertion can hide a later default.
    merged d r k = d k := by unfold merged; rw [absent]                 -- The empty branch selects all defaults.

-- Even a single explicit value blocks every default for the same name.
theorem override_list (d r : Fields) (k v : Nat) (vs : List Nat)        -- An override can itself be repeated.
    (set : r k = v :: vs) : merged d r k = v :: vs := by                -- Only the explicit list should appear.
  unfold merged                                                        -- Inspect the selected name.
  rw [set]                                                             -- It has a caller-supplied first value.

-- Changing the caller's values on other names cannot affect this one.
theorem independent (d a b : Fields) (k : Nat) (same : a k = b k) :     -- Other header lists may be arbitrary.
    merged d a k = merged d b k := by unfold merged; rw [same]          -- The decision reads no other key.

end HttpHeaderDefaults -- All values of an absent name survive in order; explicit lists stay separate.
