------------------------- MODULE PgHavingJoin ---------------------------
\* A clerk pairs people with their orders, groups the pairs by person and shows
\* one page of the groups. Alice has two orders, Bob one and Cara none, and a
\* LEFT JOIN still lists Cara once, with an empty order.
\* To read less, the clerk may apply a WHERE condition while fetching. That is
\* only allowed when the fetch decides the condition as SQL does: a row left on
\* the shelf cannot come back.
\* Rust: crates/database/pg-compat/src/handler/having/join.rs needs_sql, split_where, row,
\* handle_join_having;
\* crates/database/pg-compat/src/handler/query_join.rs applies_to_input, walk_join;
\* crates/database/pg-compat/src/bridge/expr.rs compares_exactly;
\* crates/database/pg-compat/src/handler/having/plan.rs Plan::bind_mode, Plan::finish.
EXTENDS Naturals, Sequences, FiniteSets
\* Every RED configuration names the one rule it breaks; GREEN breaks none.
CONSTANT Bug
\* The WHERE condition, LIMIT, fetched people and orders, pairs still to visit,
\* pairs kept, pairs visited, the page, and whether the query is answered.
VARIABLES where, limit, people, orders, todo, kept, visited, output, phase, read
\* Everything a step may change or must keep.
vars == <<where, limit, people, orders, todo, kept, visited, output, phase, read>>
\* Alice, Bob and Cara, in the order they are stored.
People == {1, 2, 3}
\* Each order names its owner and its amount. Zero stands for "no order".
Orders == {[owner |-> 1, amount |-> 10], [owner |-> 1, amount |-> 20], [owner |-> 2, amount |-> 30]}
\* The empty order a LEFT JOIN pairs Cara with.
None == [owner |-> 0, amount |-> 0]
\* No condition; name LIKE 'A_ice'; amount > 15; amount IS NULL; amount = 21.0.
Conditions == {"none", "pattern", "amount", "missing", "decimal"}
\* What SQL says about a pair. Comparing an empty amount is unknown, so not kept.
Holds(person, order) ==
    CASE where = "none" -> TRUE
      [] where = "pattern" -> person = 1
      [] where = "amount" -> order # None /\ order.amount > 15
      [] where = "missing" -> order = None
      \* Exactly 21, which no order has: 20 is its neighbour, not its equal.
      [] where = "decimal" -> order.amount = 21
\* Conditions applied while fetching. An amount comparison is safe: it also
\* rejects the empty order. A pattern, a null test and a decimal compared with
\* an integer are not; the planted bugs push them anyway.
Pushed == \/ where = "amount"
          \/ where = "pattern" /\ Bug = "push-pattern"
          \/ where = "missing" /\ Bug = "push-null"
          \/ where = "decimal" /\ Bug = "push-decimal"
\* A pushed condition on the orders makes the LEFT JOIN an inner join. The
\* planted bug keeps it a LEFT JOIN and lists people without a matching order.
KeepsUnmatched == ~(Pushed /\ where \in {"amount", "decimal"}) \/ Bug = "keep-left"
\* The clerk starts with empty hands, any condition, and LIMIT 0 or LIMIT 2.
Init == /\ where \in Conditions /\ limit \in {0, 2}
        /\ people = {} /\ orders = {} /\ todo = {} /\ kept = {}
        /\ visited = 0 /\ output = <<>> /\ phase = "fetch" /\ read = FALSE
\* Pairs of the people and orders in hand: a person without orders gets None.
Pairs(ps, os, unmatched) ==
    {<<p, o>> \in ps \X os : o.owner = p}
    \cup {<<p, None>> : p \in {q \in ps : unmatched /\ \A o \in os : o.owner # q}}
\* Fetch both tables, leaving out rows a pushed condition rejects. LIMIT 0 needs
\* no rows at all; the planted bug reads them anyway.
Fetch == /\ phase = "fetch"
         /\ IF limit = 0 /\ Bug # "read-zero"
            THEN /\ phase' = "answer" /\ UNCHANGED <<people, orders, todo>>
                 /\ read' = (Bug = "read-and-discard")
            ELSE \* A fetch reads '_' as an underscore, so a pushed 'A_ice' finds nobody.
                 /\ read' = TRUE
                 /\ people' = IF Pushed /\ where = "pattern" THEN {} ELSE People
                 /\ orders' = {o \in Orders : /\ Pushed /\ where = "amount" => o.amount > 15
                                              \* A fetch rounds a decimal, so 21.0 also finds 20.
                                              /\ Pushed /\ where = "decimal" => o.amount \in {20, 21}
                                              \* No stored order has an empty amount.
                                              /\ ~(Pushed /\ where = "missing")}
                 /\ todo' = Pairs(people', orders', KeepsUnmatched)
                 /\ phase' = "walk"
         /\ UNCHANGED <<where, limit, kept, visited, output>>
\* Visit one pair and keep it if the conditions that were not pushed hold.
Visit == /\ phase = "walk" /\ todo # {}
         /\ \E pair \in todo :
              /\ todo' = todo \ {pair} /\ visited' = visited + 1
              /\ kept' = IF Pushed \/ Holds(pair[1], pair[2]) THEN kept \cup {pair} ELSE kept
         /\ UNCHANGED <<where, limit, people, orders, output, phase, read>>
\* After the last pair, only the page is left to do.
Walked == /\ phase = "walk" /\ todo = {} /\ phase' = "answer"
          /\ UNCHANGED <<where, limit, people, orders, todo, kept, visited, output, read>>
\* The people of these pairs, in stored order: one group each.
Groups(pairs) == SelectSeq(<<1, 2, 3>>, LAMBDA p : \E pair \in pairs : pair[1] = p)
\* The smaller of two numbers.
Least(a, b) == IF a < b THEN a ELSE b
\* Skip `skip` groups, then take at most `take`.
Page(groups, skip, take) == SubSeq(groups, skip + 1, Least(Len(groups), skip + take))
\* (SELECT ... LIMIT n) OFFSET 1 skips one group within the first n groups.
\* One bug skips before counting, the other loses the outer OFFSET.
Finish == /\ phase = "answer" /\ phase' = "done"
          /\ output' = IF Bug = "flat-page" THEN Page(Groups(kept), 1, limit)
                       ELSE IF Bug = "drop-offset" THEN Page(Groups(kept), 0, limit)
                       ELSE Page(Groups(kept), 1, IF limit = 0 THEN 0 ELSE limit - 1)
          /\ UNCHANGED <<where, limit, people, orders, todo, kept, visited, read>>
\* Fetch, visit the pairs one by one, then show the page.
Next == Fetch \/ Visit \/ Walked \/ Finish
\* The pairs SQL keeps: join the whole tables first, then apply WHERE.
SqlPairs == {pair \in Pairs(People, Orders, TRUE) : Holds(pair[1], pair[2])}
\* Applying a condition early never changes which pairs are grouped.
SameRows == phase = "done" /\ limit # 0 => kept = SqlPairs
\* The outer page skips one group of the inner answer.
OnePage == phase = "done" /\ limit # 0 => output = Page(Page(Groups(kept), 0, limit), 1, limit)
\* LIMIT 0 shows nothing and visits nothing.
EmptyPage == phase = "done" /\ limit = 0 => output = <<>> /\ visited = 0
\* Even a discarded read would break the no-read promise.
NoRead == limit = 0 => ~read
\* Keep working until the page is shown.
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
\* Every query is answered in the end.
Answered == <>(phase = "done")
==========================================================================
