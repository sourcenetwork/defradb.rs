-- Rust: crates/engine/query/src/schema_gen/generator.rs, scalar_to_gql_type
-- and into_mutation_input; crates/entry-points/cli/src/commands/sdl.rs, execute.
-- The Float spelling denotes double precision. List nullability changes in
-- an input but the element's scalar name must not change with it.
namespace FloatExport -- Model the scalar part of the exported type.

inductive Spelling where -- Three ways to declare a floating-point field.
  | single -- Float32.
  | double -- Float64.
  | alias -- Float.

def scalar : Spelling → String -- Resolve the width once.
  | .single => "Float32" -- Single precision keeps its own scalar.
  | .double | .alias => "Float64" -- Both double spellings share a scalar.

def render (field : Spelling) (required input : Bool) : String × Bool := -- Name and element constraint.
  (scalar field, required && !input) -- A mutation may drop the constraint, not change the width.

-- Single and double precision remain distinguishable in both output and input.
theorem distinct (r i : Bool) : (render .single r i).1 ≠ (render .double r i).1 := by -- Compare only the names.
  change "Float32" ≠ "Float64" -- Wrapping is independent of the name.
  decide -- The strings differ.

-- Float is the same declaration as Float64 for every wrapper.
theorem alias (r i : Bool) : render .alias r i = render .double r i := rfl -- Same normalized kind.

-- A required list element becomes optional in a mutation without changing width.
theorem element (s : Spelling) : render s true true = ((render s true false).1, false) := rfl -- Only the flag changes.

end FloatExport -- The CLI case checks the declarations as well as each use.
