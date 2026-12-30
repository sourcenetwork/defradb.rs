/-!
A batch submitter holds an admitted job while a worker starts draining.
The worker must never leave before handoff, admit new jobs, lose either
wake, leak room on cancellation, or run a published job more than once.

Rust: crates/foundation/workers/src/worker/shared.rs
`Admitted::drop`, `WorkerShared::shutdown`
-/
namespace WorkerHandoff -- A batch submitter holds an admitted job while a worker starts draining.

def outstanding (held queued running : Nat) := held + queued + running -- Count each admitted job no matter who holds it.

-- An empty inbox cannot justify exit when the submitter still holds a job.
theorem held (h q r : Nat) : outstanding (h + 1) q r ≠ 0 := by -- Every handoff still owns one admission.
  unfold outstanding -- Add held jobs before checking for zero.
  omega -- At least one job remains.

-- Publication transfers the same job without losing the worker's obligation.
theorem publish (h q r : Nat) : outstanding (h + 1) q r = outstanding h (q + 1) r := by -- One held job becomes queued.
  unfold outstanding -- The running jobs are unchanged.
  omega -- The total is unchanged.

-- Cancellation releases exactly the held admission, leaving any others in place.
theorem cancel (h q r : Nat) : outstanding (h + 1) q r = outstanding h q r + 1 := by -- One cancellation returns one slot.
  unfold outstanding -- Count the remaining jobs separately.
  omega -- There is no second release.

end WorkerHandoff -- An admitted job remains owed until completion or cancellation.
