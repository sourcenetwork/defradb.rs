/-!
A SQL client reads the same aggregate before and after changing its rows.
The engine can render a whole float as an integer or return an empty result.
Neither the column type nor the way a client decodes it may change with that spelling.

Rust: crates/database/pg-compat/src/handler/query_aggregate.rs
`handle_aggregate`, `scalar_result_type`, `encode_aggregate_response`
-/
namespace PgScalarType -- A SQL client reads the same aggregate before and after changing its rows.

inductive Operation where -- The function can decide the type or leave it to the input column.
  | count | average | reduce -- Sums and extrema both inspect the source.

inductive Render where -- A reducer can emit any of these JSON shapes.
  | missing | whole | fractional -- Null and zero are different results.

def oid (op : Operation) (floating : Bool) (render : Render) : Nat := -- Prefer the declared type to a whole float's spelling.
  match op with -- COUNT and AVG have fixed output types.
  | .count => 20 -- A row count is always a bigint.
  | .average => 701 -- An average is always floating point.
  | .reduce => if floating then 701 else match render with -- A float total stays a float even when integral.
    | .fractional => 701 -- Keep the engine's wide numeric result when it exceeds bigint.
    | _ => 20 -- An integer input otherwise keeps its bigint type.

-- A floating input never changes its result type when its representation changes.
theorem stable (op : Operation) (left right : Render) : -- Choose any two result spellings.
    oid op true left = oid op true right := by -- Compare the two descriptions of one column.
  cases op <;> rfl -- The fixed functions and the declared float all ignore the spelling.

-- A count cannot inherit the floating-point type of its argument.
theorem count (source : Bool) (render : Render) : oid .count source render = 20 := by -- Every count stays a bigint.
  rfl -- Only the function name matters.

-- Every average uses double precision, including the empty integer zero.
theorem average (source : Bool) (render : Render) : oid .average source render = 701 := by -- Check every input and representation.
  rfl -- Averages always take the double-precision branch.

end PgScalarType -- Whole and empty float results use the same double-precision header and decoder as fractional results.
