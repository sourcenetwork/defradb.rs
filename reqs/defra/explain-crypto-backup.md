# `go.explain.errors`: Invalid explain requests are rejected by GraphQL validation

- **Parents:** ["go.explain"]
- **Scenarios:** ["explain.debug.debug-explain-mutation-request-with-delete-having-no-sub-selection", "explain.debug.debug-explain-request-where-parent-is-ordered-by-its-related-child", "explain.default.default-explain-mutation-request-with-delete-having-no-sub-selection", "explain.default.default-explain-on-wrong-field-directive-bad-usage", "explain.default.default-explain-request-where-parent-is-ordered-by-its-related-child", "explain.default.invalid-explain-request-type-returns-error", "explain.execute.execute-explain-request-where-parent-field-is-ordered-by-child-field", "explain::simple::with_invalid_request::execute_explain_reports_a_run_time_failure_in_execution_errors"]

`@explain` on a field instead of the operation fails with `Directive "explain" may not be used on FIELD.`; `@explain(type: invalid)` fails with `Argument "type" has invalid value invalid.\nExpected type "ExplainType", found invalid.`; an explained `delete_Author(docID: [...])` with no sub-selection fails with `Field "delete_Author" of type "[Author]" must have a sub selection.`; ordering a parent by a one-to-many child (`order: {articles: {name: ASC}}`) fails with `Argument "order" has invalid value {articles: {name: ASC}}.\nIn field "articles": Unknown field.` in default, debug and execute modes.

An explained request is validated exactly as the request would be when run, in every explain type, and fails with the same top-level error instead of returning a plan (or, for `execute`, an `executionErrors` entry): an unknown filter field such as `Book(filter: {author: {name: {_like: "%vid%"}}})` fails with `Argument "filter" has invalid value {author: {name: {_like: "%vid%"}}}.\nIn field "author": Unknown field.`, also as an explained `update_Book` filter; an unknown filter operator fails with `In field "genre": In field "_eqq": Unknown field.`; selecting a field the collection does not define fails with `Cannot query field "author" on type "Book".`; a sub-selection on a scalar fails with `Field "title" of type "String!" must not have a sub selection.`; and an aggregate argument naming no field of the type, such as `COUNT(missing: {})` on `Publisher`, fails with `Unknown argument "missing" on field "COUNT" of type "Publisher".`. An `execute` explain reports in `executionErrors` only a failure of a request that passed validation and then ran: `Users(filter: {Custom: {_gt: false}})` on a `JSON` field validates and then fails while its plan scans, returning `executionSuccess: false`, an empty `operationNode`, and `unexpected type. Property: condition, Actual: bool` as the only `executionErrors` entry.

# `go.explain.execute.scan`: Scan counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-query-deleted-docs", "explain.execute.execute-explain-request-with-all-documents-matching", "explain.execute.execute-explain-request-with-documents-but-no-matches", "explain.execute.execute-explain-request-with-no-documents", "explain.execute.execute-explain-request-with-some-documents-matching"]

With no docs, all docs matching, some matching, or none matching a filter, `selectNode` reports `iterations` (rows + 1) and `filterMatches`, and `scanNode` reports `iterations`, `docFetches`, `fieldFetches` and `indexFetches: 0`; `showDeleted: true` counts deleted documents too.

# `go.explain.execute.mutation`: Mutation counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-mutation-request-with-add", "explain.execute.execute-explain-mutation-request-with-delete-using-filter", "explain.execute.execute-explain-mutation-request-with-delete-using-id", "explain.execute.execute-explain-mutation-request-with-update-using-filter", "explain.execute.execute-explain-mutation-request-with-update-using-i-ds", "explain.execute.execute-explain-mutation-request-with-upsert-and-matching-filter-succeeds", "explain.execute.execute-explain-mutation-request-with-upsert-and-no-matching-filter-succeeds"]
- **Go-Bug-Suspect:** "'upsert_ContactAddress' whose filter matches one of two documents reports 'selectNode{iterations: 4, filterMatches: 2}', counting the matched document twice."

Explained `add_`, `delete_` (by docID or filter), `update_` (by docIDs or filter) and `upsert_` (matching or not) run the mutation and report the counts of the mutation node's inner select and scan.

# `go.explain.execute.dagscan`: Commit scan counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-commits-dag-scan"]

`_commits(docID: ...)` under execute explain reports `dagScanNode` iteration counts and the select node's `filterMatches` for the document's commits.

# `go.explain.execute.shaping`: Group, limit and order counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-request-with-both-limit-and-offset-on-parent", "explain.execute.execute-explain-request-with-both-limit-and-offset-on-parent-and-limit-on-child", "explain.execute.execute-explain-request-with-group", "explain.execute.execute-explain-request-with-multi-order-fields-on-parent", "explain.execute.execute-explain-request-with-order-field-on-both-parent-and-child", "explain.execute.execute-explain-request-with-order-field-on-child", "explain.execute.execute-explain-request-with-order-field-on-parent", "explain.execute.execute-explain-request-with-subquery-order-by-nested-relation-field", "explain.execute.execute-explain-request-with-subquery-order-by-nested-relation-field-asc"]

`groupBy`, parent and child `limit`/`offset`, and parent, child and nested-relation `order` report counters on the `groupNode`, `limitNode` and `orderNode` and the scans below them.

# `go.explain.execute.aggregate`: Aggregate counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-average-request-on-array-field", "explain.execute.execute-explain-request-max-of-related-one-to-many-field-succeeds", "explain.execute.execute-explain-request-min-of-related-one-to-many-field-succeeds", "explain.execute.execute-explain-request-sum-of-related-one-to-many-field", "explain.execute.execute-explain-request-with-count-on-one-to-many-relation", "explain.execute.execute-explain-request-with-max-of-inline-array-field-succeeds", "explain.execute.execute-explain-request-with-min-of-inline-array-field-succeeds", "explain.execute.execute-explain-request-with-sum-of-inline-array-field", "explain.execute.execute-explain-top-level-average-request", "explain.execute.execute-explain-top-level-count-request", "explain.execute.execute-explain-top-level-sum-request", "explain.execute.explain-explain-average-request-on-joined-field"]

Top-level `COUNT`/`SUM`/`AVG`, and `COUNT`/`SUM`/`AVG`/`MIN`/`MAX` over inline arrays and one-to-many relations, report iteration counts on the aggregate nodes and the fetch counters of the scans and joins below.

# `go.explain.execute.join`: Join counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-request-with-a-one-to-one-join", "explain.execute.execute-explain-with-multiple-one-to-one-joins", "explain.execute.execute-explain-with-one-to-one-join-from-secondary-side-should-include-index", "explain.execute.execute-explain-with-two-level-deep-nested-joins"]

One-to-one joins (single, two in parallel, two levels deep, and from the secondary side) report `typeIndexJoin` iterations and the fetch counters of both sides; joining from the secondary side reports `indexFetches` from the relation index.

# `go.explain.execute.index`: Index fetch counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-with-index-on-filter", "explain.execute.execute-explain-with-index-on-order", "explain.execute.execute-explain-with-index-on-relation-order", "explain.execute.execute-explain-with-index-on-subquery-nested-relation-order"]

With `@index` on `age`, filtering `age: {_eq: 30}` over three docs reports `scanNode{iterations: 3, docFetches: 2, fieldFetches: 4, indexFetches: 2}`; ordering by the indexed field, by an indexed relation field with `@exhaustive`, and a child ordered by an indexed related field report index fetches instead of a sort.

# `defra.explain.execute.permission`: Execute explain counts documents after filtering and document ACP

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.acp.execute_explain_counts_only_documents_the_caller_may_read", "explain.execute.acp.execute_explain_filtered_empty_keeps_the_scan_counters", "explain.execute.acp_mutation.execute_explain_refuses_unpermitted_updates_and_deletes", "explain.execute.acp_mutation.execute_explain_bypass_admin_updates_the_document", "explain.execute.acp_mutation.plain_mutation_bypass_admin_updates_and_deletes_the_document", "explain.execute.acp_owner.execute_explain_owner_keeps_ordinary_scan_counters", "explain.execute.acp_transaction.execute_explain_bypass_admin_updates_in_its_transaction", "explain.execute.acp_transaction.execute_explain_mutation_stays_in_its_discarded_transaction", "explain.execute.acp_transaction.execute_explain_query_bypass_admin_keeps_its_counters", "acp::dac::relation_filters::an_indexed_one_to_many_filter_explains_only_readable_child_reads"]

For a policy-backed collection, `@explain(type: execute)` reports `filterMatches`, `docFetches`, `fieldFetches`, `indexFetches` and scan `iterations` after the permission filter drops documents that matched the request filter and that document ACP hides. A caller with no relation to the only matching document sees zero matches and fetches; a caller whose request filter rejects every document still reports what the scan read. A one-to-many join over a policy-backed related collection counts the readable children its child plans read, including the index plan that decides a relation filter, and not the reads of children the caller may not read. An authenticated caller with the request's DAC bypass sees the document, its ordinary counters, and may read it or update or delete it through both plain and explained operations. An autocommit explained mutation runs as one batch attempt, so its DAC bypass and document checks use the attempt's transaction; an explained query or mutation in an explicit transaction uses that transaction and its bypass, and a mutation is discarded with it.

# `defra.explain.execute.stored_field_fetches`: `fieldFetches` counts every stored field of a document a scan reads

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["query::unselected_fields::explain_counts_every_stored_field_of_a_partly_selected_document"]

`fieldFetches` is the number of fields stored in the documents a scan read, as Go counts the key-value pairs it fetched, whether or not the query selects them: a `Memory { memory user_id embedding }` collection selecting only `user_id` over three documents reports `docFetches: 3` and `fieldFetches: 9`. A scan that decodes only the fields its query uses reports the same count.

# `defra.explain.index_name`: Index scans name their index in Rust plans

- **Parents:** ["defra"]
- **Scenarios:** ["explain.execute.index_name.a_rust_index_scan_names_its_index", "explain.execute.index_name.a_rust_direct_relation_lookup_names_its_index"]

