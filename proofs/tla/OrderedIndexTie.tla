---- MODULE OrderedIndexTie ----
\* Two indexes cover the same equality prefix. One orders the requested page;
\* the other orders background work. Installing them in either order must
\* give the same ordered scan, even on a store upgraded after years of use.
\* Rust: crates/engine/query/src/planner/index_selection/conditions.rs
\* prefer_ordered_sibling. Lean covers the scope and cost guards separately.
EXTENDS Naturals, Sequences
\* The bad planner keeps whichever tied index it saw first.
CONSTANT PreferOrder
\* The catalog is an append-only list here. The reader wants one of the orders.
VARIABLES catalog, wanted, chosen
\* Both orders are possible, with 0 reserved for no selection.
Orders == {1, 2}
\* The state of the installer and reader together.
vars == <<catalog, wanted, chosen>>
\* Start with no indexes and a reader waiting for either order.
Init == /\ catalog = <<>>
        /\ wanted \in Orders
        /\ chosen = 0
\* The next installed index is one we have not installed yet.
Install(i) == /\ i \notin {catalog[j] : j \in DOMAIN catalog}
              /\ catalog' = Append(catalog, i)
              /\ UNCHANGED <<wanted, chosen>>
\* Once both are present the ordinary winner is the first index in the tie.
Plan == /\ Len(catalog) = 2
        /\ chosen = 0
        \* Replace it only when the sibling is the one supplying the order.
        /\ chosen' = IF PreferOrder /\ catalog[2] = wanted THEN catalog[2] ELSE catalog[1]
        /\ UNCHANGED <<catalog, wanted>>
\* Install either missing index, or plan once both exist.
Next == (\E i \in Orders : Install(i)) \/ Plan
\* Once planned, the reader is finished.
Spec == Init /\ [][Next]_vars
\* An installed sibling with the right order never loses to an earlier index.
INV_Ordered == chosen # 0 => chosen = wanted
====
