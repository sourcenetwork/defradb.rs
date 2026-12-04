--------------------------- MODULE VeraTrustPeriod ---------------------------
\* A node remembers a permission from a certified Vera revision. Time passes
\* even if the stream stops. A newly verified header can renew the same root
\* or change it. The node can only use a remembered permission before expiry
\* and while the current root still certifies it.
\*
\* Rust: crates/engine/vera/src/tuning.rs AcpTuning::validate_trust_period;
\* crates/engine/vera/src/vera_rs/provider.rs connect and decision_state;
\* crates/engine/vera/src/dac.rs check_doc_access. Cached root and epoch are
\* abstracted as one identity. The age is the light client's effective age.
\* The model counts seconds with whole numbers.
EXTENDS Naturals

\* Each switch keeps one check in place. Floor and Period model seconds.
CONSTANTS CheckFloor, CheckAge, CheckRoot, Floor, Period

\* The last header's age, whether its root changed, and the last cache use.
VARIABLES age, changed, used, started

\* Keep this state together when allowing a step that does nothing.
vars == <<age, changed, used, started>>

\* The configured period either starts the provider or is refused.
Init ==
    /\ started = (~CheckFloor \/ Period >= Floor)  \* Start only when the configured period passes the floor check.
    /\ age = 0  \* The first revision is fresh.
    /\ changed = FALSE  \* The remembered decision belongs to the first root.
    /\ used = FALSE  \* No lookup has reused the decision yet.

\* Time passes even with no headers. One tick past expiry is enough to check.
Tick ==
    /\ started /\ age <= Period  \* Advance only a running node, and stop counting one tick after expiry.
    /\ age' = age + 1  \* One second passes.
    /\ used' = FALSE  \* This step is a clock or header event, not a lookup.
    /\ UNCHANGED <<changed, started>>  \* Time cannot change the root or start a refused provider.

\* A verified header renews the age and may carry a changed root.
Header ==
    /\ started  \* Only a running provider handles this event.
    /\ age' = 0  \* The replacement revision is fresh.
    /\ changed' \in BOOLEAN  \* The replacement can keep the cached root or carry a different root.
    /\ used' = FALSE  \* This step is a clock or header event, not a lookup.
    /\ UNCHANGED started  \* A header does not change the startup decision.

\* A lookup models the guard shape that the provider's decision cache applies:
\* it tests age and the current root before using the old decision.
Lookup ==
    /\ started  \* Only a running provider handles this event.
    /\ used' = ((~CheckAge \/ age < Period) /\ (~CheckRoot \/ ~changed))  \* Reuse requires both the age and current root checks to pass.
    /\ UNCHANGED <<age, changed, started>>  \* Looking in the cache cannot renew a revision or change its root.

\* A rejected configuration can do nothing. A running node can also idle.
Spec == Init /\ [][Tick \/ Header \/ Lookup]_vars

\* A configured period under the floor never starts a provider.
INV_Minimum == started => Period >= Floor

\* A repeated decision comes from a revision strictly inside the period.
INV_Fresh == used => age < Period

\* A repeated decision is backed by the current root.
INV_Root == used => ~changed
=============================================================================