The Rust execution explain includes `indexName` on an index-backed `scanNode`. A direct foreign-key lookup names the index it uses; otherwise the child scan retains its index name. This is a deliberate Rust-only addition to the Go execute-explain shape.

# `defra.explain.execute.vector_index_fetches`: A routed vector search counts the index entries it reads

- **Parents:** ["defra"]
- **Scenarios:** ["explain.execute.vector_index_fetches.hnsw_search_counts_its_reads", "explain.execute.vector_index_fetches.flat_search_counts_its_reads", "explain.execute.vector_index_fetches.ivfflat_search_counts_its_reads", "explain.execute.vector_index_fetches.ivfpq_search_counts_its_reads", "explain.execute.vector_index_fetches.ssg_search_counts_its_reads", "explain.execute.vector_index_fetches.diskann_search_counts_its_reads", "query.simple.query-simple-with-similarity-on-vector-index-returns-k-nearest"]

For a query routed to a vector index (`User(order: {_alias: {sim: DESC}}, limit: k)` selecting `sim: SIMILARITY(vector: {...})` on a field with `@index(vector: ...)`), `@explain(type: execute)` reports on the routed `scanNode` an `indexFetches` equal to the number of vector-index entries the search read from storage (graph nodes, inverted-list entries, codebooks, the index's metadata and pending entries), summed over every widening pass, the way a scalar index counts each entry it reads. With eight indexed documents and `limit: 2` it is at least 2 for every algorithm (`hnsw`, `flat`, `ivfflat`, `ivfpq`, `ssg`, `diskann`), and a larger page that needs more widening passes reports the reads from every pass. An empty index's failed advisory-metadata read and ordinary-metadata fallback count two fetches even though the scan falls back and does not name the index as serving the page. For a routed read under a document policy or app read validator, the permission filter redacts `indexFetches` to the entries of the rows the read check let through, as it does the scan's other counters; an unrouted protected read subtracts hidden reads as before. Go reports 1 for the whole search; the count is a measurement only and changes no query result. Plan explain (default and `simple`) does not report `indexFetches`.

# `go.explain.execute.orphan`: Orphan node counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-with-orphan-node-with-primary-parent-reports-metrics", "explain.execute.execute-explain-with-orphan-node-with-secondary-parent-reports-metrics"]

With `@exhaustive` and ordering by a relation field, the `orphanNode` reports `iterations`, `docFetches`, `fieldFetches` and `indexFetches` for both the primary-parent and secondary-parent paths.

# `go.explain.execute.similarity`: Similarity counters

- **Parents:** ["go.explain.execute"]
- **Scenarios:** ["explain.execute.execute-explain-request-with-similarity"]

`SIMILARITY(pointsList: {vector: [1, 2, 0]})` reports `similarityNode` iterations above the select and scan counters.

# `go.explain.default.basic`: Plain select plan

- **Parents:** ["go.explain.default"]
- **Scenarios:** ["explain.default.default-explain-request-with-full-basic-graph", "explain.default.default-explain-with-alias", "explain.simple.simple-explain-request"]

`query @explain { Author { name age } }` (and the same with `@explain(type: simple)` or with aliased fields) returns exactly `selectTopNode > selectNode{docID: nil, filter: nil} > scanNode{filter: nil, collectionName: "Author", collectionID: <CID>, prefixes: ["/3"]}`.

# `go.explain.default.mutation.delete`: Delete plan nodes

- **Parents:** ["go.explain.default.mutation"]
- **Scenarios:** ["explain.default.default-explain-mutation-request-with-delete-using-filter", "explain.default.default-explain-mutation-request-with-delete-using-filter-and-ids", "explain.default.default-explain-mutation-request-with-delete-using-filter-to-match-everything", "explain.default.default-explain-mutation-request-with-delete-using-id", "explain.default.default-explain-mutation-request-with-delete-using-ids", "explain.default.default-explain-mutation-request-with-delete-using-no-ids"]
- **Go-Bug-Suspect:** "'delete_Author(docID: [])' is explained with 'docID: []' and a scan over the whole collection prefix '/3', so an empty docID list appears to mean 'all documents' rather than 'none'."

`delete_Author` under `@explain` returns a `deleteNode` whose `filter` and `docID` attributes echo the arguments (a single docID is shown as a one-element list) over a `scanNode` for the collection; the scan carries the filter and is limited to the requested docIDs. Two empty arguments differ: `filter: {}` is shown as `filter: null` on both nodes, and `docID: []` is shown as `docID: []` with a scan over the whole collection prefix.

# `go.explain.default.mutation.update`: Update plan nodes

- **Parents:** ["go.explain.default.mutation"]
- **Scenarios:** ["explain.default.default-explain-mutation-request-with-update-using-boolean-filter", "explain.default.default-explain-mutation-request-with-update-using-id", "explain.default.default-explain-mutation-request-with-update-using-ids", "explain.default.default-explain-mutation-request-with-update-using-ids-and-filter"]

`update_Author(filter|docID, input)` under `@explain` returns an `updateNode` with `filter`, `docID` (list) and `input` attributes over a `scanNode` that carries the filter and is limited to the given docIDs.

# `go.explain.default.dagscan`: Commit query plan

- **Parents:** ["go.explain.default"]
- **Scenarios:** ["explain.default.default-explain-commits-dag-scan-query-op", "explain.default.default-explain-commits-dag-scan-query-op-without-field"]

`_commits(docID: ..., filter: {fieldName: ...})` under `@explain` returns a `dagScanNode` whose `cid` is nil and whose `prefixes` name the document (and the field, when filtered by `fieldName`).

# `go.explain.default.filter`: Filter pushdown into the scan

- **Parents:** ["go.explain.default"]
- **Scenarios:** ["explain.default.default-explain-request-with-greater-than-filter", "explain.default.default-explain-request-with-integer-equal-filter", "explain.default.default-explain-request-with-json-equal-filter-succeeds", "explain.default.default-explain-request-with-logical-compound-and-filter", "explain.default.default-explain-request-with-logical-compound-or-filter", "explain.default.default-explain-request-with-match-inside-list", "explain.default.default-explain-request-with-string-equal-filter", "explain::default::filter_applied_once::explain_filter_with_order_and_limit_is_applied_only_at_the_scan"]

A collection `filter` (string or integer `_eq`, `_gt`, `_and`, `_or`, `_in`, a JSON `_eq` on an object) appears verbatim as the `filter` attribute of the `scanNode`, with the collection prefix in `prefixes`. The filter is applied once, at the scan: the `selectNode` above it shows `filter: null`, also when the request adds an `order` and a `limit`.

# `go.explain.default.docid`: DocID selection

- **Parents:** ["go.explain.default"]
- **Scenarios:** ["explain.default.default-explain-request-with-doc-i-ds-filter-using-multiple-but-duplicate-i-ds", "explain.default.default-explain-request-with-doc-i-ds-filter-using-multiple-unique-i-ds", "explain.default.default-explain-request-with-doc-i-ds-filter-using-one-id", "explain.default.default-explain-request-with-doc-id-filter", "explain.default.default-explain-request-with-matching-id-filter"]

`docID: "..."` or `docID: [...]` (duplicates kept as given) is shown on the `selectNode` as a docID list with an empty-prefix `scanNode`; filtering on `_docID: {_eq: ...}` instead stays a scan `filter`.

# `go.explain.default.index`: Indexed filter and order plans

- **Parents:** ["go.explain.default"]
- **Scenarios:** ["explain.default.default-explain-with-index-on-filter", "explain.default.default-explain-with-index-on-order", "explain.default.default-explain-with-index-on-subquery-nested-relation-order", "explain.simple.simple-explain-with-index-on-filter", "explain.simple.simple-explain-with-index-on-order", "explain.simple.simple-explain-with-index-on-subquery-nested-relation-order", "explain::default::with_index_shape::indexed_scan_explains_the_selected_index", "explain::default::with_index_shape::go_indexed_scan_explains_the_selected_index", "explain::default::with_index_shape::explain_relation_filter_uses_the_indexed_child_scan", "explain::default::with_index_shape::simple_indexed_scan_reports_no_index_fetches", "explain::default::with_index_shape::go_simple_indexed_scan_reports_no_index_fetches", "explain::simple::index_name::an_age_filter_names_the_age_index", "explain::simple::index_name::ordering_by_age_names_the_age_index"]

On a collection with `@index` on `age`, filtering on or ordering by `age` explains as `selectTopNode > selectNode > scanNode` with no `orderNode`. The plan scan names the collection and shows the selecting filter and root prefix. Rust also includes the selected index (`indexName`, `indexLimit`, `indexOffset`); Go omits those fields. Neither reports `indexFetches`, a runtime count only `execute` explain shows. Ordering a child by an indexed field of a related collection with `limit: 2` puts a `limitNode` but no `orderNode` in the child plan. Holds for default and `simple` types.

# `defra.explain.scenario_shape`: Scenario checks follow a cursor or an all-documents group

- **Parents:** ["go.explain.default.index", "go.explain.execute.scan"]
- **Scenarios:** ["matchers::explain_preserves_cursor_and_all_docs_from_real_plans", "matchers::explain_ignores_attributes_even_if_they_look_like_nodes", "matchers::explain_scan_reads_the_cursor_source"]

A plan with a `cursorNode` or `allDocsNode` must not match an empty plan.
An explain pattern keeps the node and its children but ignores attributes
such as `pageSize`. A target check can still find the scan below the node.
A scan check reads the source counters, not the requested page size. An
attribute with a name ending in `Node` does not by itself identify a child.

# `go.explain.default.group.selection`: Group node attributes for filters and docIDs

- **Parents:** ["go.explain.default.group"]
- **Scenarios:** ["explain.default.default-explain-request-with-doc-i-ds-and-filter-on-parent-group-by", "explain.default.default-explain-request-with-doc-i-ds-on-inner-group-selection", "explain.default.default-explain-request-with-doc-id-on-parent-group-by", "explain.default.default-explain-request-with-filter-on-group-by-parent", "explain.default.default-explain-request-with-filter-on-inner-group-selection", "explain.default.default-explain-request-with-filter-on-parent-group-by-and-inner-group-selection", "explain.default.default-explain-request-with-group-by-on-parent", "explain.default.default-explain-request-with-group-by-two-fields-on-parent"]

`groupBy: [age]` (or two fields) yields a `groupNode{groupByFields, childSelects}`; a parent `filter` or `docID` is pushed to the `scanNode` (`filter`, `prefixes`), while a `filter` or `docID` on the inner `GROUP` selection appears in the `childSelects` entry.

# `go.explain.default.group.limit`: Group plans with limit and offset

- **Parents:** ["go.explain.default.group"]
- **Scenarios:** ["explain.default.default-explain-request-with-limit-and-offset-on-inner-group-selection", "explain.default.default-explain-request-with-limit-and-offset-on-multiple-inner-group-selections", "explain.default.default-explain-request-with-limit-and-offset-on-parent-group-by", "explain.default.default-explain-request-with-limit-on-parent-group-by-and-inner-group-selection"]

`limit`/`offset` on a grouped parent add a `limitNode{limit, offset}` above the `groupNode`; `limit`/`offset` on inner `GROUP` selections (one or several aliased) appear in each `childSelects` entry.

# `go.explain.default.group.order`: Group plans with ordering

- **Parents:** ["go.explain.default.group"]
- **Scenarios:** ["explain.default.default-explain-request-with-ascending-order-on-inner-group-selection", "explain.default.default-explain-request-with-ascending-order-on-parent-group-by", "explain.default.default-explain-request-with-descending-order-on-inner-group-selection", "explain.default.default-explain-request-with-descending-order-on-parent-group-by", "explain.default.default-explain-request-with-order-on-nested-parent-group-by-and-on-nested-parents-inner-group-selection", "explain.default.default-explain-request-with-order-on-parent-group-by-and-on-inner-group-selection"]

`order` on a grouped parent adds an `orderNode{orderings: [{direction, fields}]}`; `order` on an inner `GROUP` (including nested group-bys) appears in the matching `childSelects` entry's `orderBy`.

# `go.explain.default.group.average`: Averages over groups

- **Parents:** ["go.explain.default.group"]
- **Scenarios:** ["explain.default.default-explain-request-with-average-inside-the-inner-group-and-nested-group-by-with-average", "explain.default.default-explain-request-with-average-inside-the-inner-group-on-a-field", "explain.default.default-explain-request-with-average-inside-the-inner-group-on-a-field-and-nested-group-by", "explain.default.default-explain-request-with-group-by-with-average-on-an-inner-field"]

`AVG(GROUP: {field: ...})`, including averages inside nested `GROUP(groupBy: ...)` selections, explain as `averageNode > countNode > sumNode > groupNode`, with `sources` naming the `GROUP` field and child field.

# `go.explain.default.aggregate.top_level`: Top-level aggregates

- **Parents:** ["go.explain.default.aggregate"]
- **Scenarios:** ["explain.default.default-explain-top-level-average-request", "explain.default.default-explain-top-level-average-request-with-filter", "explain.default.default-explain-top-level-count-request", "explain.default.default-explain-top-level-count-request-with-filter", "explain.default.default-explain-top-level-sum-request", "explain.default.default-explain-top-level-sum-request-with-filter", "explain.default.default-explain-with-top-level-max-request-succeeds", "explain.default.default-explain-with-top-level-max-request-with-filter-succeeds", "explain.default.default-explain-with-top-level-min-request-succeeds", "explain.default.default-explain-with-top-level-min-request-with-filter-succeeds"]

`COUNT(Author: {...})`, `SUM`, `AVG`, `MIN` and `MAX(Author: {field: age, filter?})` explain as the aggregate node (`AVG` as `averageNode > countNode > sumNode`) over a `scanNode` of `Author`; the optional filter appears in both the aggregate `sources` and the scan `filter`.

# `go.explain.default.aggregate.inline_array`: Aggregates over inline arrays

- **Parents:** ["go.explain.default.aggregate"]
- **Scenarios:** ["explain.default.default-explain-request-with-average-on-array-field", "explain.default.default-explain-request-with-count-on-inline-array-field", "explain.default.default-explain-request-with-max-on-inline-array-field-child-field-will-be-empty", "explain.default.default-explain-request-with-min-on-inline-array-field-child-field-will-be-empty", "explain.default.default-explain-request-with-sum-on-inline-array-field-child-field-will-be-empty"]

`COUNT`, `SUM`, `AVG`, `MIN` and `MAX(chapterPages: {})` on a `[Int!]` field explain with `sources: [{fieldName: "chapterPages", childFieldName: nil, filter: nil}]` over a plain `scanNode` of `Book`.

# `go.explain.default.aggregate.join`: Aggregates over one-to-many relations

- **Parents:** ["go.explain.default.aggregate"]
- **Scenarios:** ["explain.default.default-explain-request-with-average-on-joined-field", "explain.default.default-explain-request-with-average-on-multiple-joined-fields-with-filter", "explain.default.default-explain-request-with-count-on-one-to-many-joined-field", "explain.default.default-explain-request-with-count-on-one-to-many-joined-field-with-many-sources", "explain.default.default-explain-request-with-max-on-one-to-many-joined-field-succeeds", "explain.default.default-explain-request-with-max-on-one-to-many-joined-field-with-filter-succeeds", "explain.default.default-explain-request-with-max-on-one-to-many-joined-field-with-many-sources-succeeds", "explain.default.default-explain-request-with-min-on-one-to-many-joined-field-succeeds", "explain.default.default-explain-request-with-min-on-one-to-many-joined-field-with-filter-succeeds", "explain.default.default-explain-request-with-min-on-one-to-many-joined-field-with-many-sources-succeeds", "explain.default.default-explain-request-with-sum-on-one-to-many-joined-field", "explain.default.default-explain-request-with-sum-on-one-to-many-joined-field-with-filter", "explain.default.default-explain-request-with-sum-on-one-to-many-joined-field-with-many-sources"]

`COUNT(books: {})`, `SUM`/`AVG`/`MIN`/`MAX(books: {field: pages}, articles: {...})` explain as the aggregate node over a `typeIndexJoin` (`joinType: typeJoinMany`); a source filter appears in `sources`, and several sources produce a `parallelNode` of joins.

# `go.explain.default.aggregate.shared_join`: Aggregate and child selection sharing a join

- **Parents:** ["go.explain.default.aggregate"]
- **Scenarios:** ["explain.default.default-explain-request-one-to-many-with-average-and-child-ne-nil-filter-shares-join-field", "explain.default.default-explain-request-one-to-many-with-count-and-child-filter-does-not-share-join-field", "explain.default.default-explain-request-one-to-many-with-count-with-filter-and-child-filter-shares-join-field"]

When an aggregate over `books` and a `books(filter: ...)` child selection use the same filter (`AVG(books: {field: rating})` with child filter `rating: {_neq: null}`, or `COUNT(books: {filter: {rating: {_neq: null}}})`), the plan has one `typeIndexJoin` under the aggregate; when the filters differ (`COUNT(books: {})` vs a filtered child) the plan has a `parallelNode` with two joins.

# `go.explain.default.join.structure`: Join node shape

- **Parents:** ["go.explain.default.join"]
- **Scenarios:** ["explain.default.default-explain-request-with-a-one-to-many-join", "explain.default.default-explain-request-with-a-one-to-one-join", "explain.default.default-explain-request-with-two-level-deep-nested-joins", "explain.default.default-explain-request-with2-single-joins-and1-many-join"]

A one-to-many child (`articles`) gives `typeIndexJoin{joinType: "typeJoinMany", rootName, subTypeName}` with `root` and `subType` plans; a one-to-one child (`contact`) gives `joinType: "typeJoinOne"`, nested two levels for `contact { address }`; several children give a `parallelNode` of joins.

# `go.explain.default.join.related_filter`: Filters on related fields

- **Parents:** ["go.explain.default.join"]
- **Scenarios:** ["explain.default.default-explain-request-with-many-related-filters", "explain.default.default-explain-request-with-many-related-filters-and-doc-id", "explain.default.default-explain-request-with-related-and-regular-filter", "explain.default.default-explain-request-with-related-and-regular-filter-and-doc-i-ds"]

A parent filter that mixes own fields with related fields (`books: {name: ...}`, `articles: {...}`), optionally with `docID`, keeps the whole filter on the parent `selectNode`, pushes only the own-field part to the parent `scanNode`, and adds one `typeIndexJoin` per related field (a `parallelNode` for several).

# `go.explain.default.limit.parent`: Limit on the root collection

- **Parents:** ["go.explain.default.limit"]
- **Scenarios:** ["explain.default.default-explain-request-with-limit-and-offset", "explain.default.default-explain-request-with-only-limit", "explain.default.default-explain-request-with-only-offset"]

`Author(limit: 2)`, `Author(offset: 2)` and `Author(limit: 3, offset: 1)` explain with `limitNode{limit, offset}` (`limit: nil` when only offset is given) above the `selectNode`.

# `go.explain.default.limit.child`: Limit on related children

- **Parents:** ["go.explain.default.limit"]
- **Scenarios:** ["explain.default.default-explain-request-with-both-limit-and-offset-on-related-child", "explain.default.default-explain-request-with-limit-args-on-parent-and-related-child-with-count", "explain.default.default-explain-request-with-limit-on-related-child-and-both-limit-and-offset-on-parent", "explain.default.default-explain-request-with-only-limit-on-related-child", "explain.default.default-explain-request-with-only-limit-on-related-child-with-count", "explain.default.default-explain-request-with-only-offset-on-related-child"]

`articles(limit: ..., offset: ...)` puts a `limitNode` in the join's `subType` plan, independently of a parent `limitNode`; combined with `COUNT(articles: {})` the plan has a `parallelNode` with the count's join and the limited child join.

# `go.explain.default.order`: Order plans

- **Parents:** ["go.explain.default"]
- **Scenarios:** ["explain.default.default-explain-request-with-ascending-order-on-parent", "explain.default.default-explain-request-with-multi-order-fields-on-parent", "explain.default.default-explain-request-with-order-field-on-parent-and-related-child", "explain.default.default-explain-request-with-order-field-on-related-child"]

`order: {age: ASC}` or a list of orderings on the parent, and `order` on a related child, explain as `orderNode{orderings: [{direction, fields}]}` at the corresponding level.

# `go.explain.debug.scan`: Scan, filter and docID plans

- **Parents:** ["go.explain.debug"]
- **Scenarios:** ["explain.debug.debug-explain-request", "explain.debug.debug-explain-request-with-doc-i-ds-filter-using-multiple-but-duplicate-i-ds", "explain.debug.debug-explain-request-with-doc-i-ds-filter-using-multiple-unique-i-ds", "explain.debug.debug-explain-request-with-doc-i-ds-filter-using-one-id", "explain.debug.debug-explain-request-with-doc-id-filter", "explain.debug.debug-explain-request-with-greater-than-filter", "explain.debug.debug-explain-request-with-integer-equal-filter", "explain.debug.debug-explain-request-with-logical-compound-and-filter", "explain.debug.debug-explain-request-with-logical-compound-or-filter", "explain.debug.debug-explain-request-with-match-inside-list", "explain.debug.debug-explain-request-with-matching-id-filter", "explain.debug.debug-explain-request-with-string-equal-filter"]

Plain selects, collection filters and docID selections explain as `selectTopNode > selectNode > scanNode` with empty node bodies.

# `go.explain.debug.mutation`: Mutation plans

- **Parents:** ["go.explain.debug"]
- **Scenarios:** ["explain.debug.debug-explain-mutation-request-does-not-add-doc-given-duplicate", "explain.debug.debug-explain-mutation-request-with-add", "explain.debug.debug-explain-mutation-request-with-delete-using-filter", "explain.debug.debug-explain-mutation-request-with-delete-using-filter-and-ids", "explain.debug.debug-explain-mutation-request-with-delete-using-filter-to-match-everything", "explain.debug.debug-explain-mutation-request-with-delete-using-id", "explain.debug.debug-explain-mutation-request-with-delete-using-ids", "explain.debug.debug-explain-mutation-request-with-delete-using-no-ids", "explain.debug.debug-explain-mutation-request-with-update-using-boolean-filter", "explain.debug.debug-explain-mutation-request-with-update-using-id", "explain.debug.debug-explain-mutation-request-with-update-using-ids", "explain.debug.debug-explain-mutation-request-with-update-using-ids-and-filter", "explain.debug.debug-explain-mutation-request-with-upsert-succeeds"]

Explained `add_`, `delete_`, `update_` and `upsert_` mutations return `addNode`, `deleteNode > selectTopNode > selectNode > scanNode`, `updateNode > ...` and `upsertNode > ...` respectively, and no document is written.

# `go.explain.debug.dagscan`: Commit query plan

- **Parents:** ["go.explain.debug"]
- **Scenarios:** ["explain.debug.debug-explain-commits-dag-scan-query-op", "explain.debug.debug-explain-commits-dag-scan-query-op-without-field"]

`_commits(docID: ...)` with or without a `fieldName` filter explains as `selectTopNode > selectNode > dagScanNode`.

# `go.explain.debug.group.selection`: Group with filters and docIDs

- **Parents:** ["go.explain.debug.group"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-doc-i-ds-and-filter-on-parent-group-by", "explain.debug.debug-explain-request-with-doc-i-ds-on-inner-group-selection", "explain.debug.debug-explain-request-with-doc-id-on-parent-group-by", "explain.debug.debug-explain-request-with-filter-on-group-by-parent", "explain.debug.debug-explain-request-with-filter-on-inner-group-selection", "explain.debug.debug-explain-request-with-filter-on-parent-group-by-and-inner-group-selection", "explain.debug.debug-explain-request-with-group-by-on-parent", "explain.debug.debug-explain-request-with-group-by-two-fields-on-parent"]

`groupBy` with parent or inner `GROUP` filters and docIDs explains as `selectTopNode > groupNode > selectNode > scanNode`.

# `go.explain.debug.group.limit_order`: Group with limit and order

- **Parents:** ["go.explain.debug.group"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-ascending-order-on-inner-group-selection", "explain.debug.debug-explain-request-with-ascending-order-on-parent-group-by", "explain.debug.debug-explain-request-with-descending-order-on-inner-group-selection", "explain.debug.debug-explain-request-with-descending-order-on-parent-group-by", "explain.debug.debug-explain-request-with-limit-and-offset-on-inner-group-selection", "explain.debug.debug-explain-request-with-limit-and-offset-on-multiple-inner-group-selections", "explain.debug.debug-explain-request-with-limit-and-offset-on-parent-group-by", "explain.debug.debug-explain-request-with-limit-on-parent-group-by-and-inner-group-selection", "explain.debug.debug-explain-request-with-order-on-nested-parent-group-by-and-on-nested-parents-inner-group-selection", "explain.debug.debug-explain-request-with-order-on-parent-group-by-and-on-inner-group-selection"]

Parent `limit`/`order` on a grouped request add `limitNode`/`orderNode` above `groupNode`; the same arguments on inner `GROUP` selections add no extra nodes.

# `go.explain.debug.group.average`: Averages over groups

- **Parents:** ["go.explain.debug.group"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-average-inside-the-inner-group-and-nested-group-by-with-average", "explain.debug.debug-explain-request-with-average-inside-the-inner-group-on-a-field", "explain.debug.debug-explain-request-with-average-inside-the-inner-group-on-a-field-and-nested-group-by", "explain.debug.debug-explain-request-with-group-by-with-average-on-an-inner-field"]

`AVG(GROUP: {field: ...})`, including nested groups, explains as `averageNode > countNode > sumNode > groupNode > selectNode > scanNode`.

# `go.explain.debug.aggregate.top_level`: Top-level aggregates

- **Parents:** ["go.explain.debug.aggregate"]
- **Scenarios:** ["explain.debug.debug-explain-top-level-average-request", "explain.debug.debug-explain-top-level-average-request-with-filter", "explain.debug.debug-explain-top-level-count-request", "explain.debug.debug-explain-top-level-count-request-with-filter", "explain.debug.debug-explain-top-level-max-request-succeeds", "explain.debug.debug-explain-top-level-max-request-with-filter-succeeds", "explain.debug.debug-explain-top-level-min-request-succeeds", "explain.debug.debug-explain-top-level-min-request-with-filter-succeeds", "explain.debug.debug-explain-top-level-sum-request", "explain.debug.debug-explain-top-level-sum-request-with-filter"]

Top-level `COUNT`, `SUM`, `AVG`, `MIN`, `MAX` over `Author`, with or without filter, explain as the aggregate node(s) over `selectNode > scanNode`.

# `go.explain.debug.aggregate.inline_array`: Aggregates over inline arrays

- **Parents:** ["go.explain.debug.aggregate"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-average-on-array-field", "explain.debug.debug-explain-request-with-count-on-inline-array-field", "explain.debug.debug-explain-request-with-max-on-inline-array-field-child-field-will-be-empty", "explain.debug.debug-explain-request-with-min-on-inline-array-field-child-field-will-be-empty", "explain.debug.debug-explain-request-with-sum-on-inline-array-field-child-field-will-be-empty"]

`COUNT`/`SUM`/`AVG`/`MIN`/`MAX(chapterPages: {})` explain as the aggregate node(s) over `selectNode > scanNode` with no join.

# `go.explain.debug.aggregate.join`: Aggregates over relations

- **Parents:** ["go.explain.debug.aggregate"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-average-on-joined-field", "explain.debug.debug-explain-request-with-average-on-multiple-joined-fields-with-filter", "explain.debug.debug-explain-request-with-count-on-one-to-many-joined-field", "explain.debug.debug-explain-request-with-count-on-one-to-many-joined-field-with-many-sources", "explain.debug.debug-explain-request-with-max-on-one-to-many-joined-field-succeeds", "explain.debug.debug-explain-request-with-max-on-one-to-many-joined-field-with-filter-succeeds", "explain.debug.debug-explain-request-with-max-on-one-to-many-joined-field-with-many-sources-succeeds", "explain.debug.debug-explain-request-with-min-on-one-to-many-joined-field-succeeds", "explain.debug.debug-explain-request-with-min-on-one-to-many-joined-field-with-filter-succeeds", "explain.debug.debug-explain-request-with-min-on-one-to-many-joined-field-with-many-sources-succeeds", "explain.debug.debug-explain-request-with-sum-on-one-to-many-joined-field", "explain.debug.debug-explain-request-with-sum-on-one-to-many-joined-field-with-filter", "explain.debug.debug-explain-request-with-sum-on-one-to-many-joined-field-with-many-sources"]

Aggregates over `books`/`articles` explain as the aggregate node(s) over `selectNode > typeIndexJoin > typeJoinMany`, with a `parallelNode` when there are several sources.

# `go.explain.debug.join`: Join plans

- **Parents:** ["go.explain.debug"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-a-one-to-many-join", "explain.debug.debug-explain-request-with-a-one-to-one-join", "explain.debug.debug-explain-request-with-many-related-filters", "explain.debug.debug-explain-request-with-many-related-filters-and-doc-id", "explain.debug.debug-explain-request-with-related-and-regular-filter", "explain.debug.debug-explain-request-with-related-and-regular-filter-and-doc-i-ds", "explain.debug.debug-explain-request-with-two-level-deep-nested-joins", "explain.debug.debug-explain-request-with2-single-joins-and1-many-join"]

Related selections and related-field filters explain as `typeIndexJoin > typeJoinOne|typeJoinMany` with `root` and `subType` subplans, and a `parallelNode` for several joins.

# `go.explain.debug.limit`: Limit plans

- **Parents:** ["go.explain.debug"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-both-limit-and-offset-on-related-child", "explain.debug.debug-explain-request-with-limit-and-offset", "explain.debug.debug-explain-request-with-limit-args-on-parent-and-related-child-with-count", "explain.debug.debug-explain-request-with-limit-on-related-child-and-both-limit-and-offset-on-parent", "explain.debug.debug-explain-request-with-only-limit", "explain.debug.debug-explain-request-with-only-limit-on-related-child", "explain.debug.debug-explain-request-with-only-limit-on-related-child-with-count", "explain.debug.debug-explain-request-with-only-offset", "explain.debug.debug-explain-request-with-only-offset-on-related-child"]

Parent `limit`/`offset` add a `limitNode` under `selectTopNode`; child `limit`/`offset` add a `limitNode` inside the join's `subType`; combined with `COUNT` the plan has a `parallelNode`.

# `go.explain.debug.order`: Order plans

- **Parents:** ["go.explain.debug"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-ascending-order-on-parent", "explain.debug.debug-explain-request-with-multi-order-fields-on-parent", "explain.debug.debug-explain-request-with-order-field-on-parent-and-related-child", "explain.debug.debug-explain-request-with-order-field-on-related-child", "explain.debug.debug-explain-request-with-subquery-order-by-nested-relation-field", "explain.debug.debug-explain-request-with-subquery-order-by-nested-relation-field-asc"]

Parent and child `order` add `orderNode`s; ordering a child by a nested relation field (`published(order: {publisher: {establishedYear: DESC|ASC}}, limit: 2)`) explains with an `orderNode` over a nested one-to-one join inside the child plan.

# `go.explain.debug.index`: Indexed filter and order plans

- **Parents:** ["go.explain.debug"]
- **Scenarios:** ["explain.debug.debug-explain-with-index-on-filter", "explain.debug.debug-explain-with-index-on-order", "explain.debug.debug-explain-with-index-on-subquery-nested-relation-order"]

With `@index` on the filtered or ordered field the debug plan has no `orderNode`; a child ordered by an indexed related field with `limit` has a `limitNode` but no `orderNode`.

# `go.explain.debug.orphan`: Orphan handling when ordering by a relation

- **Parents:** ["go.explain.debug"]
- **Scenarios:** ["explain.debug.debug-explain-request-with-order-by-relation-field-secondary-parent", "explain.debug.debug-explain-request-with-order-by-relation-field-with-index", "explain.debug.debug-explain-request-with-order-by-relation-field-with-index-desc"]

With `@exhaustive`, ordering a primary-side parent by a related field (`Publisher(order: {book: {rating: ASC|DESC}})`) explains as `typeIndexJoin > sequenceNode[orphanNode, typeJoinOne]` (orphans first for ASC, last for DESC); ordering from the secondary side (`Book(order: {publisher: {establishedYear: ASC}})`) explains as `typeIndexJoin > orphanNode > typeJoinOne`.

# `go.encryption.doc.query`: Decrypted reads

- **Parents:** ["go.encryption.doc"]
- **Scenarios:** ["encryption.doc-encryption-with-encryption-on-both-relations-should-fetch-decrypted", "encryption.doc-encryption-with-encryption-on-counter-crdt-should-fetch-decrypted", "encryption.doc-encryption-with-encryption-on-primary-relations-should-fetch-decrypted", "encryption.doc-encryption-with-encryption-on-secondary-relations-should-fetch-decrypted", "encryption.doc-encryption-with-encryption-should-fetch-decrypted"]

Querying an encrypted document returns its plaintext fields, including a `pcounter` field that sums correctly after an update (5 then +3 gives 8), and related documents resolve when either, both or only the primary or secondary side are encrypted.

# `go.encryption.doc.doc_id`: An encrypted document gets Go's docID

- **Parents:** ["go.encryption.doc"]
- **Scenarios:** ["encryption::doc_id::doc_encryption_doc_id_matches_go", "encryption::doc_id::doc_encryption_update_and_delete_composites_match_go"]

A document created with `encrypt: true` gets the docID Go assigns to the same document. Only field commits link an encryption block: the `_C` commit of a create, an update or a delete links none, so its CID, and the docID derived from it, equal Go's. With Go's test key and nonce, `{"name": "John", "age": 21}` in `Users { name: String, age: Int @crdt(type: lww), verified: Boolean }` gets `bae-e1226eb9-e7dc-5185-986b-6236af58b1ed`, and its `_C` commit is `bafyreiagbtfpc23gmdiycsdfkzcks544xe7ud4i7joxwj47bdmmwhdlclm`.

# `go.encryption.doc.new_field`: Encryption of a field an update writes without config

- **Parents:** ["go.encryption.doc"]
- **Scenarios:** ["encryption::new_field::doc_encryption_new_field_on_encrypted_doc_is_encrypted", "encryption::new_field::doc_encryption_new_field_on_partly_encrypted_doc_is_plaintext", "encryption::new_field::doc_encryption_new_field_when_every_written_field_was_listed_is_encrypted", "encryption::new_field::doc_encryption_new_field_on_unencrypted_doc_is_plaintext"]

An update that carries no encryption config encrypts each field it writes the way the field's own history says. A field that already has commits follows its heads: it reuses the key of its first encrypted head, and stays plaintext when none of its heads is encrypted. A field the update writes for the first time is encrypted under a fresh document key only when the document already has at least one field and every one of its fields is encrypted; otherwise it is plaintext. An explicit `encrypt` or `encryptFields` on the update wins over both.

This differs from Go in one way: Go writes a field that has no commits in plaintext (`internal/core/block/store.go`, `addDelta` and `determineBlockEncryption`), so in Go a field an update adds to an `encrypt: true` document is plaintext. Rust encrypts it, and for the same reason encrypts a field an update adds to a document created with `encryptFields` that listed every field it was created with.

# `go.encryption.doc.field_level_update`: An unlisted field stays plaintext on update

- **Parents:** ["go.encryption.doc"]
- **Scenarios:** ["encryption::new_field::doc_encryption_field_level_update_keeps_unlisted_field_plaintext"]

A document created with `encryptFields: [age]` and a plaintext `name` keeps `name` plaintext when an update without config writes it: `_commits(filter: {fieldName: {_eq: "name"}}) { delta }` returns both deltas as plaintext CBOR, and `age` stays encrypted.

# `go.encryption.peer.diverged_versions`: KMS authorisation across diverged branchable versions

- **Parents:** ["go.encryption.peer"]
- **Scenarios:** ["encryption.doc-encryption-branchable-sync-diverged-versions-fails-kmsauth"]
- **Go-Bug-Suspect:** "test is skipped ('t.Skip') for Go issue #4789: KMS authorisation needs the doc's collection version locally, which only the sync being authorised delivers, so Go deadlocks."

Two peers whose `@branchable` collection versions have diverged each create an encrypted doc and sync bidirectionally; each must obtain the other's key and read both docs.

# `go.searchable_encryption.index.patch`: Encrypted indexes are immutable via collection patch

- **Parents:** ["go.searchable_encryption.index"]
- **Scenarios:** ["searchable_encryption.patch-collection-modify-encrypted-index-should-error", "searchable_encryption.patch-collection-new-encrypted-index-should-error", "searchable_encryption.patch-collection-remove-encrypted-index-should-error"]

A collection patch that adds, removes or modifies `/Users/EncryptedIndexes` fails with `collection encrypted indexes cannot be mutated`.

# `defra.searchable_encryption.index.one_answer`: Every client manages encrypted indexes through the same checks

- **Parents:** ["go.searchable_encryption.index"]
- **Scenarios:** ["searchable_encryption::missing_collection::encrypted_index_on_a_missing_collection_is_refused_in_and_outside_a_transaction", "searchable_encryption::missing_collection::a_transaction_cannot_list_encrypted_indexes_for_a_deleted_collection", "searchable_encryption::caller_identity::an_anonymous_caller_cannot_use_the_signing_nodes_identity_in_a_transaction"]

`NewEncryptedIndex`, `ListEncryptedIndexes`, `ListAllEncryptedIndexes` and `DeleteEncryptedIndex` answer the same through the embedded node, FFI, the CLI, the embedded node's HTTP server and the HTTP server `defradb start` runs. In a transaction each runs there, with node access checked in it for the request's caller identity, never the signing node's transaction-owner identity; with none, the caller must hold `get-collection` and then the operation's own permission (`new-encrypted-index`, `list-encrypted-index`, `delete-encrypted-index`), or `list-all-encrypted-index` alone for every collection's listing, and a change commits in a transaction of its own. An anonymous caller inside a transaction owned by the signing node is refused with `not authorized to perform operation. Permission: get-collection` for `NewEncryptedIndex`, `ListEncryptedIndexes` and `DeleteEncryptedIndex`, and with `not authorized to perform operation. Permission: list-all-encrypted-index` for `ListAllEncryptedIndexes`. A collection the node does not hold fails with `collection not found. Name: <name>` (Go's `collection not found`, naming the collection), inside a transaction and outside one alike, including a collection deleted after a transaction opened; and a transaction that is not open fails with `transaction not found`.

# `defra.signature`: Block signing

- **Parents:** ["defra"]

Signing behaviour beyond what Go's integration suite checks.

# `defra.signature.public_key_preview`: A rejected public key is shown in whole characters

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::public_key::invalid_hex_reports_a_whole_character_prefix", "keys_tests::public_key_preview_respects_the_byte_budget"]

When a caller supplies non-hex public-key text to `GET /api/v0/block/verify-signature` or `defradb client block verify-signature`, Rust refuses verification with `invalid public key: crypto error: invalid hex string: …, input: …`. The `input:` preview shows the longest whole-character prefix within 64 bytes. Only longer inputs get `...(truncated, length: N)`, where `N` is the original byte length. For 63 ASCII letters followed by `€`, it shows the 63 letters and reports length 66. A short input such as `-abc` appears whole. Go instead reports `failed to parse ephemeral public key` without this preview.

# `defra.signature.ed25519_strict`: Ed25519 keys are small-order free and signatures are verified strictly

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::public_key::small_order_ed25519_public_keys_are_refused", "keys::ed25519::tests::a_small_order_point_is_refused_as_a_public_key", "keys::ed25519::tests::every_small_order_point_is_refused_as_a_public_key", "keys::ed25519::tests::a_signature_against_a_small_order_key_is_refused", "keys::ed25519::tests::ordinary_keys_and_signatures_still_verify", "ed25519_stored_signatures::stored_go_signature_vectors_verify_strictly", "ed25519_stored_signatures::a_stored_go_signature_block_verifies_strictly"]

An Ed25519 public key that is a small-order point is refused wherever a key is read from bytes, with `public key is not a valid Ed25519 key`; all eight such points are. `GET /api/v0/block/verify-signature` and `defradb client block verify-signature` then refuse verification with `invalid public key: public key is not a valid Ed25519 key`. Ed25519 signatures are verified under the strict rules: a signature that fails them is refused, as one against a small-order key is. Keys and signatures an honest signer produces are unaffected, and the Ed25519 signatures already stored in the repo's Go-generated fixtures verify under the strict rules, their keys accepted. Go accepts such keys; Rust deliberately does not.

# `defra.signature.per_op_enable`: `enableSigning: true` signs on a node that does not sign

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::per_op_signing::signature_with_per_op_signing_enabled_on_a_node_not_signing_signs_every_commit", "document::signing_tests::the_node_default_leaves_the_blocks_unsigned_on_a_node_with_an_identity_that_does_not_sign"]

A node that holds a node identity but was started without signing (`--no-signing`) writes unsigned blocks by default. An add or update sent with `enableSigning: true` (the HTTP `enableSigning` query parameter, the CLI `--enable-signing` flag, or the FFI `enableSigning` option) signs its blocks anyway: every field block and the `_C` block of a new document carry a signature from the request identity's key, or the node identity's when the request has none, as Go's `EnableSigning` option does. A node with no key at all writes unsigned blocks under either choice.

# `defra.signature.embedded_caller_key`: An in-process write signs with the acting identity's own key

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::caller_key::signature_in_process_write_signs_with_the_callers_key", "signature::caller_key::signature_in_process_write_without_identity_signs_with_the_node_key", "signature::caller_key::signature_in_process_field_and_delete_blocks_sign_with_the_callers_key", "signature::caller_key::signature_in_process_graphql_update_signs_with_the_callers_key", "signature::caller_key::signature_in_process_branchable_collection_block_signs_with_the_callers_key"]

An in-process (embedded) write whose request carries the acting client identity's own local secp256k1 key signs its blocks with that key whenever the write signs: the priority-1 field blocks, the `_C` block, and a `@branchable` collection's collection-level block, as Go's in-process client does with a `FullIdentity`. Verifying such a block against that identity's public key succeeds, and against the node's key fails with `signature was created by a different key`. The same holds for the `_C` block of a later update by that identity (through the document API and a GraphQL mutation) and the `_C` block of a delete by that identity. A backup import writes no block of its own: it keeps the signatures the backup's blocks carry (`defra.backup.car.import.faithful`). A write whose request carries no identity and no key signs with the node key: verifying its blocks against the node's key succeeds.

# `defra.signature.client_session`: The HTTP client-signing session signs each block once

- **Parents:** ["defra.signature"]

A client that keeps its own Ed25519 key creates one or more documents, or updates or deletes one document, over the `/api/v0/graphql/client-sign` WebSocket: it sends the mutation, the server asks it to sign the blocks the mutation writes, and the server commits them with the client's signatures. The server, not only the client, holds the session to the blocks it asked for.

# `defra.signature.client_session.keepalive`: A transport keep-alive does not end a session

- **Parents:** ["defra.signature.client_session"]
- **Scenarios:** ["signature::client_session::a_client_that_pings_before_answering_a_wave_still_creates_the_document", "signature::client_session::a_client_that_pings_before_its_start_still_creates_the_document", "db::stream::signing_session::a_keep_alive_before_a_waves_answer_does_not_end_the_session", "db::stream::signing_session::a_keep_alive_before_the_start_does_not_end_the_session"]

The WebSocket carries control frames the session has no use for: a ping, a pong, a raw continuation frame. One that arrives before the start, before or between waves, or in place of an answer the server is waiting on, is skipped, and the session keeps waiting for the start or the wave's answer in turn. It never ends the session, is never taken as an answer, and never costs the session its start slot. Only the answer the server waits for, a malformed message, or the socket closing ends it.

# `defra.signature.client_session.waves`: Each signing wave is numbered and answered once

- **Parents:** ["defra.signature.client_session"]
- **Scenarios:** ["signature::client_session::a_client_that_signs_each_wave_once_creates_the_document"]

The server asks for signatures in waves, `{"wave": <n>, "blocks": [<hex>, …]}`, numbered from 1 within each mutation; a create asks for its field blocks before the corresponding `_C` blocks. The client answers each wave once with `{"wave": <n>, "signatures": [<hex>, …]}`, one signature per block in the wave's order. A client that answers every wave this way gets the mutation's response, and the document it created reads back. The server never asks twice for a block the client already signed in the mutation: a wave that would, or that names one block twice, fails the mutation with `block <i> of signing wave <n> was already signed in this session`.

# `defra.signature.client_session.resigned`: A wave answered twice is refused

- **Parents:** ["defra.signature.client_session"]
- **Scenarios:** ["signature::client_session::a_client_that_answers_a_wave_twice_is_refused"]

An answer naming a wave the client already answered fails the session with `signing wave <n> was already signed`: the server signs nothing more in that session, so the mutation's response carries the error and nothing is written. Whether the repeated answer arrives between waves or in place of the next wave's answer, the error is the same. A repeat of the last wave's answer (a create's `_C` wave, or the one wave of an update or a delete) arrives when the server asks for no further wave, so it is refused but cannot fail the mutation: the mutation commits with the blocks already signed and its response carries no error.

# `defra.signature.client_session.outside_graph`: An answer outside the approved graph is refused

- **Parents:** ["defra.signature.client_session"]
- **Scenarios:** ["signature::client_session::a_client_that_answers_an_unrequested_wave_is_refused", "signature::client_session::a_client_that_signs_a_block_outside_the_graph_is_refused"]

An answer naming a wave the server never asked for fails the session with `signing wave <n> is outside the approved graph`. A signature that does not verify over the block the server asked for in that position fails it with `signature <i> of signing wave <n> does not sign a block of the approved graph`; an answer with a different number of signatures than the wave has blocks fails it with `signing wave <n> has <k> blocks but the answer has <m> signatures`, and one that is not `{"wave", "signatures"}` with `signing answer is malformed: <reason>`. Once refused, the session signs nothing more, so the mutation's response carries the error and nothing is written. An answer that arrives after the last wave was signed is refused the same way but cannot change a block that is already signed.

# `defra.signature.client_session.batch`: Array creates share one signing conversation

- **Parents:** ["defra.signature.client_session"]
- **Scenarios:** ["signature::client_session::array_create_returns_precomputed_ids_in_input_order", "signature::client_session::array_create_accepts_chunked_waves"]

A single unencrypted create accepts a nonempty input array and runs through the normal mutation transaction or statement savepoint. Documents that share a field block share its signature. Large sets of blocks may be split into successive waves. The client refuses any wave that repeats a block, includes an unapproved block, or asks for a composite before its field blocks are signed, with `server requested a block outside the approved graph`.

# `defra.signature.client_session.reuse`: A successful response allows another mutation on the same socket

- **Parents:** ["defra.signature.client_session"]
- **Scenarios:** ["signature::client_session::the_same_socket_accepts_sequential_creates", "signature::client_session::a_refused_socket_cannot_start_another_create", "db::stream::signing_session::a_second_start_between_waves_ends_the_session"]

After a successful response, the client may send another Start frame on the same WebSocket. Every Start requires an unexpired bearer, node permission and an Ed25519 key matching the authenticated DID; node access is asked for again for each operation, so a grant withdrawn between two operations ends the socket. A fresh signer and wave ledger start at wave 1 for each mutation, even when mutations share block bytes. A refused mutation ends the socket. A second Start that arrives while an operation is running ends the socket at once, so its response never follows a frame the client cannot match to the operation it started. The session slot, frame and message bounds, and overall deadline still apply to the connection.

# `defra.signature.client_session.key_spelling`: The session's public key is lowercase hex, so one key gives one document ID

- **Parents:** ["defra.signature.client_session"]
- **Scenarios:** ["signature::client_session::a_key_in_capital_letters_is_refused_and_writes_nothing", "db::stream::signing::session_tests::a_key_in_capitals_is_refused_as_an_invalid_key_before_any_wave", "db::stream::signing::session_tests::a_key_that_is_not_hex_is_refused_as_an_invalid_key_before_any_wave", "db::stream::signing::session_tests::a_refused_key_ends_the_session_for_good", "db::block::client_create_graph::a_key_in_capitals_signs_no_create_update_or_delete_graph", "db::block::client_create_graph::evidence_that_names_a_key_in_capitals_is_refused_as_invalid_evidence", "crypto::integration::canonical_public_key_tests::only_the_lowercase_hex_of_a_keys_raw_bytes_is_taken", "crypto::integration::canonical_public_key_tests::a_bls_key_has_one_spelling_its_compressed_one", "crypto::integration::canonical_public_key_tests::an_uncompressed_point_is_not_the_spelling_of_a_compressed_key", "crypto::integration::canonical_public_key_tests::an_ed25519_key_is_only_the_encoding_its_point_compresses_to", "crypto::integration::canonical_public_key_tests::text_that_is_not_a_key_in_hex_is_not_taken", "ffi::remote_signer::registration_tests::a_key_is_kept_in_its_canonical_spelling"]

The Start's `public_key_hex` is the Ed25519 public key in lowercase hex, the spelling the Rust client writes. The hex text is what every block the session signs records as its signer, so it is part of a created document's ID: the same key spelled in capitals would give other blocks, and a second ID for the same content. A key that is not exactly the lowercase hex of an Ed25519 public key, one in capitals included, is refused before any wave goes out: the server sends one response whose error is `the public key is not valid: client signing takes an Ed25519 public key in hex`, closes the socket, and writes nothing. The embedded client builders hold the same line: a create, update or delete graph signed under a key in capitals fails with the graph's own error (`client create graph contains an invalid signature or block`, and its update and delete forms), and evidence that names such a key, or is otherwise not signed evidence of the graph, is refused as invalid evidence (`invalid or unsigned create evidence` for a create, `invalid or unsigned mutation evidence` for an update or delete). A key has one `raw` form whichever way it is written: Ed25519 refuses an encoding that is not the one its point compresses to, and a BLS12-381 key given uncompressed (96 bytes) is kept compressed (48 bytes), so its DID is the compressed key's. The FFI's registration of an identity whose key the host keeps takes a key in either form and keeps the canonical one: a secp256k1 or secp256r1 point given uncompressed (`0x04 || X || Y`, as a Secure Enclave emits it) registers as the same DID and document IDs as the compressed point, stored compressed; hex in capitals is refused with `public key hex must be lowercase`, and bytes that are not a valid point of the key type with `invalid public key bytes: <reason>`. Go has no client-signing route, so there is no Go behaviour to match.

# `go.signature.verify.acp`: Verification gated by access control

- **Parents:** ["go.signature.verify"]
- **Scenarios:** ["signature::acp::signature_acp_if_has_access_to_doc_validate_signature", "signature::acp::signature_acp_if_has_no_access_to_doc_should_error", "signature::acp_branchable::signature_acp_with_branchable_collection_if_has_collection_access_validate_signature", "signature::acp_branchable::signature_acp_with_branchable_collection_if_has_no_collection_access_should_error"]
- **Scope:** "document tests: go client only; branchable tests: go and C clients only"

On a DAC-protected collection, verifying a doc's block as an identity without access fails with `missing permission`, while the owner verifies it; on a private `@branchable` collection the collection-level block (no docID) is verifiable only by an identity with read access to the collection object.

# `defra.encryption`: Rust encryption behavior

- **Parents:** ["defra"]

Encryption behavior defined by the Rust node.

# `defra.encryption.kms_topic_startup_retry`: A named pinc hub outage does not fail node startup

- **Parents:** ["defra.encryption"]
- **Scenarios:** ["p2p::kms::pubsub_transport::tests::a_named_hub_outage_does_not_fail_transport_construction", "net::hub_members::a_node_naming_only_a_hub_that_does_not_list_it_serves_local_queries", "encryption::peer_hub_recovery::a_peer_releases_keys_after_its_unavailable_hub_returns"]

Creating the KMS pubsub transport registers its local routing topics synchronously. Joining the legacy encryption topic, the hybrid encryption topic and the node's response topic is best effort: when a named pinc hub does not confirm a join, the node still starts and retries each unconfirmed join in the background until a hub accepts it. An unconfirmed join controls only its own retry and is not a barrier to key release. The node answers an authorized request once it receives that request on an encryption topic it has joined, and publishes the reply on the requester's response topic. Its own requests get their replies once its own response topic is joined. Stopping a node does not wait for hub recovery. This retry contract covers KMS topics only, not document replication topics.

# `defra.encryption.peer.registered_identity`: A peer whose node identity the host registered fetches keys from a node with no identity

- **Parents:** ["go.encryption.peer"]
- **Scenarios:** ["encryption::peer_registered_identity::a_registered_identity_peer_fetches_an_encrypted_doc_from_a_node_with_no_identity"]

A node can take its node identity from the process's signing registry, where the embedding host registered it before starting the node (the FFI's `identity_ptr`, defradb.rs's `NodeBuilder::with_node_identity_did`), instead of loading it from a key it is given. The key-holding node needs no node identity of its own (started with signing disabled and no key) to serve it, and its KMS authenticates that peer's key request against the registered DID exactly as against a loaded one: on a private `@branchable` collection whose owner grants `reader` on the collection to the peer's node identity, a document the key-holding node creates anonymously with `encrypt: true` reaches the subscribed peer, and the owner reads `{name: "Fred"}` there.

# `defra.encryption.peer.node_identity_grant`: A granted peer obtains a policy-bound document's key

- **Parents:** ["go.encryption.peer"]
- **Scenarios:** ["encryption::peer_node_identity_grant::a_granted_peer_obtains_the_key"]

The key-holding node's KMS releases a document's key to the node identity the pinc handshake authenticated. With two nodes, the key holder started with no node identity and the peer with one the host registered, a private `@branchable` collection whose owner grants `reader` on the collection to the peer's node identity, and both nodes subscribed to it: a document the key holder creates anonymously with `encrypt: true` reaches the peer, and the owner reads `{name: "Fred"}` there.

# `defra.encryption.peer.node_identity_no_grant`: An ungranted peer receives the blocks but not the key

- **Parents:** ["go.encryption.peer"]
- **Scenarios:** ["encryption::peer_node_identity_grant::an_ungranted_peer_receives_the_blocks_but_not_the_key"]

The same two nodes and collection with no `reader` grant to the peer: the encrypted document's blocks still replicate to the subscribed peer, but the key holder's KMS withholds the key, so the owner querying `Users { name }` on the peer gets `[]`, and still gets `[]` after the peer has had time to fetch the key.

# `defra.encryption.peer.pending_key_arrival`: A pending merge appears when its key arrives

- **Parents:** ["go.encryption.peer"]
- **Scenarios:** ["encryption::peer_pending_key::an_encrypted_doc_appears_after_its_key_arrives", "p2p_tests::remote_key_arrival_wakes_a_parked_encrypted_merge"]

After a subscribed peer receives an encrypted document's blocks but not yet its key, the document can wait as a pending merge. When the KMS delivers the key, that pending merge wakes, the document becomes queryable, and its plaintext fields are returned.

# `defra.encryption.peer.kms_batch_split`: A key batch larger than one topic message is split

- **Parents:** ["go.encryption.peer"]
- **Scenarios:** ["encryption::peer_kms_batch::a_peer_gets_the_keys_of_more_encrypted_documents_than_one_topic_message_holds", "tests::topics::an_oversized_raw_publish_fails_its_caller_and_is_counted", "tests::topics::a_raw_publish_of_one_whole_topic_message_is_delivered", "kms::request_keys::tests::a_request_and_its_reply_fit_one_pinc_topic_message"]

A peer that receives more encrypted documents at once than one 64 KiB pinc topic message holds keys for (459) gets every key, and every document becomes queryable: the KMS sends its key request in chunks whose request and reply each fit one topic message. A raw topic publish over 64 KiB fails its caller with `GossipTooLarge` before anything is sent, and is counted and logged at warn; a publish that fails after its caller was answered is also counted and logged at warn.

# `defra.backup.checkpoint`: An offline Regolith checkpoint preserves signed document history

- **Parents:** ["defra.document.id"]
- **Scenarios:** ["node::storage_checkpoint::checkpoint_preserves_configuration_and_signed_history"]

With the source node stopped, `defradb storage checkpoint <destination>` opens its configured on-disk Regolith store and creates a checkpoint in a new directory on the same filesystem. On Unix, the new directory is accessible only to its owner. Starting a Rust node with that directory as its datastore path exposes the same collection definitions and index configuration, document IDs, current values, commit CIDs, and signatures. Opening the source uses the normal read-write store open: it may upgrade a legacy value-wrapped store in place or reseal its manifest under the current at-rest key, even if checkpoint creation later fails. The checkpoint contains datastore files. External keys and node configuration needed to open and run the store are supplied separately.

An existing destination is refused with `storage checkpoint destination already exists: <path>`. A source with no manifest is refused with `storage checkpoint source has no manifest: <path>`, and an in-memory source fails with `storage checkpoint requires an on-disk database`. On Unix and Windows, the datastore lock refuses a running source before the command creates the destination. A destination created by a failed checkpoint may contain incomplete files. Use a new destination when retrying.

# `defra.backup.dump`: A dump lists the node's store

- **Parents:** ["go.backup"]
- **Scenarios:** ["backup::print_dump::a_dump_lists_the_keys_of_the_store"]

`dump` (Go's `PrintDump`, `GET /api/v0/debug/dump`) lists every key of the node's store, one line each naming its namespace, the key and its value's size, through the embedded node, its HTTP server and the CLI. After a collection and a document are added the list is not empty. Only a node in development mode answers it, on every client (`defra.node_options.development.dump`), and with node ACP enabled only for a caller with the `read-document` node permission, since it hands the store's keys to the caller where Go only logs them.


# `defra.encryption.peer.hybrid_key_envelope`: Peer key replies are sealed under X-Wing

- **Parents:** ["go.encryption.peer"]

Rust peers request and release document keys in a version 2 envelope built on X-Wing (X25519 and ML-KEM-768, FIPS 203; both must hold), the construction Vera uses, then HKDF-SHA256, AES-256-GCM and HMAC-SHA256. Requests on the previous topic, and values of any other envelope version, are refused without a key.

# `defra.encryption.peer.hybrid_key_envelope.fetch`: A granted peer obtains a hybrid key reply

- **Parents:** ["defra.encryption.peer.hybrid_key_envelope"]
- **Scenarios:** ["encryption::peer_node_identity_grant::a_granted_peer_obtains_the_key", "encryption::peer_hybrid_envelope::a_peer_reads_documents_and_fields_encrypted_on_another_node", "encryption::peer_hybrid_envelope::a_restarted_key_holder_wraps_its_stored_keys_for_a_peer", "defra_kms::tests::serve_request_returns_block_bytes_sealed_under_x_wing", "defra_kms::tests::envelope::a_hybrid_reply_releases_the_key", "kms::request_keys::tests::a_request_and_its_reply_fit_one_pinc_topic_message"]

A Rust node requests document keys on the versioned encryption topic with a
fresh X-Wing key for the request, advertised in the request's
`EphemeralPublicKey` field as the version byte `2` followed by the 1216-byte
encapsulation key (1217 bytes). The key holder encapsulates once per reply and
returns `2` followed by the 1120-byte X-Wing ciphertext (1121 bytes) in the
reply's `EphemeralPublicKey` field; a reply that releases no block carries
none. Each released encryption block is
`2 ‖ nonce (12) ‖ AES-GCM ciphertext and tag ‖ HMAC (32)`, sealed under the
reply's keys with its CID as associated data; the keys bind the requester's
key, the encapsulation and the key holder's peer id. A 39-byte encryption
block wraps to 100 bytes, so one 64 KiB pinc topic message holds the reply for
459 keys and a peer fetches the keys of 600 documents in two requests. A
document encrypted with `encrypt: true`, and a field listed in
`encryptedFields`, on one node are read in plaintext on a peer that fetched
their keys, and so are documents a key holder stored before it restarted.
Indicative times, measured once in a release build with
`hybrid_envelope_size_and_time` on an Apple M5 Max: X-Wing key 83 µs,
encapsulation 73 µs and decapsulation 116 µs per reply, seal 1.5 µs and open
0.35 µs per key.

# `defra.encryption.peer.hybrid_key_envelope.legacy_topic`: A request on the previous topic is refused

- **Parents:** ["defra.encryption.peer.hybrid_key_envelope"]
- **Scenarios:** ["legacy_request_gets_only_a_correlated_refusal"]

A request published on the previous `encryption` topic receives the error
`ML-KEM-768 key required` and an empty response.

# `defra.encryption.peer.hybrid_key_envelope.version`: A value of another envelope version is refused

- **Parents:** ["defra.encryption.peer.hybrid_key_envelope"]
- **Scenarios:** ["encryption::hybrid_ecies::tests::values_of_version_1_or_another_shape_are_refused", "defra_kms::tests::envelope::a_version_1_reply_or_block_is_refused_and_nothing_is_stored", "defra_kms::tests::serve_request_returns_block_bytes_sealed_under_x_wing", "kms::pubsub_transport::tests::an_envelope_refusal_reaches_the_requester_typed", "ecies_envelope::tests::every_refusal_a_responder_sends_reads_back"]

A key holder answers a request whose `EphemeralPublicKey` is a bare 32-byte
X25519 key with `ML-KEM-768 key required`, and any other value that is not a
version 2 X-Wing key (the version 1 layout of an X25519 key followed by an
ML-KEM-768 key, 1216 bytes with no version byte, included) with `X-Wing key
envelope version 2 required`. It refuses before reading any key, so the
refusal carries no key material, and the refusal reaches a Rust requester as
that error. A requester refuses a reply whose encapsulation, or a sealed block
whose version byte, is not version 2 with `X-Wing key envelope version 2
required`, and stores nothing from it.

# `defra.encryption.peer.hybrid_key_envelope.both_keys`: An X-Wing envelope needs both component secrets

- **Parents:** ["defra.encryption.peer.hybrid_key_envelope"]
- **Scenarios:** ["encryption::hybrid_ecies::tests::knowing_the_x25519_secret_without_the_ml_kem_secret_opens_nothing", "encryption::hybrid_ecies::tests::a_changed_block_aad_context_or_encapsulation_does_not_open", "encryption::hybrid_ecies::tests::the_vector_is_repeatable", "defra_kms::tests::envelope::a_tampered_or_misattributed_reply_stores_nothing"]

Someone who holds the requester's X25519 secret but not its ML-KEM-768 secret,
or the ML-KEM-768 secret but not the X25519 secret, cannot open a sealed key:
X-Wing's combiner hashes both shared secrets. A changed sealed key, a changed
encapsulation (its ML-KEM part or its X25519 part), a sealed key presented
under another CID, and a reply attributed to a peer other than the one that
sealed it do not open, and the requester stores nothing from them. An X25519
share that yields the all-zero secret is refused.

# `defra.signature.ml_dsa_block_signature`: ML-DSA-65 signed genesis

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::ml_dsa::ml_dsa_signed_genesis_verifies_over_http"]

With Rust-only signing enabled, the same ML-DSA-65 signing seed, schema and document content produce the same signed genesis and document ID. The 7258-byte DAG-CBOR signature block carries `ML-DSA-65`, the hex public key and a 3309-byte signature. HTTP signature verification accepts that public key as `mldsa65`.

# `defra.signature.hybrid_block_signature`: Ed25519 + ML-DSA-65 signed genesis

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::hybrid::hybrid_signed_genesis_replicates_and_verifies", "signature::doc_id_determinism::the_same_key_and_content_give_the_same_doc_id_hybrid", "signature::doc_id_determinism::a_different_hybrid_key_gives_a_different_doc_id", "signature::hybrid::hybrid_block_signatures_with_a_bad_half_or_length_are_refused", "signature::hybrid_ffi_verify::a_hybrid_block_verifies_on_a_node_and_in_a_transaction"]

A composite Ed25519 + ML-DSA-65 private key is two 32-byte seeds concatenated, Ed25519 first and ML-DSA-65 second. Its public key concatenates the 32-byte Ed25519 public key and the 1952-byte ML-DSA-65 public key. Its signature concatenates the 64-byte Ed25519 signature and the 3309-byte ML-DSA-65 signature, and both halves sign `DefraDB Ed25519+ML-DSA-65 composite signature v1\0` followed by the payload. Both halves must verify; a signature with an invalid Ed25519 half, an invalid ML-DSA-65 half or the wrong length is refused, and neither half verifies as a plain signature over the unseparated payload. Hybrid signing is deterministic, so the same key and content give the same genesis CID and `_docID`, and a different hybrid key gives a different `_docID`. With Rust-only signing enabled, a hybrid-signed genesis replicates to a second node and verifies over HTTP with key type `ed25519-mldsa65`; the signature block's type is `EdDSA-MLDSA65` and its identity is the hex 1984-byte composite public key. Through the C API, `defra_block_verify` with key type `ed25519-mldsa65` gives the same answer on a node handle and on a transaction handle.

# `defra.signature.hybrid_remote_signer`: Ed25519 + ML-DSA-65 remote signer

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::hybrid_remote_signer::hybrid_remote_signers_accept_full_length_keys_and_signatures"]

The FFI accepts a 1984-byte Ed25519 + ML-DSA-65 public key as raw bytes or hex for key type `ed25519-mldsa65`. A synchronous callback receives room for a 3373-byte composite signature and an asynchronous callback can complete with a signature of the same size. A raw key above the limit reports `public_key_len <length> exceeds maximum 1984`. A callback reporting more than 3373 bytes fails with `remote signer callback reported <length> bytes, exceeding the 3373 byte limit`. The callback receives the unmodified payload; both callback kinds sign `DefraDB Ed25519+ML-DSA-65 composite signature v1\0` (the trailing NUL included) followed by the payload, once with each key and the ML-DSA-65 half with an empty context, and return the Ed25519 signature followed by the ML-DSA-65 signature.

# `defra.signature.hybrid_cli_key_roundtrip`: Reusable Ed25519 + ML-DSA-65 CLI private keys

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::hybrid_cli_key::printed_hybrid_keys_keep_their_did", "signature::hybrid_cli_key::named_hybrid_keys_return_both_seeds", "signature::hybrid_cli_key::hybrid_jwk_exports_and_imports"]

Without a key name, `identity new --type ed25519-mldsa65` prints the 64-byte private key as `ed25519-mldsa65:<128 hex digits>` in both JSON and text, and passing that value to `--identity` or `identity token` preserves the printed DID. For named keys, a verified Ed25519 + ML-DSA-65 keyring handle accepts the stored `ed25519-mldsa65:` marker followed by the 64 key bytes and returns those bytes; a raw 64-byte key is returned unchanged even when it begins with the marker. A marked key of the wrong size reports `invalid key length for Ed25519MlDsa65: expected 64 bytes, got <length>`. `identity export` and `identity new --output-key` emit a JWK with `kty` `AKP` and `alg` `EdDSA-MLDSA65`, and `identity import` restores the same DID. This encoding is Rust-only and not standard: `EdDSA-MLDSA65` is not a registered JWS algorithm, AKP is borrowed for its `pub` and `priv` members, and the `did:key` multicodec `0x300001` is private-use; Go refuses such keys.

# `defra.signature.ml_dsa_verified`: ML-DSA-65 signatures verify before emission

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::ml_dsa_bad_remote_signature::a_remote_ml_dsa_signature_over_other_bytes_refuses_the_create", "block::builder_tests::remote_ml_dsa_signatures_are_verified_before_emission", "block::builder::prepared_signature_tests::memoized_bad_ml_dsa_signature_is_refused_before_emission"]

An ML-DSA-65 signature is verified against the signer's public key before it is returned or emitted as a signature block, including signatures returned by a remote signer and reused from a prepared input. A remote signature is checked under the public key its signature block names. One that does not verify, or whose signer was registered without a public key, is refused with `signature verification failed`, the write fails, and no block of it is stored. FIPS 204 deterministic signing is intentional because the signature block CID feeds the genesis block and document ID, so the same seed, schema and content keep the same document ID when a create is recomputed.

# `defra.signature.ml_dsa_remote_signer`: ML-DSA-65 remote signer

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::ml_dsa_remote_signer::ml_dsa_remote_signers_accept_full_length_keys_and_signatures"]

The FFI accepts a 1952-byte ML-DSA-65 public key as raw bytes or hex. A synchronous callback receives room for a 3309-byte signature and an asynchronous callback can complete with a signature of the same size. The existing size limits still apply to other key types. A raw ML-DSA-65 key above the limit reports `public_key_len <length> exceeds maximum 1952`. A callback reporting more than 3309 bytes fails with `remote signer callback reported <length> bytes, exceeding the 3309 byte limit`.

# `defra.signature.ml_dsa_cli_key_roundtrip`: Reusable ML-DSA-65 CLI private keys

- **Parents:** ["defra.signature"]
- **Scenarios:** ["signature::ml_dsa_cli_key::printed_ml_dsa_keys_keep_their_did", "signature::ml_dsa_cli_key::named_ml_dsa_keys_return_the_raw_seed"]

Without a key name, `identity new --type mldsa65` prints the private key as `mldsa65:<64 hex digits>` in both JSON and text. Passing that value to `--identity` preserves the printed DID. For named keys, a verified ML-DSA-65 keyring handle accepts the stored `mldsa65:` marker followed by the 32 seed bytes and returns the raw seed. It also accepts a raw 32-byte seed. A seed of the wrong size reports `invalid key length for MlDsa65: expected 32 bytes, got <length>`, where the length excludes a recognized marker.
