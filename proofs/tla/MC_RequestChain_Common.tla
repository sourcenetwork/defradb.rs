---- MODULE MC_RequestChain_Common ----
EXTENDS RequestChain
\* The shapes for the RequestChain configurations: document b links to a.
\* Forward: the request creates a, then b. Backward: b, then a.
mcForward == <<"a", "b">>
mcBackward == <<"b", "a">>
mcLinks == [d \in {"a", "b"} |-> IF d = "b" THEN "a" ELSE "none"]
====
