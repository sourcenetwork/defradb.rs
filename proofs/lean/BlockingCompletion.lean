/-!
An Edge caller can cancel blocking work that still owns a resource.
It must never observe completion or join the task before release, lose a
terminal result, or dispose the captured resource twice.

Rust: crates/foundation/edge/src/platform/native.rs
`Rt::blocking`, `JoinHandle::is_finished`
-/
namespace BlockingCompletion -- An Edge caller can cancel blocking work that still owns a resource.

def finished (closed released : Bool) := closed && released -- A cancelled handle alone does not end work.

-- Even when the cancellation bit is set, a running closure keeps its resources.
theorem running (closed : Bool) : finished closed false = false := by -- A probe can race a request to stop.
  cases closed <;> rfl -- Neither state of the handle changes ownership.

-- Disposal of a cancelled closure completes the probe.
theorem disposed : finished true true = true := by rfl -- The two facts now agree.

-- A positive probe implies that the closure no longer holds the resource.
theorem terminal (closed released : Bool) (yes : finished closed released = true) : -- Inspect an observed completion.
    released = true := by -- No assumption about the reason for ending.
  cases released <;> simp_all [finished] -- A live closure makes a positive probe impossible.

end BlockingCompletion -- Completion waits for closure release even after cancellation.
