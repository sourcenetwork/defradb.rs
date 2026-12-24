---- MODULE MC_DeferredAcp_Red_SharedOverlay ----
EXTENDS MC_DeferredAcp_Common
\* RED (isolation bug): one projection shared by both txns, not one view each. Txn tA
\* creates d2 for u1 and has not committed; txn tB, reading as u1, sees tA's UNCOMMITTED
\* registration and is granted d2, which nobody holds in committed state and tB's own commit
\* would never register. INV_FailClosedActive / INV_NoCrossTxnLeak violated with a concrete
\* two-txn counterexample.
====
