---- MODULE OrderChain ---- \* Model one publisher pair in either insertion order.
\* Publisher names and author names agree, but book titles run the opposite way.
\* Plan each hop, compare two rows, page, and return just the chosen fields.
\* The next request reverses direction. Missing keys must not become ties.
\* Rust: crates/engine/query/src/planner/joins/selection.rs
\* `order_paths`, `collect_synthetic_order_selects`
\* Rust: crates/engine/query/src/planner/joins/child_mapping.rs
\* `enrich_child_scan_mapping_from_order_by`
\* Rust: crates/engine/query/src/planner/joins/sub_joins.rs
\* `apply_relation_sub_joins`
\* Rust: crates/engine/query/src/planner/joins/join_one.rs
\* `assemble_type_join_one`
\* Rust: crates/engine/query/src/plan/orderby.rs
\* `get_field_value_static`, `traverse_nested_value`
\* Rust: crates/engine/query/src/planner/builder/ordering_only.rs
\* `ordering_only_fields`
\* Rust: crates/engine/query/src/runner/query/nested.rs
\* `execute_nested_select_with_planner`
\* Rust: crates/engine/query/src/plan/limit.rs
\* `next`
EXTENDS Integers \* Use numeric ranks for the two rows and positions in the path.
CONSTANT Fault \* Break a single rule, or leave them all intact.
VARIABLES hops, shown, inverse, scan, skip, asc, phase, book, author, key, first, row, visible \* Track one request.
input == <<hops, shown, inverse, scan, skip>> \* Keep these choices for both directions.
work == <<book, author, key, first, row, visible>> \* Steps build the joined key, then page and project.
vars == <<input, asc, phase, work>> \* Every changing part of the model.
Init == /\ hops \in 0..2 \* Sort on publisher, book, or author.
        /\ shown \in 0..3 \* Display none, book, author ID, or the complete path.
        /\ inverse \in BOOLEAN \* Either the publisher or the book owns the link.
        /\ scan \in 0..1 \* Either publisher can appear first in storage.
        /\ skip \in 0..1 \* A one-row page may start at either position.
        /\ asc \in BOOLEAN \* Start with either direction.
        /\ phase = "book" \* Start without joined data.
        /\ book = FALSE /\ author = FALSE /\ key = FALSE \* No join or leaf has run.
        /\ first = -1 /\ row = -1 /\ visible = -1 \* No row has yet been compared or returned.
Book == /\ phase = "book" \* Build or reuse the first join.
        /\ book' = (shown >= 1 \/ (hops >= 1 /\ Fault # "Outer")) \* A hidden book still supplies order fields.
        /\ phase' = "author" \* The next hop is on the book.
        /\ UNCHANGED <<input, asc, author, key, first, row, visible>> \* Only the first join has run.
Author == /\ phase = "author" \* The suffix belongs on the child, even when the book was selected.
          /\ LET forwarded == IF shown = 0 THEN Fault # "Hidden" ELSE Fault # "Partial" \* Either path can lose its suffix.
                 bypass == inverse /\ shown < 2 /\ Fault = "Cache" \* Raw indexed books have no joined author.
             IN author' = (book /\ (shown >= 2 \/ (hops = 2 /\ forwarded /\ ~bypass))) \* Share a selected join or add one.
          /\ phase' = "read" \* The leaf must be accessible before comparing.
          /\ UNCHANGED <<input, asc, book, key, first, row, visible>> \* Keep the book available.
