-- Rust: crates/database/pg-compat/src/encode.rs projection_schema, encode_projection
-- A bound source supplies a type and a value. Output labels can repeat or
-- collide with any other source without changing either lookup.
namespace PgProjectionSource

structure Column where
  source : String
  label : String

def project {α : Type} (lookup : String → α) (columns : List Column) :=
  columns.map fun c => (c.label, lookup c.source)

theorem output_names {α : Type} (lookup : String → α) (columns : List Column) :
    (project lookup columns).map Prod.fst = columns.map Column.label := by
  simp [project, Function.comp_def]

theorem labels_do_not_rebind {α : Type} (lookup : String → α) (columns : List Column)
    (rename : Column → String) :
    (project lookup (columns.map fun c => { c with label := rename c })).map Prod.snd =
      columns.map (fun c => lookup c.source) := by
  simp [project, Function.comp_def]

-- One fetch can satisfy any number of output positions, including a
-- repeated source with different labels and a repeated label.
theorem repeated_source {α : Type} (lookup : String → α) (src first second : String) :
    project lookup [⟨src, first⟩, ⟨src, second⟩] =
      [(first, lookup src), (second, lookup src)] := by rfl

end PgProjectionSource
