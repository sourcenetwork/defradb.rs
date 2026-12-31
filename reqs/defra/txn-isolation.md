# `defra.txn.query-snapshot`: One snapshot from validation through the last fetch

- **Parents:** ["defra.txn"]
- **Scenarios:** ["txn::query_snapshot::a_commit_after_planning_is_invisible_to_every_scan", "txn::query_snapshot::read_only_transactions_hide_later_collection_definitions", "txn::query_snapshot::read_only_catalog_enumeration_and_version_lookup_use_the_snapshot", "txn::query_snapshot::transactional_schema_lookup_honors_the_request_version", "txn::query_snapshot::a_timed_out_query_leaves_no_version_selected", "txn::query_snapshot::selected_metadata_carries_the_policy_of_its_snapshot", "txn::query_snapshot::selected_version_sees_a_patch_only_inside_its_transaction", "txn::query_snapshot::autocommit_validates_against_its_read_turn", "txn::query_snapshot::autocommit_reads_inline_collection_definitions"]

An autocommit query validates and plans against the same read snapshot used by all of its fetches, including later root selections and executed explain. If an indexed query plans with one matching row and a writer commits a second matching row before the first scan opens, both scans in that request still see one row. Dropping the index before that first scan also leaves it available to both selections in the running request. A new request sees both rows without the dropped index.

A read-only transaction opened before `Users` is added rejects `query { Users { name } }` with `Cannot query field "Users" on type "Query".`; Go instead reports `collection not found`. The later collection is absent from both name enumeration and version lookup in that transaction, while collections present at its start remain visible. A fresh request can query `Users`. Existing stores with a collection definition stored directly under its name remain queryable.

In a read-only or writable transaction, `collections_in_txn` returns the version selected in the request context for its own name or collection ID, even if inactive. Other collections resolve as usual. The selected version has the fields `execute_in_txn` sees and carries the policy that governs the collection at the transaction's snapshot. An unknown selection fails with `collection version '<version ID>' not found`. A subsequent request on the same transaction without a selection sees the active version, even if the selected request failed or timed out.

A writable transaction can select the version created by its own uncommitted collection patch for both metadata lookup and execution. After discard, a fresh transaction cannot select that version.

# `defra.txn.isolation`: What a unique index guarantees under concurrent writers

- **Parents:** ["defra.txn"]

On one node, a unique index holds at most one committed document per non-nil value, whether the writers use explicit transactions or autocommit. Any number of documents may hold nil in the indexed field. Without an index nothing is refused: two documents that differ in any field are two documents. What each commit mode reads and validates is in the book's `txn/guarantees.md`.

# `defra.txn.isolation.unique-explicit`: The second explicit commit of a unique value is a conflict

- **Parents:** ["defra.txn.isolation"]
- **Scenarios:** ["txn::unique_isolation::the_second_commit_of_a_unique_value_is_a_conflict", "txn::unique_isolation::the_losers_rerun_is_refused_with_the_unique_code"]

With `type User { name: String @index(unique: true) age: Int }`, two explicit transactions each run `User(filter: {name: {_eq: "alice"}}) { name }` and get `[]`, then transaction 0 runs `add_User(input: {name: "alice", age: 1})` and transaction 1 runs `add_User(input: {name: "alice", age: 2})`. Committing transaction 0 succeeds. Committing transaction 1 fails with `transaction conflict. Please retry` under every client; the commit carries no error code. Afterwards `User { name age }` returns only `{name: "alice", age: 1}`, and `User(docID: <transaction 1's DocID>)` returns `[]`.

# `defra.txn.isolation.unique-explicit-retry`: Running the loser's create again is a unique refusal

- **Parents:** ["defra.txn.isolation"]
- **Scenarios:** ["txn::unique_isolation::the_losers_rerun_is_refused_with_the_unique_code"]

After `defra.txn.isolation.unique-explicit`, running transaction 1's `add_User(input: {name: "alice", age: 2})` again as an autocommit mutation fails with `can not index a doc's field(s) that violates unique index. DocID: <the new document's DocID>, name: alice`, and, through a client that exposes error codes (in-process and the Rust HTTP client), the GraphQL error's `extensions.code` is `UNIQUE_CONSTRAINT_VIOLATION`. Go and the CLI report no code.

# `defra.txn.isolation.unique-autocommit`: A second autocommit create of a unique value is refused

- **Parents:** ["defra.txn.isolation"]
- **Scenarios:** ["index::unique_refusal_code::a_second_autocommit_create_of_a_value_is_refused_and_stores_nothing", "index::unique_refusal_code::a_second_autocommit_create_of_a_value_carries_its_code"]

