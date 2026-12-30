-- Rust: crates/engine/storage/src/index/eq_iterator.rs and range_iterator.rs, seek.
-- A scan at EOF is still open. Closing it is a separate terminal action.
namespace SeekAgain -- Model the externally visible states of a storage scan.

inductive State where -- The wrapper caches exhaustion but the backend owns closure.
  | active -- Next can read a key.
  | eof -- Next has no key until reset or seek.
  | closed -- The scan has released its resources.
  deriving DecidableEq -- Compare states in the finite proof.

def seek (s : State) (hit : Bool) : Bool × State := -- Return success and the resulting state.
  match s with -- An open scan can always ask the backend to reposition.
  | .closed => (false, .closed) -- Never reopen a released iterator.
  | _ => if hit then (true, .active) else (false, .eof) -- A miss can be followed by another seek.

-- A successful raw probe resumes an exhausted scan without reset.
theorem resume : seek .eof true = (true, .active) := by -- Clear the EOF marker.
  rfl -- Hit on an open scan.

-- A failed seek does not prevent the next successful seek.
theorem retry : seek (seek .active false).2 true = (true, .active) := by -- Miss followed by a hit.
  rfl -- The first operation reaches EOF, not closure.

-- No backend result can revive an explicitly closed scan.
theorem terminal (hit : Bool) : seek .closed hit = (false, .closed) := by -- Applies to both directions.
  rfl -- The closed arm ignores the target.

end SeekAgain -- Real index keys determine hit and direction in the native fixture.
