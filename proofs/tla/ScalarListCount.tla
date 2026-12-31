---- MODULE ScalarListCount ----
\* A reader filters rows by length. Some rows have no list, a list may have
\* blank slots, and an element index can help with _any but cannot tell length.
\* An array of objects instead keeps its old search for a property named _count.
\* Rust: crates/engine/query/src/mapper/filter/op.rs FilterOp::parse, value_operator, has_nested_fields
\* Rust: crates/engine/query/src/mapper/filter/json_match.rs matches_json_object_at_depth
\* Rust: crates/engine/query/src/mapper/filter/filter_impl.rs Filter::eval_conditions
\* Rust: crates/engine/query/src/mapper/filter/eval/operators.rs eval_op, eval_conditions_on_value
\* Rust: crates/engine/query/src/planner/index_selection/types.rs FieldCondition::parse_with_path
EXTENDS Naturals, Sequences, FiniteSets  \* We use numbers, lists and the size of a set.

CONSTANT Fault  \* A configuration selects normal filtering or one broken rule.
VARIABLE answers  \* Each query's set of returned row names.
VARIABLE read  \* Distinguish an empty result from a query not yet run.

\* A zero slot stands for an explicit null; no real element is zero.
Lists == [empty |-> <<>>, pair |-> <<7, 8>>, blank |-> <<0, 7>>, one |-> <<7>>, repeat |-> <<9, 9>>]
Rows == DOMAIN Lists \cup {"absent", "objects", "book"}  \* Include both a list of objects and a joined book.
Queries == {"two", "zero", "positive", "belowOne", "three", "seven", "both"}  \* The last query also requires an element equal to 7.

\* Each query applies an integer comparison to the number it receives.
Pass(q, n) == CASE q \in {"two", "both"} -> n = 2  \* Ask for exactly two slots.
                [] q = "zero" -> n = 0  \* Select only an empty list.
                [] q = "positive" -> n > 0  \* Select nonempty lists.
                [] q = "belowOne" -> n < 1  \* Select an empty list by range.
                [] q = "three" -> n = 3  \* No list is this long.
                [] OTHER -> n = 7  \* Only an object property has this value.

\* A scalar list has a length, not a child document to inspect.
Count(q, xs) ==  \* Apply the integer test to the list as a whole.
  /\ Fault # "Relation"  \* The old relation search finds no object in a scalar list.
  /\ IF Fault = "Index"  \* An element index contains values, not lengths.
     THEN \E i \in DOMAIN xs : Pass(q, xs[i])  \* Plant the bug of testing one element instead.
     ELSE Pass(q, IF Fault = "DropNull"  \* A faulty reader skips blanks.
                  THEN Cardinality({i \in DOMAIN xs : xs[i] # 0})  \* Count only filled slots.
                  ELSE Len(xs))  \* The real reader includes every slot.

\* The field's shape determines which question the reader asks.
Match(q, r) ==  \* Decide whether row r belongs in the answer to query q.
  IF r = "absent" THEN Fault = "NullIsEmpty" /\ Pass(q, 0)  \* Only a faulty reader counts a missing list as empty.
  ELSE IF r = "book" THEN Fault # "Aggregate" /\ Pass(q, 7)  \* Treating a joined object's property as a list operator would miss the book.
  ELSE IF r = "objects" THEN  \* Search for the named property, not the number of objects.
    IF Fault = "Objects" THEN Pass(q, 2) ELSE \E n \in {7, 8} : Pass(q, n)  \* Either object's property can match.
  ELSE /\ Count(q, Lists[r])  \* A present list must pass the length test.
       /\ (q # "both" \/ Fault = "LoseAny" \/ \E i \in DOMAIN Lists[r] : Lists[r][i] = 7)  \* Keep the sibling element test too.

Init == /\ read = FALSE  \* The reader has not started.
        /\ answers = [q \in Queries |-> {}]  \* No rows have been returned yet.
Read == /\ read' = TRUE  \* Record the first or a later read.
        /\ answers' = [q \in Queries |-> {r \in Rows : Match(q, r)}]  \* Run each query over the same rows.
Spec == Init /\ [][Read]_<<answers, read>>  \* Repeating a read never changes the stored rows.

\* Once a query runs, it must return exactly the independently listed rows.
Expected == [two |-> {"pair", "blank", "repeat"}, zero |-> {"empty"},  \* Length includes blanks and repeats.
             positive |-> {"pair", "blank", "repeat", "one", "objects", "book"},  \* The property on the book is positive too.
             belowOne |-> {"empty"}, three |-> {}, seven |-> {"objects", "book"},  \* A property, not a list length.
             both |-> {"pair", "blank"}]  \* The repeated nines have length two but contain no seven.

\* The first read and every later read must agree with the expected rows for every query.
INV_ExactAnswers == read => answers = Expected  \* Compare all the returned sets after a read.
====
