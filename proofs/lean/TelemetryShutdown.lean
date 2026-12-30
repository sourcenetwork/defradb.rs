/-!
A node operator stops telemetry and needs a diagnostic for each failed provider.
The handle must never skip the tracer because the meter failed, hide either failure or swap their names.
Already stopped must never look like a new failure. Success and absent providers must never warn.

Rust: crates/building-blocks/telemetry/src/handle.rs
`shutdown_providers`, `report_shutdown`
-/
namespace TelemetryShutdown -- A node operator stops telemetry and needs a diagnostic for each failed provider.

inductive Outcome where -- Observe one provider's lifecycle response, not the delivery of any export.
  | absent | ok | stopped | failed -- A missing provider needs no shutdown call.

inductive Notice where -- A provider's diagnostic has three possible meanings.
  | silent | earlier | failure -- Repeated shutdown is distinct from a fresh error.

def stop : Outcome → Bool × Notice -- Record the attempt and its diagnostic together.
  | .absent => (false, .silent) -- No provider means no attempt or warning.
  | .ok => (true, .silent) -- A successful return needs no warning.
  | .stopped => (true, .earlier) -- The SDK had already been stopped.
  | .failed => (true, .failure) -- A failed stop must become visible.

def shutdown (meter tracer : Outcome) := (stop meter, stop tracer) -- Keep results attached to the two provider names.

-- A meter error never changes what happens to the tracer.
theorem meter_error (t : Outcome) : shutdown .failed t = ((true, .failure), stop t) := rfl -- The second attempt remains independent.

-- A tracer failure cannot erase the meter result.
theorem tracer_error (m : Outcome) : shutdown m .failed = (stop m, (true, .failure)) := rfl -- Both failures can be visible together.

-- A repeated stop warns differently, while an absent provider stays quiet.
theorem repeated : shutdown .stopped .absent = ((true, .earlier), (false, .silent)) := rfl -- An earlier stop is not a new failure.

-- Two successful returns leave the diagnostic stream empty.
theorem quiet : shutdown .ok .ok = ((true, .silent), (true, .silent)) := rfl -- Neither success implies export delivery.

end TelemetryShutdown -- Each installed provider is attempted and reports its own outcome.
