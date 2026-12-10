---- MODULE ClientEndpoint ----
\* A client checks its endpoint before authentication can contact the node.
\* A typo must not downgrade an identity-bearing request to plain HTTP.
EXTENDS TLC
\* Negative controls omit either the scheme or host check.
CONSTANTS CheckScheme, CheckHost
\* Record the parsed endpoint and whether authentication has been reached.
VARIABLES scheme, host, phase
\* These are all observations of the validation boundary.
vars == <<scheme, host, phase>>
\* Any supported scheme or typo can be supplied by the caller.
Init == /\ scheme \in {"http", "https", "htps"}
        \* The parser may report a present or absent host.
        /\ host \in BOOLEAN
        \* Authentication has not started.
        /\ phase = "start"
\* Validation must finish before identity setup or any HTTP exchange.
Validate == /\ phase = "start"
            \* A rejected endpoint never reaches authentication.
            /\ phase' = IF (CheckScheme => scheme \in {"http", "https"})
                           /\ (CheckHost => host)
                        THEN "authenticate" ELSE "refused"
            \* Validation does not rewrite the endpoint to another scheme.
            /\ UNCHANGED <<scheme, host>>
\* The endpoint is checked once; terminal states can only stutter.
Spec == Init /\ [][Validate]_vars
\* No unsupported scheme can carry credentials.
SupportedScheme == phase = "authenticate" => scheme \in {"http", "https"}
\* A URL with no host is refused before any authentication request.
HostRequired == phase = "authenticate" => host
====
