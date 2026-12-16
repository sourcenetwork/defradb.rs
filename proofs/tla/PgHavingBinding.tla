---- MODULE PgHavingBinding ----
\* The legacy single-key grouped GraphQL adapter binds an aggregate, then combines comparisons.
\* PgHavingExecution models the expression-slot executor now used for SQL HAVING.
\* A group may be kept only by the comparison the client meant, in the tree
\* the SQL parser built. We do not model parsing SQL text or computing numbers.
\* Rust: crates/database/pg-compat/src/bridge/aggregate.rs parse_having_aggregate, translate_having;
\* crates/database/pg-compat/src/handler/query_aggregate.rs evaluate_having.
EXTENDS Naturals, Sequences, FiniteSets

\* The mode leaves the rules alone or breaks one of them to show why it matters.
CONSTANT Mode
\* Choose a projection, a HAVING aggregate, three comparison results, and the parsed shape.
VARIABLES projection, wanted, results, nested

\* COUNT(*) has its own argument identity, not the name of a column.
\* Two kinds and two column names suffice to distinguish matches from near misses.
Identities == ([kind : {"count", "avg"}, arg : {"discount", "other"}])
              \cup {[kind |-> "count", arg |-> "*"]}

\* Check empty, single, and double projections, with repetitions and both orders.
\* Aliases are gone at this boundary; parentheses around an aggregate or argument
\* have already been peeled, leaving its kind and argument.
Init == /\ projection \in UNION {[1..n -> Identities] : n \in 0..2}
        /\ wanted \in Identities
        \* Check every possible truth assignment to the comparison leaves.
        /\ results \in [1..3 -> BOOLEAN]
        \* Choose whether parentheses put the OR inside the AND.
        /\ nested \in BOOLEAN

\* Each check is a pure decision on these inputs.
Next == UNCHANGED <<projection, wanted, results, nested>>

\* The bridge looks only at projections of the requested kind: the grouped row
\* has only one value per kind, even if two projected arguments differ.
ByKind == SelectSeq(projection, LAMBDA p : p.kind = wanted.kind)

\* Refuse a missing kind, a different argument, or a second projection of that kind.
Binds == IF Len(ByKind) = 0 THEN Mode = "allow-missing"
         ELSE /\ (Len(ByKind) = 1 \/ Mode = "allow-duplicate")
              /\ (Head(ByKind).arg = wanted.arg \/ Mode = "ignore-argument")

\* Count kind occurrences directly by position, so duplicating an identical entry
\* is still ambiguous. There must be exactly one and its whole identity must match.
KindPositions == {i \in DOMAIN projection : projection[i].kind = wanted.kind}
INV_UniqueBinding == Binds <=> /\ Cardinality(KindPositions) = 1
                               /\ \E i \in KindPositions : projection[i] = wanted

\* A parsed leaf names a comparison. Keep the wrapper only in the parsed tree.
A == <<"leaf", 1>>
B == <<"leaf", 2>>
C == <<"leaf", 3>>

\* The parser gives OR(A, AND(B, C)) by default, or AND(OR(A, B), C)
\* when the OR is grouped explicitly. Each broken mode substitutes the other shape.
WithGrouping == IF nested THEN Mode # "drop-parentheses" ELSE Mode = "or-before-and"
Parsed == IF WithGrouping
          THEN <<"and", <<"nested", <<"or", A, B>> >>, C>>
          ELSE <<"or", A, <<"and", B, C>> >>

\* Translation peels the wrapper, but keeps each binary operator and its children.
RECURSIVE Translate(_)
Translate(node) == CASE node[1] = "leaf" -> node
                     [] node[1] = "nested" -> Translate(node[2])
                     [] OTHER -> <<node[1], Translate(node[2]), Translate(node[3])>>

\* Internal nodes evaluate their two children; a leaf reads its comparison result.
RECURSIVE Eval(_)
Eval(node) == IF node[1] = "leaf" THEN results[node[2]]
              ELSE IF node[1] = "and" THEN Eval(node[2]) /\ Eval(node[3])
              ELSE Eval(node[2]) \/ Eval(node[3])

\* Without parentheses, A alone is enough; otherwise both B and C must pass.
INV_AndBeforeOr == ~nested => (Eval(Translate(Parsed)) <=> (results[1] \/ (results[2] /\ results[3])))

\* With the OR in parentheses, C is necessary even when A passes on its own.
INV_Parentheses == nested => (Eval(Translate(Parsed)) <=> ((results[1] \/ results[2]) /\ results[3]))
====
