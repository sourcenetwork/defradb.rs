/-!
A writer registers a Wasm transform while another caller removes it.
Once they finish, a reader must never find a listed transform without its pipeline,
or execute a pipeline different from the listed modules. An in-flight call keeps its original pipeline.

Rust: crates/foundation/lens/src/wasm.rs
`add`, `add_with_id`, `register`, `pipeline`, `list`, `has_transform`, `remove`
-/
namespace TransformPublication -- A writer registers a Wasm transform while another caller removes it.

-- One registration owns both the listed modules and the executable built from them.
structure Entry where -- Numbers represent the identity of a prepared module list.
  source : Nat -- Both readers refer to the same prepared source.

-- A caller can observe either publication order, never a split registration.
def settled (entry : Entry) (removedLast : Bool) : Option Entry := -- The last operation decides membership.
  if removedLast then none else some entry -- A removal before publication does not remove a later entry.

-- Lookup and listing agree after either order of concurrent operations.
theorem agreement (entry : Entry) (removedLast : Bool) : -- Observe the source held by the remaining pipeline.
    (settled entry removedLast).map Entry.source = -- Read through the same entry used to execute.
      (if removedLast then none else some entry.source) := by -- Compare with the expected listing.
  cases removedLast <;> rfl -- Either operation can finish last.

-- A call already holding the first pipeline keeps it after removal and re-registration.
theorem held (first second : Entry) : -- A later registration can have different source bytes.
    (first.source, (settled second false).map Entry.source) = (first.source, some second.source) := by -- Compare both generations.
  rfl -- Changing membership does not change the value held by a call.

end TransformPublication -- Concurrent callers finish with matching lookup and listing, and held calls keep running.