Read == /\ phase = "read" \* Determine whether both rows have their ordering key.
        /\ key' = CASE hops = 0 -> Fault # "Scalar" \* Read a local field directly.
                     [] hops = 1 -> book \* Only the first join is needed.
                     [] OTHER -> author /\ (shown = 3 \/ Fault # "Leaf" \/ shown # 2) \* Keep a hidden leaf on a selected author.
        /\ phase' = "sort" \* Do not prune the key yet.
        /\ UNCHANGED <<input, asc, book, author, first, row, visible>> \* Reading a key does not page.
Sort == /\ phase = "sort" \* Compare the rows in the requested direction.
        /\ LET low == IF hops = 1 /\ Fault # "OneHop" THEN 1 ELSE 0 \* Painted House comes before Theif Lord.
             IN first' = IF ~key THEN scan ELSE IF asc \/ Fault = "Direction" THEN low ELSE 1-low \* Missing keys preserve scan order.
        /\ phase' = "page" \* The sort result is now stable.
        /\ UNCHANGED <<input, asc, book, author, key, row, visible>> \* Do not yet discard a row.
Take == /\ phase = "page" \* Choose the first or second row.
        /\ LET start == IF Fault = "Page" THEN scan ELSE first \* Normally consume the sorted stream.
             IN row' = IF skip = 0 THEN start ELSE 1-start \* Offset one skips the leading row.
        /\ phase' = "render" \* Only the page reaches the response.
        /\ UNCHANGED <<input, asc, book, author, key, first, visible>> \* Keep the sort order for comparison.
Render == /\ phase = "render" \* Strip the first missing field from a materialized path.
          /\ LET depth == IF hops = 2 /\ key THEN 3 ELSE IF author THEN 2 ELSE IF book THEN 1 ELSE 0 \* Depth available to display.
                 leak == CASE shown = 0 -> Fault = "BookHidden" \* A missing book hides everything under it.
                           [] shown = 1 -> Fault = "AuthorHidden" \* A displayed book need not show an author.
                           [] OTHER -> Fault = "NameHidden" \* An author ID need not reveal a name.
             IN visible' = IF shown = 3 /\ Fault = "Keep" THEN 2 ELSE IF leak /\ depth > shown THEN depth ELSE shown \* Keep only selected levels.
          /\ phase' = "done" \* The caller sees the projection now.
          /\ UNCHANGED <<input, asc, book, author, key, first, row>> \* Projection never rearranges the page.
Reverse == /\ phase = "done" \* Start a fresh request over the same documents.
           /\ asc' = ~asc \* Check both ascending-to-descending and the reverse.
           /\ phase' = "book" \* Rebuild the joins for this request.
           /\ book' = FALSE /\ author' = FALSE /\ key' = FALSE \* Start the joins from scratch.
           /\ first' = -1 /\ row' = -1 /\ visible' = -1 \* Discard all prior answers.
           /\ UNCHANGED input \* Change no other part of the request.
Next == Book \/ Author \/ Read \/ Sort \/ Take \/ Render \/ Reverse \* Advance one stage at a time.
Spec == Init /\ [][Next]_vars \* Start with any input and follow the plan.
Expected == IF asc = (hops # 1) THEN 0 ELSE 1 \* New has the earlier name and later book title.
Correct == phase = "done" => first = Expected \* Neither projection nor insertion order may introduce ties.
Outer == (hops = 2 /\ shown = 0) => Correct \* A missing book selection still sorts by author.
Hidden == (hops = 2 /\ shown = 0 /\ ~inverse) => Correct \* A synthetic book must join its author.
Partial == (hops = 2 /\ shown = 1) => Correct \* Showing a book alone still joins the author.
Leaf == (hops = 2 /\ shown = 2) => Correct \* Showing just the author ID must not suppress the key.
Cache == (hops = 2 /\ inverse) => Correct \* An inverse lookup must preserve the subjoin.
Scalar == hops = 0 => Correct \* Publisher ordering needs no join.
OneHop == hops = 1 => Correct \* The book title, not a publisher name, sorts the one-hop case.
Direction == ~asc => Correct \* A descending request reverses unequal names.
Page == phase = "done" => row = (IF skip = 0 THEN Expected ELSE 1-Expected) \* Both pages use sorted positions.
BookHidden == phase = "done" /\ shown = 0 => visible = 0 \* Never return an unselected book.
AuthorHidden == phase = "done" /\ shown = 1 => visible = 1 \* Never return an unselected author.
NameHidden == phase = "done" /\ shown = 2 => visible = 2 \* Never add a name to an ID-only response.
Keep == phase = "done" /\ shown = 3 => visible = 3 \* Preserve a requested name.
==== \* End of the chain model.
