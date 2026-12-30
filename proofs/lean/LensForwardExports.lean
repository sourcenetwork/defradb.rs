/-!
A caller registers a pipeline under a generated or supplied ID.
Every stage needs memory and the function chosen for a forward call.
Never publish a broken stage or require an unused reverse function.

Rust: crates/foundation/lens/src/wasm.rs
`compile_modules`, `validate_forward_exports`, `add`, `add_with_id`
-/
namespace LensForwardExports -- A caller registers a pipeline under a generated or supplied ID.

def accepts (memory inverted normal reverse : Bool) : Bool := -- Treat only a matching function signature as usable.
  memory && (if inverted then reverse else normal) -- Select exactly one export before publication.

-- The forward-only case does not require an inverse.
theorem forward (m f r : Bool) : accepts m false f r = true ↔ m = true ∧ f = true := by -- Fix normal orientation.
  simp [accepts] -- Remove the unused reverse choice.

-- An inverted stage must instead provide a valid inverse.
theorem inverted (m f r : Bool) : accepts m true f r = true ↔ m = true ∧ r = true := by -- Swap the two roles.
  simp [accepts] -- The normal function does not affect this decision.

-- Any rejected module prevents the whole pipeline from becoming callable.
theorem pipeline (stages : List Bool) (bad : false ∈ stages) : stages.all id = false := by -- Include a bad stage anywhere.
  induction stages with -- Check the first stage, then the rest.
  | nil => simp at bad -- An empty pipeline cannot contain that stage.
  | cons head tail ih => -- Separate the next stage from the suffix.
    cases head with -- Look at its registration decision.
    | false => rfl -- A bad first stage already stops the registration.
    | true => exact ih (by simpa using bad) -- Otherwise the bad stage must be further along.

end LensForwardExports -- Both ways of registering check the complete selected pipeline.
