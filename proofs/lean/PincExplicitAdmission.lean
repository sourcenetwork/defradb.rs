/-!
An explicit dial needs an application reply, not just an answered transport.
A reply with the expected protocol version confirms that the remote reached
its service handler. A malformed reply, a close before the reply or a deadline does not.
Closing after that response is a disconnect, not a failed admission.
The TLA+ model checks when this result may become a connection event or success.
Rust: crates/database/pinc/src/admission_probe.rs confirm_serving.
-/
namespace PincExplicitAdmission

-- Classify the bounded identity probe's result, without modeling the CBOR library.
inductive Probe where
  -- The response decoded; this says whether its protocol version is supported.
  | response (supportedVersion : Bool)
  -- The stream or its CBOR message was invalid, or the connection closed.
  | failed
  -- No valid response arrived before the attempt's deadline.
  | timedOut
  deriving DecidableEq

-- Only a decoded response with the supported version confirms remote service.
def confirms : Probe → Bool
  -- A real response with the expected version confirms service admission.
  | .response version => version
  -- Neither a failure nor elapsed time confirms anything.
  | _ => false

-- Promise: confirmation requires a successful application response.
theorem confirmation_requires_response (probe : Probe) (confirmed : confirms probe = true) :
    probe = .response true := by
  -- Exhaust the three outcomes and the two possible version-check results.
  cases probe with
  | response version => cases version <;> simp_all [confirms]
  | failed => simp [confirms] at confirmed
  | timedOut => simp [confirms] at confirmed

-- Promise: an expired deadline is never treated as admission.
theorem elapsed_time_does_not_confirm : confirms .timedOut = false := by
  -- The timeout branch returns failure without a response.
  rfl

-- Promise: a response using another protocol version is not accepted.
theorem unsupported_version_does_not_confirm : confirms (.response false) = false := by
  -- The version-check result is false.
  rfl

end PincExplicitAdmission
