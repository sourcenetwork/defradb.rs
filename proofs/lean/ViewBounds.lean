/-!
A reader can scan from a lower bound or up to an upper bound in one view.
An open end must never let a key from another namespace through. A narrower
prefix supplied by the reader must keep restricting the scan.

Rust owner: crates/engine/datastore/src/multistore.rs
`prefix_iter_options`.
-/
namespace ViewBounds -- A reader can scan from a lower bound or up to an upper bound in one view.

def physical (ns : Nat) (logical : Option (List Nat)) : List Nat := -- Store a namespace byte before every logical key.
  ns :: logical.getD [] -- The namespace alone is the minimum prefix.

-- Missing logical prefixes still name the reader's namespace.
theorem namespaceOnly (ns : Nat) : physical ns none = [ns] := by -- The remaining bounds cannot widen this prefix.
  rfl -- An empty logical suffix contributes no more bytes.

-- A narrower logical prefix remains after the namespace byte.
theorem narrow (ns : Nat) (p : List Nat) : physical ns (some p) = ns :: p := by -- Keep the caller's entire prefix.
  rfl -- No truncation is needed.

-- Every matched key starts with the chosen namespace, even at the unbounded end.
theorem isolated (ns other : Nat) (p : Option (List Nat)) (rest key : List Nat) -- Take any prefix and any remaining key bytes.
    (matchesKey : physical ns p ++ rest = other :: key) : ns = other := by -- Two different namespace bytes cannot match.
  exact (List.cons.inj (show ns :: (p.getD [] ++ rest) = other :: key from matchesKey)).1 -- Compare just the first bytes.

end ViewBounds -- The namespace limits either one-sided scan without widening a logical prefix.
