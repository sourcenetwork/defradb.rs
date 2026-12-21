/-!
An explicit dial needs an application reply, not just an answered transport.
A reply with the expected protocol version confirms that the remote reached
its service handler. A malformed reply, a close before the reply or a deadline does not.
Closing after that response is a disconnect, not a failed admission.
A re-dial over a link already held probes it again; only a refusal closes that
link, since a slow or garbled probe says nothing against traffic it carries.
The TLA+ model checks when this result may become a connection event or success.
Rust: crates/database/pinc/src/admission_probe.rs confirm_serving;
crates/database/pinc/src/endpoint.rs Node::connection_checked (held-link branch).
-/
namespace PincExplicitAdmission

-- Classify the bounded identity probe's result, without modeling the CBOR library.
inductive Probe where
  -- The response decoded; this says whether its protocol version is supported.
  | response (supportedVersion : Bool)
  -- The remote closed the connection with its DENIED code.
  | refused
  -- The stream or its CBOR message was invalid, or the connection closed otherwise.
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
  | refused => simp [confirms] at confirmed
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

-- Decide whether a failed re-probe ends a link that was already held.
def closesHeldLink : Probe → Bool
  -- The remote said no: the link is no longer admitted.
  | .refused => true
  -- Anything else leaves the held link carrying its traffic.
  | _ => false

-- Promise: a held link is closed only because the remote refused it.
theorem held_link_closes_only_on_refusal (probe : Probe)
    (closes : closesHeldLink probe = true) : probe = .refused := by
  -- Every outcome but a refusal returns false.
  cases probe <;> simp_all [closesHeldLink]

-- Promise: a probe that ran out of time never closes a held link.
theorem held_link_survives_a_timeout : closesHeldLink .timedOut = false := by
  -- The timeout branch keeps the link.
  rfl

-- Promise: an answered probe never closes a held link either.
theorem held_link_survives_a_response (version : Bool) :
    closesHeldLink (.response version) = false := by
  -- A response is not a refusal.
  rfl

end PincExplicitAdmission
