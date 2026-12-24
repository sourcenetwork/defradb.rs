---- MODULE MC_DeferredAcp_Common ----
EXTENDS DeferredAcp
\* Shared concrete instance for the DeferredAcp scenarios: two concurrent txns over two
\* documents with two candidate owners plus the anonymous principal. d1 starts
\* committed-Registered to u1; d2 is a DocID nobody holds yet, which either txn may create.
\* Both are protected: an unknown document is nobody's, so any over-grant is a real
\* fail-closed violation, and any cross-txn leak is observable.

mcTxns   == {"tA", "tB"}
mcDocs   == {"d1", "d2"}
mcIdents == {"u1", "u2"}
mcAnon   == "anon"

\* d1 starts Registered to u1; d2 starts Unregistered, free for a create.
mcInitCommitted == [d \in mcDocs |-> IF d = "d1" THEN Reg("u1") ELSE Unreg]
====
