/-!
Two handles close the same store while a transaction is still using it.
A waiting caller can time out or leave. No caller may report success until
all readers leave and finalization succeeds. Failure must not stop a retry,
and success must never run the engine finalizer a second time.

Rust: crates/engine/storage/src/backends/regolith/store.rs
`RegolithStore::close`, `StoreInner`
-/
namespace SharedStoreClose -- Two handles close the same store while a transaction is still using it.

inductive Stage where -- The admission flag is not proof of engine completion.
  | open | waiting | finalized -- Only the last state can answer success.

def finish (s : Stage) (ok : Bool) : Stage := -- Publish completion only after the engine accepts close.
  match s with -- The first success is permanent.
  | .finalized => .finalized -- Repeated calls share the published result.
  | _ => if ok then .finalized else .waiting -- An error or cancellation leaves admission closed.

-- A failed attempt leaves the next caller responsible for retrying.
theorem pending : finish .waiting false = .waiting := rfl -- This is not a successful return.

-- A retry may complete a close after an earlier failure.
theorem retry : finish (finish .waiting false) true = .finalized := rfl -- The retry publishes success.

-- No later caller can undo the first successful close.
theorem once (ok : Bool) : finish .finalized ok = .finalized := rfl -- The result is shared.

end SharedStoreClose -- Only successful finalization can be shared across store handles.
