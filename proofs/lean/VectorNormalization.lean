-- A writer must pack the scaled components, not scale packed ones.
-- Model Metric.prepare in crates/foundation/defra-core/src/vector/metric.rs.
-- Keep division and rounding abstract so no exact floating-point law is assumed.
namespace VectorNormalization
variable {Wide Narrow : Type} -- Supplied and stored component types.
-- A usable length gives a scaling function; otherwise only convert widths.
def prepare (pack : Wide → Narrow) (scale : Option (Wide → Wide)) (xs : List Wide) :=
  match scale with -- Decide once on the supplied length.
  | none => xs.map pack -- No scaling for magnitude metrics or unusable lengths.
  | some divide => xs.map (fun x => pack (divide x)) -- Divide before rounding.
-- The fused loop stores exactly what scaling the entire input first would store.
theorem scale_before_pack (pack : Wide → Narrow) (divide : Wide → Wide) (xs : List Wide) :
    prepare pack (some divide) xs = (xs.map divide).map pack := by
  simp [prepare, List.map_map, Function.comp_def] -- Combine the two passes.
end VectorNormalization
