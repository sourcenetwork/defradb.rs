---- MODULE MC_DeferredAcp_Red_OwnerBypass ----
EXTENDS MC_DeferredAcp_Common
\* RED (fail-OPEN projection bug): the bound provider grants a projected Registered{owner}
\* to ANY authenticated identity, dropping the owner check. Txn tA creates d2 for u1; reader
\* u2 (a stranger) is granted in tA -- access the committed state tA's commit produces
\* (Registered{u1}) denies. INV_FailClosedActive violated: the in-flight projection grants
\* what the committed state would deny.
====
