----------------------- MODULE SubscriptionRootMemo -----------------------
\* Two root paths reach the same fragment: first shallow, then equally or
\* more deeply. Its AST is visited once, but every path checks its suffix and
\* counts its roots again, as the query parser's expansion does.
\* Rust: subscription/root_fields.rs collect_root_fields and single_root_field;
\* subscription.rs scope_root_selection, operation_kind.rs transport routing.
EXTENDS Naturals, Sequences
\* RED removes one protection at a time.
CONSTANT Bypass
\* Keep the suffix, later path, budget, root count, cache and work counters.
VARIABLES suffix, later, limit, roots, step, expanded, count, clones, refused
\* Both paths select the same fragment containing one or two field AST nodes.
Init == /\ suffix \in 0..1 /\ later \in 1..2 /\ limit \in 1..3
        /\ roots \in 1..2 /\ step = 0 /\ expanded = 0 /\ count = 0
        /\ clones = 0 /\ refused = FALSE
\* Visit a path in order, checking cached suffix depth even on the second path.
Visit == /\ step < 2 /\ ~refused
         /\ LET depth == IF step = 0 THEN 1 ELSE later IN
            /\ refused' = IF step = 1 /\ Bypass = "suffix" THEN FALSE
                          ELSE depth + suffix > limit
            /\ expanded' = expanded + IF step = 0 \/ Bypass = "memo" THEN 1 ELSE 0
            \* A memo hit adds the fragment's roots again; the dedup bug adds nothing.
            /\ count' = count + IF step = 0 \/ Bypass /= "dedup" THEN roots ELSE 0
         /\ step' = step + 1 /\ UNCHANGED <<suffix, later, limit, roots, clones>>
\* Only event scoping owns a field, and only after a singleton success.
Finish == /\ step = 2 /\ step' = 3
          /\ clones' = IF ~refused /\ (count = 1 \/ Bypass = "clone") THEN count ELSE 0
          /\ UNCHANGED <<suffix, later, limit, roots, expanded, count, refused>>
\* Idle steps cannot change an outcome.
Spec == Init /\ [][Visit \/ Finish]_<<suffix, later, limit, roots, step, expanded, count, clones, refused>>
\* Repeated DAG edges cannot expand the same fragment AST twice.
BoundedWork == expanded <= 1
\* Every path to the fragment counts its roots, so routing agrees with the parser.
CountEveryPath == step >= 2 /\ ~refused => count = 2 * roots
\* The later path still observes the named-spread budget.
CachedDepth == step >= 2 /\ ~refused => later + suffix <= limit
\* A rejected multi-root selection never clones its payloads (two paths always repeat).
CloneSingleton == clones <= 1
=============================================================================
