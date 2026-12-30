/-!
A host stops a service while its worker is inside a poll. Shutdown can stop
the clock first. The host must never return while the poll still owns resources,
forget to cancel or join the service, or wait on work that was refused.

Rust: crates/foundation/edge/src/task.rs
`Service::stopped`, `Running::abort`
-/
namespace ServiceDisposal -- A host stops a service while its worker is inside a poll. Shutdown can stop

def released (submitted joined : Bool) := !submitted || joined -- No submitted work means there is nothing to dispose of.

-- A stopped clock cannot stand in for a join, even after the abort request.
theorem held : released true false = false := rfl -- The running poll still owns its resources.

-- A completed join confirms that ownership ended.
theorem joined : released true true = true := rfl -- Waiting can end now.

-- An immediately refused service does not need a runtime to stop.
theorem refused (done : Bool) : released false done = true := rfl -- There was never a join handle.

end ServiceDisposal -- Only a refused service or a completed join allows the host to return.
