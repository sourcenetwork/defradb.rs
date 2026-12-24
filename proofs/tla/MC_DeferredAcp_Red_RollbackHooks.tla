---- MODULE MC_DeferredAcp_Red_RollbackHooks ----
EXTENDS MC_DeferredAcp_Common
\* RED (atomicity bug): rollback applies the transaction's writes anyway (as if a discard
\* committed them). A txn that creates d2 for u1 and then ROLLS BACK leaves d2 registered to
\* u1 in committed state though the txn aborted. INV_RollbackNoOp violated (committed[d2]
\* changed by a rollback).
====
