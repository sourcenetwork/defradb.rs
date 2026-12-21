---- MODULE ViewCleanupAdmission ----
\* A statement sees a live cleanup claim in its transaction snapshot.
\* It must refuse before asking the external provider to register anything.
\* Rust: txn/view_acp.rs prepare_view_collection_registrations.
EXTENDS Naturals
\* Naturals supplies the provider-call counter.
CONSTANT CheckBeforeInput
\* RED asks for external input before examining the claim.
VARIABLES phase, calls
\* The phase records refusal or preparation; calls counts external effects.
vars == <<phase, calls>>
\* Both values belong to every transition.
Init == phase = "prepare" /\ calls = 0
\* A live claim is already visible to this statement.
Prepare ==
  /\ phase = "prepare" \* Preparation runs once against this snapshot.
  /\ phase' = IF CheckBeforeInput THEN "refused" ELSE "provider" \* Refuse first.
  /\ UNCHANGED calls \* Reading the marker has no external effect.
Provider ==
  /\ phase = "provider" \* Only an admitted input request calls the provider.
  /\ phase' = "refused" \* A later marker check cannot undo that call.
  /\ calls' = calls + 1 \* The doomed request registered externally.
Next == Prepare \/ Provider
\* Preparation may refuse, or RED may ask the provider first.
Spec == Init /\ [][Next]_vars
\* Stuttering permits the statement to stop after refusal.
INV_NoProviderDuringClaim == calls = 0
\* A visible live cleanup claim prevents every provider registration.
====
