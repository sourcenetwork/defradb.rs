---- MODULE PgPredicateDepth ----
\* A SQL reader must check the height of both filters and any parentheses
\* before it builds a tree. A later check cannot undo that first step.
\* Rust: crates/database/pg-compat/src/bridge/parser.rs check_depth and parse_tokens.
\* Lean covers the fold inside a clause. Here we start with its measured
\* heights, using two as the small stand-in for the production limit.
EXTENDS Naturals

\* Each red mode changes one part of the admission rule.
CONSTANT Mode
\* Read a WHERE, a HAVING and the deepest grouping, then record the decision.
VARIABLES filterHeight, groupHeight, parens, stage

\* The reader can see values below, on or above the limit.
Init == /\ filterHeight \in 0..3
        \* Group filters are separate expressions.
        /\ groupHeight \in 0..3
        \* Parentheses have an independent bound.
        /\ parens \in 0..3
        \* No syntax tree exists yet.
        /\ stage = "tokens"

\* Test each height independently before handing the tokens to the parser.
Accept == /\ (Mode = "skip-where" \/ filterHeight <= 2)
          \* Do not forget the filter after grouping.
          /\ (Mode = "skip-having" \/ groupHeight <= 2)
          \* Bound the open groups, even without any Boolean operators.
          /\ (Mode = "skip-parens" \/ parens <= 2)
          \* A mutant wrongly charges WHERE and HAVING to the same budget.
          /\ (Mode # "shared" \/ filterHeight + groupHeight <= 2)

\* The decision cannot change the heights read from the tokens.
Next == /\ UNCHANGED <<filterHeight, groupHeight, parens>>
        \* Perform one admission step and then keep its result.
        /\ stage' = IF stage = "tokens"
                    \* The late mutant builds the tree without checking first.
                    THEN IF Mode = "late" \/ Accept THEN "tree" ELSE "error"
                    \* Both refusal and successful admission end this check.
                    ELSE stage

\* A tree is built only if every path and grouping fits.
INV_Bounded == stage = "tree" => (filterHeight <= 2 /\ groupHeight <= 2 /\ parens <= 2)

\* Individually valid expressions never spend one another's allowance.
INV_Independent == stage = "error" => (filterHeight > 2 \/ groupHeight > 2 \/ parens > 2)
====
