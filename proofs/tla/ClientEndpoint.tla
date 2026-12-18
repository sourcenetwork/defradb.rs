---- MODULE ClientEndpoint ----
\* A client checks its endpoint before authentication can contact the node.
\* A typo must not downgrade an identity-bearing request to plain HTTP.
\* Rust: crates/entry-points/cli/src/commands/client/http_client/mod.rs
\* validate_endpoint (the scheme, host and suffix checks);
\* crates/entry-points/cli/src/commands/client/mod.rs ClientArgs::execute
\* (validation before identity setup), get_url and has_url_scheme (a supplied
\* scheme is kept, never rewritten).
EXTENDS TLC
\* Negative controls omit either the scheme or host check.
CONSTANTS CheckScheme, CheckHost, CheckSuffix, PreserveScheme
\* Record the parsed endpoint and whether authentication has been reached.
VARIABLES scheme, host, suffix, phase
\* These are all observations of the validation boundary.
vars == <<scheme, host, suffix, phase>>
\* Any supported scheme or typo can be supplied by the caller.
Init == /\ scheme \in {"http", "https", "htps", "mailto"}
        \* The parser may report a present or absent host.
        /\ host \in BOOLEAN
        \* Query and fragment components would swallow the appended API path.
        /\ suffix \in BOOLEAN
        \* Authentication has not started.
        /\ phase = "start"
\* Validation must finish before identity setup or any HTTP exchange.
Validate == /\ phase = "start"
            \* A rejected endpoint never reaches authentication.
            /\ phase' = IF (CheckScheme =>
                             \* RED can disguise a non-hierarchical scheme as HTTP.
                             (IF ~PreserveScheme /\ scheme = "mailto"
                              THEN "http" ELSE scheme) \in {"http", "https"})
                           /\ (CheckHost => host)
                           \* A base URL has no query or fragment component.
                           /\ (CheckSuffix => ~suffix)
                        THEN "authenticate" ELSE "refused"
            \* Validation does not rewrite the endpoint to another scheme.
            /\ UNCHANGED <<scheme, host, suffix>>
\* The endpoint is checked once; terminal states can only stutter.
Spec == Init /\ [][Validate]_vars
\* No unsupported scheme can carry credentials.
SupportedScheme == phase = "authenticate" => scheme \in {"http", "https"}
\* A URL with no host is refused before any authentication request.
HostRequired == phase = "authenticate" => host
\* Every authenticated endpoint retains an unambiguous appended API path.
PlainBaseRequired == phase = "authenticate" => ~suffix
====
