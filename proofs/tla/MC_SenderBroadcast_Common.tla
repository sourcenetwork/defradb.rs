---- MODULE MC_SenderBroadcast_Common ----
\* Shared values for the SenderBroadcast configs: three writes, two running at
\* once, against a pending set of one and one publish slot, so a write can
\* find either full and two that found room together can pass the budget.
EXTENDS SenderBroadcast
\* Three writes, each announced once.
mcWrites == {1, 2, 3}
====
