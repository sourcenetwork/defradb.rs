/-!
A native worker runs its hook between jobs. The hook can unwind after startup.
The pool must never advertise a dead worker, lose an accepted completion, or
refuse the healthy worker's sentinel. Closing must precede visible worker exit.

Rust: crates/foundation/workers/src/pool/start.rs
`run_worker`, `CloseOnExit`
-/
namespace WorkerHookLoss -- A native worker runs its hook between jobs. The hook can unwind after startup.

inductive State where -- A worker serves, stops accepting, then disappears.
  | serving | closing | exited -- Only the first state has an open inbox.

def accepts : State → Bool -- A submission asks the pool, not the dead inbox.
  | .serving => true -- The worker can run the factory.
  | _ => false -- Shutdown is visible before teardown.

def stop (_ : State) := State.closing -- Closing twice is harmless.

-- A healthy worker can still accept the control job.
theorem healthy : accepts .serving = true := rfl -- The open branch admits it.

-- Unwinding stops admission even before the worker is counted out.
theorem stopped (s : State) : accepts (stop s) = false := rfl -- No job enters during teardown.

-- The exit mark cannot reopen admission.
theorem exited : accepts .exited = accepts (stop .serving) := rfl -- Both answers are refusals.

end WorkerHookLoss -- Close the pool before a lost worker releases jobs or reports exit.
