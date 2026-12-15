------------------------- MODULE BrowserIntrospection -------------------------
\* A browser validates the whole document, checks fragment depth, then executes
\* one operation. Skips affect execution, never document validity. A shared
\* fragment is analyzed once and expanded only once after an included spread.
\* Rust: crates/engine/query/src/runner/introspection_disabled.rs execute/included,
\* its document.rs validate, and query_parse/fragment_depth.rs check.
\* Ordinary roots: parser.rs parse_selection_to_selects uses a per-operation
\* expansion set after fragment_depth.rs check_selected checks all paths.
EXTENDS Naturals, Sequences, FiniteSets, TLC
\* Each RED configuration removes one real validation or memoization guard.
CONSTANTS CheckReferences, CheckOtherOperations, CheckTypes, CheckFieldShape,
          CheckInputs, CheckOperation, CheckDepth, CountFields, MemoizeDepth,
          Deduplicate, MarkIncludedOnly
\* Inputs stay fixed while validation and the two bounded walks advance.
VARIABLES refsHere, refsElsewhere, typesValid, fieldValid, operationKnown,
          supplied, fallback, fragmentDepth, fieldDepth, firstSkipped,
          phase, position, depthSeen, depthCounts, expanded, counts, visible
\* Stuttering preserves every part of the request and its progress.
vars == <<refsHere, refsElsewhere, typesValid, fieldValid, operationKnown,
          supplied, fallback, fragmentDepth, fieldDepth, firstSkipped,
          phase, position, depthSeen, depthCounts, expanded, counts, visible>>
\* Two bodies and a repeated first body expose both kinds of duplicate work.
Bodies == <<1, 2, 1>>
\* A supplied invalid value cannot inherit a fallback.
InputValid == supplied \in {"true", "false"} \/
              (supplied = "absent" /\ fallback # "none")
\* Every validation fact is independent of which selections will execute.
Valid == refsHere /\ refsElsewhere /\ typesValid /\ fieldValid /\
         operationKnown /\ InputValid /\ fragmentDepth <= 2
\* Choose small independent witnesses for valid and invalid documents.
Init == /\ refsHere \in BOOLEAN \* A selected operation may refer to a missing fragment.
        /\ refsElsewhere \in BOOLEAN \* An unselected operation may do the same.
        /\ typesValid \in BOOLEAN \* A spread must match its parent type.
        /\ fieldValid \in BOOLEAN \* __typename must remain a scalar field.
        /\ operationKnown \in BOOLEAN \* The selected operation name must exist.
        /\ supplied \in {"absent", "true", "false", "invalid"}
        /\ fallback \in {"none", "true", "false"} \* Only absence may use this.
        /\ fragmentDepth \in 0..3 \* The deepest spread path may exceed two.
        /\ fieldDepth \in 0..1 \* Fields must not consume the fragment budget.
        /\ firstSkipped \in BOOLEAN \* A later included spread must still expand.
        /\ phase = "depth" \* Analyze depths before execution can begin.
        /\ position = 1 \* Visit the first body in the plan.
        /\ depthSeen = {} /\ expanded = {} /\ visible = {} \* Both caches start empty.
        /\ depthCounts = [body \in {1, 2} |-> 0] \* No body has been analyzed.
        /\ counts = [body \in {1, 2} |-> 0] \* No body has been expanded.
\* A depth-cache hit reuses its summary instead of analyzing the body again.
DepthStep == /\ phase = "depth"
             /\ LET body == Bodies[position]
                    fresh == ~MemoizeDepth \/ body \notin depthSeen
                IN /\ depthCounts' = [depthCounts EXCEPT ![body] = @ + IF fresh THEN 1 ELSE 0]
                   /\ depthSeen' = depthSeen \cup {body}
             /\ phase' = IF position = Len(Bodies) THEN "validate" ELSE "depth"
             /\ position' = IF position = Len(Bodies) THEN 1 ELSE position + 1
             /\ UNCHANGED <<refsHere, refsElsewhere, typesValid, fieldValid, operationKnown,
                             supplied, fallback, fragmentDepth, fieldDepth, firstSkipped,
                             expanded, counts, visible>>
\* Static validation happens before operation selection or inclusion can hide an error.
Validate == /\ phase = "validate"
            /\ LET accepted == (~CheckReferences \/ refsHere) /\
                               (~CheckOtherOperations \/ refsElsewhere) /\
                               (~CheckTypes \/ typesValid) /\
                               (~CheckFieldShape \/ fieldValid) /\
                               (~CheckOperation \/ operationKnown) /\
                               (InputValid \/ (~CheckInputs /\ fallback # "none")) /\
                               (~CheckDepth \/ fragmentDepth + (IF CountFields THEN fieldDepth ELSE 0) <= 2)
               IN phase' = IF accepted THEN "execute" ELSE "rejected"
            /\ UNCHANGED <<refsHere, refsElsewhere, typesValid, fieldValid, operationKnown,
                            supplied, fallback, fragmentDepth, fieldDepth, firstSkipped,
                            position, depthSeen, depthCounts, expanded, counts, visible>>
\* An included spread expands once; a skipped spread must not enter the cache.
ExecuteStep == /\ phase = "execute"
               /\ LET body == Bodies[position]
                      included == position # 1 \/ ~firstSkipped
                      fresh == ~Deduplicate \/ body \notin expanded
                  IN /\ counts' = [counts EXCEPT ![body] = @ + IF included /\ fresh THEN 1 ELSE 0]
                     /\ visible' = IF included /\ fresh THEN visible \cup {body} ELSE visible
                     /\ expanded' = IF included \/ ~MarkIncludedOnly THEN expanded \cup {body} ELSE expanded
               /\ phase' = IF position = Len(Bodies) THEN "done" ELSE "execute"
               /\ position' = IF position = Len(Bodies) THEN position ELSE position + 1
               /\ UNCHANGED <<refsHere, refsElsewhere, typesValid, fieldValid, operationKnown,
                               supplied, fallback, fragmentDepth, fieldDepth, firstSkipped,
                               depthSeen, depthCounts>>
\* Each walk has three slots and cannot create unbounded work.
Next == DepthStep \/ Validate \/ ExecuteStep
\* The request may pause between any two steps.
Spec == Init /\ [][Next]_vars
\* An invalid document never reaches execution, even if its bad part is skipped.
INV_Validated == phase \in {"execute", "done"} => Valid
\* Counting field nesting must not reject a valid fragment chain.
INV_NoFalseRefusal == phase = "rejected" => ~Valid
\* Depth analysis computes each shared body once.
INV_DepthOnce == \A body \in {1, 2} : depthCounts[body] <= 1
\* Execution expands each included body at most once.
INV_ExpandedOnce == \A body \in {1, 2} : counts[body] <= 1
\* A skipped first occurrence cannot hide a later included occurrence.
INV_IncludedVisible == phase = "done" => visible = {1, 2}
=============================================================================