With `name: String @index(unique: true)` and a stored `{name: "alice", age: 1}`, the autocommit mutation `add_User(input: {name: "alice", age: 2})` fails with `can not index a doc's field(s) that violates unique index. DocID: <the new document's DocID>, name: alice`; the GraphQL error's `extensions.code` is `UNIQUE_CONSTRAINT_VIOLATION` on every client that reports codes. `User { name age }` still returns only `{name: "alice", age: 1}`. An autocommit create that loses a concurrent race to the same value runs again and is refused the same way.

# `defra.txn.isolation.unique-nil`: Nil is outside the unique guarantee

- **Parents:** ["defra.txn.isolation"]
- **Scenarios:** ["txn::unique_isolation::nil_values_are_not_refused", "txn::unique_isolation::a_nil_writers_filter_for_nil_decides_nothing"]

With `name: String @index(unique: true)`, two explicit transactions that run `add_User(input: {age: 1})` and `add_User(input: {age: 2})`, leaving `name` nil, both commit, and a third autocommit `add_User(input: {age: 3})` succeeds. `User(filter: {name: {_eq: null}}) { age }` returns all three documents. An explicit transaction that first runs `User(filter: {name: {_eq: null}}) { age }` (no documents) and then adds `{age: 1}` still commits after an autocommit `add_User(input: {age: 2})`: a filter for nil decides nothing. This requirement covers the nil value only; a nil writer whose transaction filtered for a non-nil value is covered by `txn::unique_filter_read`.

# `defra.txn.isolation.no-index-not-refused`: Without an index, equal values are not refused

- **Parents:** ["defra.txn.isolation"]
- **Scenarios:** ["txn::unique_isolation::without_an_index_both_commit"]

With `type User { name: String age: Int }` and no index, two explicit transactions that each read `User(filter: {name: {_eq: "alice"}}) { name }` as `[]` and then add `{name: "alice", age: 1}` and `{name: "alice", age: 2}` both commit, and `User { name age }` returns both documents. This is a deliberate divergence from Go, which validates the filter scan and fails the second commit with `transaction conflict. Please retry`: a query read decides nothing (AGENTS.md § Reads and writes).

# `defra.txn.isolation.point-read-conflict`: Point reads validate their document at commit

- **Parents:** ["defra.txn.isolation"]
- **Scenarios:** ["txn::point_read_isolation::doc_id_arg_read_conflicts_with_concurrent_update", "txn::point_read_isolation::doc_id_list_arg_read_conflicts_with_concurrent_update", "txn::point_read_isolation::doc_id_eq_filter_read_conflicts_with_concurrent_update", "txn::point_read_isolation::doc_id_eq_filter_with_limit_read_conflicts_with_concurrent_update", "txn::point_read_isolation::doc_id_eq_in_and_filter_read_conflicts_with_concurrent_update", "txn::point_read_isolation::unique_index_eq_filter_read_conflicts_with_concurrent_update", "txn::point_read_isolation::unique_index_eq_filter_read_conflicts_with_concurrent_delete", "txn::point_read_isolation::top_level_aggregate_doc_id_eq_filter_conflicts_with_concurrent_update", "txn::point_read_isolation::unindexed_top_level_count_doc_id_eq_filter_conflicts_with_concurrent_update", "txn::point_read_isolation::unindexed_top_level_sum_doc_id_eq_filter_conflicts_with_concurrent_update", "txn::point_read_isolation::top_level_aggregate_indexed_or_filter_conflicts_with_concurrent_update", "txn::point_read_isolation::group_by_indexed_filter_conflicts_with_concurrent_update", "txn::point_read_isolation::non_indexed_filter_with_indexed_order_conflicts_with_concurrent_update", "txn::point_read_isolation::collection_scan_read_conflicts_with_concurrent_delete", "txn::point_read_isolation::show_deleted_doc_id_eq_read_conflicts_with_concurrent_delete", "txn::point_read_isolation::doc_id_eq_with_json_conjunct_in_and_filter_conflicts_with_concurrent_update", "txn::point_read_isolation::doc_id_eq_with_non_matching_json_conjunct_in_and_filter_conflicts_with_concurrent_update", "txn::point_read_isolation::doc_id_eq_with_nested_and_json_conjunct_conflicts_with_concurrent_update", "txn::point_read_isolation::top_level_count_doc_id_eq_with_json_conjunct_in_and_filter_conflicts_with_concurrent_update", "txn::point_read_isolation::doc_id_eq_with_relation_conjunct_in_and_filter_conflicts_with_concurrent_update"]

