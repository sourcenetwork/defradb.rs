----------------------- MODULE BrowserExecutionLimits -----------------------
\* Document validation is global, but ordinary execution limits belong to
\* the selected operation. Browser introspection retains global spread depth
\* validation and counts included root fields against its execution width.
\* Rust: query_parse/variable_positions_disabled.rs check, parser.rs
\* parse_operation_document; runner/introspection_disabled.rs execute_inner.
EXTENDS Naturals
\* Red switches plant a scope error or omit one execution limit.
OrdinarySelectedOnly == TRUE
IntroDocumentWide == TRUE
EnforceWidth == TRUE
\* A configured zero leaves the width unlimited.
ZeroIsUnlimited == TRUE
\* Configurations replace one guard with this disabled setting.
Off == FALSE
\* The request inputs stay fixed while validating and selecting.
VARIABLES intro, selectedDeep, otherDeep, width, limit, phase
\* Keep every witness input in the state.
vars == <<intro, selectedDeep, otherDeep, width, limit, phase>>
\* Both operations may exceed depth; a width of zero means unlimited.
Init == /\ intro \in BOOLEAN
        /\ selectedDeep \in BOOLEAN
        /\ otherDeep \in BOOLEAN
        /\ width \in 0..2
        /\ limit \in 0..1
        /\ phase = "received"
\* Depth scope depends on the execution route.
DepthFails == selectedDeep \/ (otherDeep /\ (IF intro THEN IntroDocumentWide
                                                              ELSE ~OrdinarySelectedOnly))
\* Width counts included root fields and is disabled at zero.
TooWide == intro /\ (~ZeroIsUnlimited \/ limit /= 0) /\ width > limit
\* Validation rejects excess depth first, then excess included width.
Validate == /\ phase = "received"
            /\ phase' = IF DepthFails THEN "depth"
                        ELSE IF EnforceWidth /\ TooWide THEN "width" ELSE "executed"
            /\ UNCHANGED <<intro, selectedDeep, otherDeep, width, limit>>
\* A request can wait before or after validation.
Spec == Init /\ [][Validate]_vars
\* A deep unselected operation cannot refuse an ordinary selected operation.
OrdinaryParity == ~intro /\ ~selectedDeep => phase /= "depth"
\* Introspection refuses excess depth in either operation.
IntrospectionDepth == intro /\ (selectedDeep \/ otherDeep) => phase \in {"received", "depth"}
\* Included root selections obey the configured limit exactly.
IntrospectionWidth == intro /\ ~selectedDeep /\ ~otherDeep /\ phase /= "received" =>
                      (phase = "width" <=> TooWide)
\* Independently of the implementation predicate, zero never refuses width.
ZeroLimitUnlimited == intro /\ limit = 0 => phase /= "width"
=============================================================================
