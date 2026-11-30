---- MODULE MC_Nac_Green ----
EXTENDS Nac
\* GREEN: the correct NAC lifecycle mechanism.
\*  - write-block while DisabledTemporarily
\*    (crates/engine/acp/src/nac/node_acp/operations.rs)
\*  - re_enable authorized by the PERSISTED admin check
\*    (crates/database/db/src/nac/toggle.rs NacManager::require)
\*  - disable PERSISTS the _disabled flag
\*    (crates/engine/acp/src/nac/node_acp/lifecycle.rs:88-96)
\* All four invariants must hold.

mcOwner == "owner"
mcAdmins0 == {"a1"}
mcNonAdmins == {"adv"}
mcMaxMutations == 2
====
