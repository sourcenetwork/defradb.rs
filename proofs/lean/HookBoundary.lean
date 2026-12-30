/-!
A storage writer dispatches ordered hooks after a durable commit. A hook may
panic when called or when its future is polled. Neither panic must ever escape
as a cancellation or prevent the next hook and the ordinary callback from running.

Rust: crates/engine/storage/src/backends/regolith/post_commit.rs PostCommit::committed, run_hook
-/
namespace HookBoundary -- Consider one ordered hook and the remaining dispatch.

inductive Stage where -- The point at which a hook returns or unwinds.
  | factoryPanic -- No future was produced.
  | pollPanic -- The future unwound while it was running.
  | success -- The hook ran normally.

def report (hook : Stage) : Nat := -- One panic count per caught unwind.
  match hook with -- The protected future owns construction and polling.
  | .factoryPanic | .pollPanic => 1 -- Both failures are hook panics.
  | .success => 0 -- A successful call reports nothing.

def dispatch : List Stage → Nat × Nat -- Return the number of reports and callbacks run, including the final sync callback.
  | [] => (0, 1) -- The ordinary callback follows all ordered hooks.
  | hook :: rest => (report hook + (dispatch rest).1, 1 + (dispatch rest).2) -- A report never terminates dispatch.

-- Regardless of its timing, one panic adds one report and leaves the tail intact.
theorem samePanic (rest : List Stage) : dispatch (.factoryPanic :: rest) = dispatch (.pollPanic :: rest) := by -- Compare the same remaining work.
  rfl -- Both paths reach the same protected boundary.

-- No hook can suppress a later hook or the ordinary callback.
theorem complete (hooks : List Stage) : (dispatch hooks).2 = hooks.length + 1 := by -- Include the final callback exactly once.
  induction hooks with -- Follow the ordered loop.
  | nil => rfl -- Only the final callback remains.
  | cons hook rest ih => simp [dispatch, ih, Nat.add_comm] -- Count this hook and the unchanged tail.

-- One factory panic followed by a successful hook reports once.
theorem reported : dispatch [.factoryPanic, .success] = (1,3) := by -- Both hooks and the ordinary callback run.
  rfl -- The successful hook does not add a second report.

end HookBoundary -- The native case checks the actual durable row and the cancellation count.
