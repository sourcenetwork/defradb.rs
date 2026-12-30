/-!
A reader asks for the city Oslo under the heading country. A different
field actually contains Norway. The listener must keep Oslo and its type,
even if the reader asks for the same city under two different headings.
The same list of positions supplies a plain GROUP BY header and the left
arm's labels and repeated columns in a set result, even after fetching
one field. The right arm does not get to rename the result.

Rust: crates/database/pg-compat/src/bridge/dml.rs
`describe_target`, `uses_aggregate_path`.
Rust: crates/database/pg-compat/src/handler/query_set_ops.rs
`translate_set_arm`, `handle_set_operation`.
Rust: crates/database/pg-compat/src/encode.rs
`projection_schema`, `encode_projection`.
-/
namespace PgProjectionSource -- Look up a stored type for Describe or a value for Execute.

structure Column where -- Each requested position has two names with different jobs.
  source : String -- The document field that supplies the value and its type.
  label : String -- The name the client sees above that position.

def project {α : Type} (lookup : String → α) (columns : List Column) := -- Walk the SQL list in order.
  columns.map fun c => (c.label, lookup c.source) -- Print the heading but read the source.

-- The header preserves all requested labels, in order, including repeats.
theorem output_names {α : Type} (lookup : String → α) (columns : List Column) :
    (project lookup columns).map Prod.fst = columns.map Column.label := by -- Inspect only the first half of each pair.
  simp [project, Function.comp_def] -- One pass over the labels gives exactly that list.

-- Changing any or all of the labels cannot redirect a lookup to another field.
theorem labels_do_not_rebind {α : Type} (lookup : String → α) (columns : List Column)
    (rename : Column → String) : -- Even a name already used by a different field is allowed.
    (project lookup (columns.map fun c => { c with label := rename c })).map Prod.snd = -- Read under the new headings.
      columns.map (fun c => lookup c.source) := by -- Compare with the original source lookups.
  simp [project, Function.comp_def] -- Replacing the label leaves the source untouched.

-- Fetching a source only once must still produce two positions if SQL requested it twice.
theorem repeated_source {α : Type} (lookup : String → α) (src first second : String) :
    project lookup [⟨src, first⟩, ⟨src, second⟩] = -- Ask for one source twice.
      [(first, lookup src), (second, lookup src)] := by rfl -- Each position keeps its own label.

end PgProjectionSource -- Neither types nor values are keyed by the printed heading.
