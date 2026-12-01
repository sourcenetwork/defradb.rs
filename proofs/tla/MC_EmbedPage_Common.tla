---- MODULE MC_EmbedPage_Common ----
\* Shared values for the EmbedPage configs: three refused texts in front, two
\* unstorable vectors and a good chunk behind them. The other good chunk is
\* written while the drain runs.
EXTENDS EmbedPage
\* texts the model refuses
mcRefused == {"r1", "r2", "r3"}
\* chunks whose vector the index does not take
mcUnstorable == {"u1", "u2"}
\* chunks that go well
mcGood == {"g1", "g2"}
\* the log at the start, oldest first
mcFirst == <<"r1", "r2", "r3", "u1", "u2", "g1">>
====