In an explicit read-write transaction over `type IsolationProbe { key: String @index(unique: true) n: Int }`, an unindexed `type UnindexedProbe { key: String n: Int }`, `type JsonProbe { key: String meta: JSON n: Int }`, or a related `RelBook`/`RelAuthor` schema holding two documents `<A>` and `<B>`, reading `<A>` by `docID: "<A>"`, `docID: ["<A>"]`, `filter: {_docID: {_eq: "<A>"}}` (flat, with or without `limit: 1`, inside `_and` or nested `_and` alongside scalar, JSON path, or relation conjuncts—whether or not the extra conjunct matches—or inside a top-level `COUNT`/`SUM` aggregate on indexed, unindexed, or JSON-filtered collections), or an index-backed read (`filter: {key: {_eq: "a"}}`, `groupBy` with an indexed filter, a top-level aggregate with an indexed `_or`, or a non-indexed filter with an indexed `order`) and then updating `<B>` fails at commit with `transaction conflict. Please retry` when another transaction concurrently commits an update to `<A>`. Concurrent deletion of `<A>` also conflicts after indexed reads, collection scans (`filter: {n: {_eq: 1}}`), and `showDeleted: true` reads of `<A>`. `<B>` retains its original value.

# `defra.index.unique`: Unique index refusals

- **Parents:** ["defra.index"]

How a write that would put a second document on a unique index value is refused.

# `defra.index.unique.refusal-code`: A unique refusal carries `UNIQUE_CONSTRAINT_VIOLATION`

- **Parents:** ["defra.index.unique"]
- **Scenarios:** ["index::unique_refusal_code::a_create_refused_by_a_unique_index_carries_its_code", "index::unique_refusal_code::an_update_refused_by_a_unique_index_carries_its_code", "index::unique_refusal_code::a_document_add_refused_by_a_unique_index_carries_its_code", "txn::unique_isolation::a_self_colliding_autocommit_update_carries_the_unique_code", "txn::unique_isolation::a_self_colliding_update_in_a_transaction_carries_the_unique_code"]

A GraphQL mutation refused by a unique index reports `extensions.code` `UNIQUE_CONSTRAINT_VIOLATION` beside its message, which is unchanged: `can not index a doc's field(s) that violates unique index. DocID: <writer's DocID>, name: alice` for `add_User`, and `failed to update index: can not index a doc's field(s) that violates unique index. DocID: <writer's DocID>, name: alice. IndexName: User_name_ASC` for an `update_User` that changes `name` to a value another document holds. The REST document API (`POST /collections/User` with `{"name": "alice", "age": 2}`) answers the same refusal with status 409 and the body `{"error": <message>, "code": "UNIQUE_CONSTRAINT_VIOLATION"}`, stores nothing, and the Rust HTTP client returns it as a unique violation with the message unchanged. Go reports no code; the CLI prints only the message, without the `server returned error: ` prefix it printed before this requirement.

# `defra.index.unique.batch-rollback`: A late unique refusal rolls back the whole create list

- **Parents:** ["defra.index.unique"]
- **Scenarios:** ["index::unique_batch_rollback::graphql_add_rolls_back_on_a_late_unique_refusal", "index::unique_batch_rollback::document_add_rolls_back_on_a_late_unique_refusal"]

With `type User { name: String @index(unique: true) age: Int }` and a stored `{name: "Alice", age: 1}`, adding `[{name: "Bob", age: 3}, {name: "Alice", age: 2}]` through either `add_User` or the document API fails with `can not index a doc's field(s) that violates unique index. DocID: <second document's DocID>, name: Alice`. The in-process and Rust HTTP document clients also report `UNIQUE_CONSTRAINT_VIOLATION`.

The full collection and the lookup by name still return only the original Alice with her original DocID and age. No unique index entry remains for Bob: an execution explanation of the lookup by name reports zero `indexFetches` before retry. Retrying the same Bob with `{name: "Carol", age: 4}` succeeds. The lookup for Bob now fetches one index entry. The full collection and each name lookup return the original Alice and the two new users with their returned DocIDs and ages.

# `defra.txn.cooperative-requests`: Queued transaction requests share a worker

- **Parents:** ["defra.txn"]
- **Scenarios:** ["txn::cooperative::queued_requests_let_other_work_run_on_the_transaction_worker"]

On a single worker, a transaction processes a bounded turn of at most 16 ready requests, then yields so other runnable work can proceed. Shorter backlogs may finish before yielding. The transaction still handles each request in arrival order.
