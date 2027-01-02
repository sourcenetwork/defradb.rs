# `go.index.unique.array`: Unique indexes on array fields

- **Parents:** ["go.index.unique"]
- **Scenarios:** ["index.array-unique-composite-index-if-doc-is-added-that-violates-uniqueness-error", "index.array-unique-composite-index-if-doc-is-updated-that-violates-uniqueness-error", "index.array-unique-composite-index-if-docs-have-nil-values-succeed", "index.array-unique-composite-index-with-unique-combinations-succeed", "index.array-unique-index-upon-deleting-doc-succeed", "index.array-unique-index-upon-doc-creation-with-unique-element-succeed", "index.array-unique-index-upon-doc-creation-with-unique-elements-succeed", "index.array-unique-index-upon-doc-update-with-array-element-that-exists-error", "index.array-unique-index-upon-doc-update-with-unique-elements-succeed", "index.array-unique-index-with-nil-elements-and-all-op-succeed", "index.array-unique-index-with-nil-elements-and-any-op-succeed", "index.array-unique-index-with-nil-elements-and-none-op-succeed"]

A unique index on an array field is unique per element: creating or updating a document so that an element (or, for a composite, an element plus scalar combination) already exists in another document fails with `can not index a doc's field(s) that violates unique index.`. Unique combinations, null values and nil elements are allowed, deleting frees the values, and `_any`/`_all`/`_none` filters return correct results.

# `go.index.unique.json`: Unique indexes on JSON fields

- **Parents:** ["go.index.unique"]
- **Scenarios:** ["index.json-array-unique-index-should-allow-only-unique-values-and-use-them-for-fetching", "index.json-unique-index-upon-update-should-use-new-index-values", "index.json-unique-index-with-random-values-should-guarantee-uniqueness-and-be-abel-to-use-index-for-fetching"]

A unique index on a JSON field is unique per leaf value path (and per element of JSON arrays): a create or update that repeats a value at the same path fails with `can not index a doc's field(s) that violates unique index.`, and equality filters on the new values are served by the index after updates.

# `go.index.query.single-operators`: Single-field index with comparison operators

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-index-empty-filter-on-indexed-field-should-succeed", "index.query-with-index-if-several-docs-with-eq-filter-should-fetch-all", "index.query-with-index-if-several-docs-with-in-filter-should-fetch-all", "index.query-with-index-with-equal-filter-should-fetch", "index.query-with-index-with-greater-or-equal-filter-should-fetch", "index.query-with-index-with-greater-than-filter-should-fetch", "index.query-with-index-with-in-filter-on-float-should-fetch", "index.query-with-index-with-in-filter-should-fetch", "index.query-with-index-with-less-or-equal-filter-should-fetch", "index.query-with-index-with-less-than-filter-should-fetch", "index.query-with-index-with-like-filter-should-fetch", "index.query-with-index-with-non-indexed-fields-should-fetch-all-of-them", "index.query-with-index-with-not-equal-filter-should-fetch", "index.query-with-index-with-not-in-filter-should-fetch", "index.query-with-index-with-not-like-filter-should-fetch"]

With `@index` on one field, `_eq`, `_ne`, `_gt`, `_ge`, `_lt`, `_le`, `_in`, `_nin`, `_like` and `_nlike` (Int, Float, String) return the matching documents, several matches are all returned, an empty filter on the field returns all, and filters on non-indexed fields still work; explain reports the expected index fetch count.

# `go.index.query.single-null`: Null semantics of indexed filters

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-index-with-geq-null-filter-on-date-time-field-should-not-use-index", "index.query-with-index-with-geq-null-filter-on-float-field-should-not-use-index", "index.query-with-index-with-geq-null-filter-on-int-field-should-not-use-index", "index.query-with-index-with-leq-null-filter-on-date-time-field-should-use-index", "index.query-with-index-with-leq-null-filter-on-float-field-should-use-index", "index.query-with-index-with-leq-null-filter-on-int-field-should-use-index", "index.query-with-index-with-ne-filter-against-boolean-field-should-fetch-nil-values", "index.query-with-index-with-ne-filter-against-date-time-field-should-fetch-nil-values", "index.query-with-index-with-ne-filter-against-float-field-should-fetch-nil-values", "index.query-with-index-with-ne-filter-against-int-field-should-fetch-nil-values", "index.query-with-index-with-ne-filter-against-string-field-should-fetch-nil-values"]

On an indexed Int, Float, String, Boolean or DateTime field, `_ne: <value>` also returns documents whose value is null and `_ne: null` returns only non-null ones. `_le: null` returns only null documents and uses the index; `_ge: null` returns every document and does not use the index (0 index fetches).

# `go.index.query.datetime`: Indexed DateTime filters

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-index-with-eq-filter-on-date-time-field-should-index", "index.query-with-index-with-ge-filter-on-date-time-field-should-index", "index.query-with-index-with-gt-filter-on-date-time-field-should-index", "index.query-with-index-with-le-filter-on-date-time-field-should-index", "index.query-with-index-with-lt-filter-on-date-time-field-should-index", "index.query-with-index-with-ne-filter-on-date-time-field-should-index"]

On an indexed DateTime field, `_eq`, `_ne`, `_gt`, `_ge`, `_lt` and `_le` with an RFC 3339 value return the matching documents through the index.

# `go.index.query.unique-single`: Unique single-field index filters

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-unique-index-if-no-match-return-empty-result", "index.query-with-unique-index-with-date-time-field-should-index", "index.query-with-unique-index-with-equal-filter-on-nil-value-should-fetch", "index.query-with-unique-index-with-equal-filter-on-zero-should-not-fetch-nil", "index.query-with-unique-index-with-equal-filter-should-fetch", "index.query-with-unique-index-with-greater-or-equal-filter-should-fetch", "index.query-with-unique-index-with-greater-than-filter-should-fetch", "index.query-with-unique-index-with-in-filter-should-fetch", "index.query-with-unique-index-with-less-or-equal-filter-should-fetch", "index.query-with-unique-index-with-less-than-filter-should-fetch", "index.query-with-unique-index-with-like-filter-should-fetch", "index.query-with-unique-index-with-multiple-nil-values-and-equal-filter-should-fetch", "index.query-with-unique-index-with-not-case-insensitive-like-filter-should-fetch", "index.query-with-unique-index-with-not-equal-filter-on-nil-value-should-fetch", "index.query-with-unique-index-with-not-equal-filter-should-fetch", "index.query-with-unique-index-with-not-in-filter-should-fetch", "index.query-with-unique-index-with-not-like-filter-should-fetch"]

With a unique index on one field (Int, String or DateTime), every comparison operator including `_ilike`/`_nilike` returns the matching documents; no match returns an empty list, `_eq: 0` does not return null documents, `_eq: null` returns every null document and `_ne: null` every non-null one.

# `go.index.query.composite-operators`: Composite index with comparison operators

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-composite-index-with-equal-filter-on-nil-value-on-first-should-fetch", "index.query-with-composite-index-with-equal-filter-on-nil-value-on-second-should-fetch", "index.query-with-composite-index-with-equal-filter-should-fetch", "index.query-with-composite-index-with-greater-or-equal-filter-on-first-field-should-fetch", "index.query-with-composite-index-with-greater-or-equal-filter-on-second-field-should-fetch", "index.query-with-composite-index-with-greater-than-filter-on-first-field-should-fetch", "index.query-with-composite-index-with-greater-than-filter-on-second-field-should-fetch", "index.query-with-composite-index-with-in-filter-should-fetch", "index.query-with-composite-index-with-less-or-equal-filter-on-first-field-should-fetch", "index.query-with-composite-index-with-less-or-equal-filter-on-second-field-should-fetch", "index.query-with-composite-index-with-less-than-filter-on-first-field-should-fetch", "index.query-with-composite-index-with-less-than-filter-on-second-field-should-fetch", "index.query-with-composite-index-with-like-filter-should-fetch", "index.query-with-composite-index-with-not-equal-filter-should-fetch", "index.query-with-composite-index-with-not-in-filter-should-fetch", "index.query-with-composite-index-with-not-like-filter-should-fetch"]

With a composite index on two fields, `_eq`, `_ne`, `_gt`, `_ge`, `_lt`, `_le`, `_in`, `_nin`, `_like`, `_nlike` on the first or second field return the matching documents, including `_eq: null` on either field.

# `go.index.query.unique-composite-operators`: Unique composite index with comparison operators

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-unique-composite-index-with-equal-filter-should-fetch", "index.query-with-unique-composite-index-with-greater-or-equal-filter-on-first-field-should-fetch", "index.query-with-unique-composite-index-with-greater-or-equal-filter-on-second-field-should-fetch", "index.query-with-unique-composite-index-with-greater-than-filter-on-first-field-should-fetch", "index.query-with-unique-composite-index-with-greater-than-filter-on-second-field-should-fetch", "index.query-with-unique-composite-index-with-in-filter-should-fetch", "index.query-with-unique-composite-index-with-less-or-equal-filter-on-first-field-should-fetch", "index.query-with-unique-composite-index-with-less-or-equal-filter-on-second-field-should-fetch", "index.query-with-unique-composite-index-with-less-than-filter-on-first-field-should-fetch", "index.query-with-unique-composite-index-with-less-than-filter-on-second-field-should-fetch", "index.query-with-unique-composite-index-with-like-filter-should-fetch", "index.query-with-unique-composite-index-with-not-case-insensitive-like-filter-should-fetch", "index.query-with-unique-composite-index-with-not-equal-filter-should-fetch", "index.query-with-unique-composite-index-with-not-in-filter-should-fetch", "index.query-with-unique-composite-index-with-not-like-filter-should-fetch"]

With a unique composite index on two fields, every comparison operator on the first or second field, including `_nilike`, returns the matching documents.

# `go.index.query.unique-composite-nil`: Nulls in a unique composite index

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-unique-composite-index-after-update-on-nil-fields-should-fetch", "index.query-with-unique-composite-index-with-equal-filter-on-nil-value-on-first-should-fetch", "index.query-with-unique-composite-index-with-equal-filter-on-nil-value-on-second-should-fetch", "index.query-with-unique-composite-index-with-multiple-nil-on-both-fields-and-nil-filter-should-fetch-all", "index.query-with-unique-composite-index-with-multiple-nil-on-first-field-and-nil-filter-should-fetch-all", "index.query-with-unique-composite-index-with-multiple-nil-on-second-fields-and-nil-filter-should-fetch-all"]

A unique composite index allows several documents with null in either or both fields; `_eq: null` on either field returns all of them, and documents updated from null values are found by their new values.

# `defra.index.query.composite-none`: `_none` on a later field of a composite index

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index::composite_none::composite_index_with_none_on_second_field_uses_first_field", "index::composite_none::none_on_second_field_without_index_matches", "index::composite_none::composite_index_with_only_none_on_second_field_scans", "index::composite_none::only_none_without_index_matches", "index::composite_none::composite_index_none_includes_the_empty_array", "index::composite_none::none_without_an_index_includes_the_empty_array"]

A filter with `_eq` on the first field of a composite index and `_none` on its second (array) field uses the index to narrow by the first field, applies `_none` to the fetched documents, and returns the same documents as without the index (sourcenetwork/defradb#3401). `_none` on the second field alone does not use the index and still returns the right documents. The indexed `_eq` plus `_none`-on-a-later-field shape is also covered, without an unindexed twin, by `go.index.array.composite` (`index::array_composite::array_composite_index_with_filter_on_indexed_array_using_none_should_use_index`). An empty array also matches `_none`, including when the first field uses the composite index.

# `defra.index.query.composite-prefix-scan`: A match on a composite index's leading fields reads them all

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index::query_with_composite_index_partial_match::join_through_a_foreign_key_that_leads_a_composite_index_returns_every_child", "index::query_with_composite_index_partial_match::filter_through_a_relation_whose_foreign_key_leads_a_composite_index_returns_every_match"]

A read of a composite index that gives values for only its leading fields finds every document whose leading fields match. This covers the reads no filter asks for by name: a relation join looking a parent's children up by the foreign key and a filter through that relation. When `Book` declares `@index(includes: [{field: "_authorID"}, {field: "title"}])`, joining `Author { books { title } }` returns each author's books, `Book(filter: {author: {name: {_eq: "Ann"}}})` returns Ann's books, and neither fails with `index iteration error: index key missing doc short ID suffix`. A match naming every field of the index returns every entry whose indexed fields match: one document for a unique index, and every document that shares those values for a non-unique one.

# `go.index.query.combined`: Indexed and non-indexed conditions together

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-index-filter-on-non-indexed-field-should-ignore-index", "index.query-with-index-if-index-filter-with-regular-should-filter", "index.query-with-index-if-multiple-index-filters-with-regular-case-insensitive-should-filter", "index.query-with-index-if-multiple-index-filters-with-regular-should-filter"]

A filter combining one or several indexed fields with non-indexed fields (field names case-insensitive in the test schema) returns only documents matching all conditions; a filter on only non-indexed fields ignores the index.

# `go.index.query.or`: `_or` filters and indexes

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index.query-with-index-with-or-filter-on-indexed-and-non-indexed-field-should-fallback-to-full-scan", "index.query-with-index-with-or-filter-on-only-non-indexed-fields-should-not-use-index", "index.query-with-index-with-or-filter-on-two-different-indexed-fields-should-not-use-index", "index.query-with-index-with-or-filter-on-two-different-indexed-fields-with-overlap-should-return-correct-results", "index.query-with-index-with-or-filter-on-two-different-indexed-fields-with-range-conditions-should-not-use-index", "index.query-with-index-with-or-filter-should-fetch-correct-docs", "index.query-with-index-with-or-filter-with-any-and-none-on-same-array-field-should-fallback-to-full-scan", "index.query-with-index-with-or-filter-with-overlapping-conditions-should-deduplicate-results", "index.query-with-index-with-or-filter-with-range-conditions-should-use-index", "index.query-with-index-with-or-filter-with-three-branches-should-use-index"]

`_or` branches on the same indexed field (equality or ranges, two or three branches) are served by the index and overlapping branches return each document once. `_or` mixing indexed and non-indexed fields, two different indexed fields, or `_any` and `_none` on one array field falls back to a full scan, with correct results.

# `go.index.order.single-field`: `order` on a single indexed field

- **Parents:** ["go.index.order"]
- **Scenarios:** ["index.order-query-with-index-with-ascending-order-should-use-index", "index.order-query-with-index-with-ascending-query-on-descending-indexed-field-should-return-in-reverse-order", "index.order-query-with-index-with-filter-on-indexed-field-ascending-should-use-index", "index.order-query-with-index-with-filter-on-indexed-field-descending-should-use-index", "index.order-query-with-index-with-filter-on-non-indexed-field-ascending-should-use-index-for-ordering", "index.order-query-with-index-with-filter-on-non-indexed-field-descending-should-use-index-for-ordering", "index.order-query-with-index-with-limit-ascending-should-use-index", "index.order-query-with-index-with-limit-descending-should-use-index"]

`order: {age: ASC|DESC}` on an indexed field returns documents in that order through the index, with or without `limit` and with filters on the same or another field; an ascending order on a `direction: DESC` index still returns ascending results.

# `defra.index.order.union`: Order all matches before taking a page of an `_or` query

- **Parents:** ["go.index.query.or", "go.index.order.single-field"]
- **Scenarios:** ["index::ordered_union::branch_order_cannot_choose_the_first_row"]

If two indexed branches match ages 55 and 19, ascending order returns 19 first and descending order returns 55 first. Swapping the branches or matching the same user twice changes neither the ordered list nor its pages. Unlike Go, Rust honors the requested order even when the first branch matches the last row.

# `go.index.order.composite`: `order` against a composite index

- **Parents:** ["go.index.order"]
- **Scenarios:** ["index::composite_order_only::order_only_scans_forward_and_backward_but_sorts_a_partial_match", "index::composite_order_only::order_only_with_compiled_queries_off", "index.order-query-with-composite-index-order-mismatch-asc-and-asc-should-not-use-index", "index.order-query-with-composite-index-order-mismatch-asc-and-desc-should-not-use-index", "index.order-query-with-composite-index-order-mismatch-desc-and-asc-should-not-use-index", "index.order-query-with-composite-index-order-mismatch-desc-and-desc-should-not-use-index", "index.order-query-with-composite-index-with-order-on-non-index-in-end-should-not-use-index", "index.order-query-with-composite-index-with-order-on-non-index-in-middle-should-not-use-index"]

An unfiltered `order` on the fields of a composite index in index order scans forward when all directions match and backward when all are reversed. Both return ties on the first field in the requested order of the second, with one index fetch per document and no separate sort.
A multi-field `order` whose directions match neither the composite index nor its exact reverse, or that puts a non-indexed field in the middle or end, does not use the index (0 index fetches) and still returns correctly ordered results. For an index on `name ASC, age DESC`, ordering by `name ASC, age ASC` requires a separate sort.

# `go.index.order.relation`: `order` on related or relation ID fields

- **Parents:** ["go.index.order"]
- **Scenarios:** ["index.order-query-with-index-on-relation-order-by-primary-doc-should-order-with-index", "index.order-query-with-index-on-relation-order-by-secondary-doc-should-order-with-index", "index.order-query-with-index-with-order-on-nested-field-should-use-index-for-ordering", "index.order-query-with-index-with-order-on-relation-id-field-should-use-index-for-ordering"]

Ordering by an indexed field of a related document (`order: {device: {model: ASC}}`), by an indexed relation ID (`order: {_ownerID: ASC}`), or from either side of a relation returns correctly ordered results using the index.

# `go.index.order.composite-direction`: Unordered results follow composite index directions

- **Parents:** ["go.index.order"]
- **Scenarios:** ["index.query-with-composite-index-if-exact-match-with-reverted-order-on-first-field-should-fetch", "index.query-with-composite-index-if-exact-match-with-reverted-order-on-second-field-should-fetch", "index.query-with-composite-index-with-default-order-case-insensitive-should-fetch-in-default-order", "index.query-with-composite-index-with-default-order-should-fetch-in-default-order", "index.query-with-composite-index-with-reverted-order-on-first-field-and-no-filter-should-fetch-in-reverted-order", "index.query-with-composite-index-with-reverted-order-on-first-field-case-insensitive-should-fetch-in-reverted-order", "index.query-with-composite-index-with-reverted-order-on-first-field-should-fetch-in-reverted-order", "index.query-with-composite-index-with-reverted-order-on-second-field-case-insensitive-should-fetch-in-reverted-order", "index.query-with-composite-index-with-reverted-order-on-second-field-should-fetch-in-reverted-order"]

A query without `order` filtered through a composite index returns documents in the index's per-field direction order (default ASC, or DESC on the first or second field), with direction keywords case-insensitive, also without a filter and for exact matches.

# `go.index.order.composite-in`: `_in` through a composite index with a reversed field

- **Parents:** ["go.index.order"]
- **Scenarios:** ["index.query-with-composite-index-with-in-filter-on-first-field-with-reverted-order-should-fetch", "index.query-with-composite-index-with-in-filter-on-second-field-with-reverted-order-should-fetch", "index::composite_in_order::in_on_descending_first_field_without_order_keeps_the_written_order", "index::composite_in_order::in_on_ascending_first_field_without_order_keeps_the_written_order", "index::composite_in_order::in_on_descending_first_field_ordered_descending_follows_the_order", "index::composite_in_order::in_on_descending_first_field_ordered_ascending_follows_the_order"]

`_in` on the first or second field of a composite index with one DESC field returns the matching documents. Without `order`, `_in` on the first field returns them in the order the filter lists its values, whichever direction that field is indexed in: over Users named Shahzad, Bruno, Fred, Andy, Addo and Chris with `@index(includes: [{field: "name", direction: DESC}, {field: "age", direction: ASC}])`, `User(filter: {name: {_in: ["Fred", "Addo", "Andy"]}})` returns Fred, Addo, Andy, and so does the same query with `name` ASC and `age` DESC. A value listed twice returns its documents once. With `order` on that field the order decides, not the list: `order: {name: DESC}` returns Fred, Andy, Addo and `order: {name: ASC}` returns Addo, Andy, Fred. Go ignores `order` there and returns the listed order.

# `defra.index.order.membership`: Order every matching composite key before paging

- **Parents:** ["go.index.order.composite-in"]
- **Scenarios:** ["index::composite_in_order::reverse_membership_sorts_each_prefix_before_paging", "index::composite_in_order::reverse_membership_sorts_each_prefix_in_a_transaction", "index::composite_in_order::forward_membership_uses_index_order", "index::composite_in_order::unordered_membership_reads_each_operand_once", "index::composite_in_order::descending_composite_in_orders_each_matching_prefix_by_its_second_field", "planner::index_selection::tests::reverse_membership_pages_wait_for_suffix_order"]
- **Scope:** "Testo checks the ordered rows and pages but cannot inspect the planner’s ordered prefix or pushed-down page bounds. The native test in crates/engine/query/src/planner/index_selection/tests.rs checks the scan before execution."

With an ascending index on `(a,b)`, a filter on `a` using `_in: [1,2]` and descending order on both fields returns `(2,2), (2,1), (1,2), (1,1)` for a two-by-two grid, even if the operands are swapped. Limit and offset select from that order, including inside a transaction. Without explicit ordering, each operand contributes its rows once in first-occurrence order. String operands `x` and `y` likewise return `y` then `x`, with `b` descending within each group and no rows for `z`.

# `go.index.order.composite-range`: Range filters on a composite index's first field

- **Parents:** ["go.index.order"]
- **Scenarios:** ["index.query-with-composite-index-with-descending-first-field-and-range-query-should-use-range-optimization", "index.query-with-composite-index-with-range-query-on-first-field-should-use-range-optimization", "index.query-with-composite-index-with-range-query-on-first-field-with-multiple-filters-should-use-range-optimization"]

A range filter (`_gt` etc.) on the first field of a composite index, ASC or DESC, alone or with further filters, is served by an index range scan and returns the matching documents.

# `go.index.relation.one-to-many-filter`: Filters through one-to-many and many-to-one indexes

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["index.query-with-index-on-many-to-one-if-filter-on-indexed-field-should-filter-with-explain", "index.query-with-index-on-many-to-one-if-filter-on-indexed-relation-should-filter-with-explain", "index.query-with-index-on-many-to-one-multiple-via-one-to-many", "index.query-with-index-on-one-to-many-if-filter-on-indexed-primary-doc-and-sub-filter-should-filter", "index.query-with-index-on-one-to-many-if-filter-on-indexed-primary-doc-should-filter", "index.query-with-index-on-one-to-many-if-filter-on-indexed-relation-should-filter-with-explain", "index.query-with-index-on-one-to-many-if-indexed-relation-is-nil-eq-nil-filter-should-use-index", "index.query-with-index-on-one-to-many-if-indexed-relation-is-nil-ne-nil-filter-should-use-index", "index.query-with-index-on-one-to-many-relation-if-filter-on-indexed-relation-should-filter"]

Filtering parents by an indexed field of their children (`User(filter: {devices: {model: {_eq: ...}}})`), children by an indexed parent field or relation ID, including `_eq: null`/`_ne: null` on an indexed relation, and many-to-one chains, returns the right documents and reports index fetches at the expected explain levels.

# `go.index.relation.one-to-one-filter`: Filters through one-to-one indexes

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["index.query-with-index-on-one-to-one-if-filter-on-indexed-relation-should-filter", "index.query-with-index-on-one-to-one-primary-relation-if-filter-on-indexed-field-of-relation-and-relation-should-filter", "index.query-with-index-on-one-to-one-primary-relation-if-filter-on-indexed-field-of-relation-should-filter", "index.query-with-index-on-one-to-one-primary-relation-if-filter-on-indexed-relation-while-indexed-foreign-field-should-filter", "index.query-with-index-on-one-to-ones-secondary-relation-if-filter-on-indexed-relation-should-filter", "index.query-with-unique-composite-index-with-filter-on-indexed-relation-should-filter", "index.query-with-unique-index-with-filter-on-child-indexed-field-should-fetch"]

Filtering on an indexed field of a one-to-one related document, from the primary or secondary side, on the relation and a related field together, or through a unique (composite) index on the related type, returns the matching documents.

# `go.index.relation.combined-filter`: Relation filters combined with other conditions

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["index.index-group-by-with-filter-on-indexed-relation-returns-group-by-field-value", "index.index-query-with-index-on-one-to-many-relation-and-filter-data", "index.index-query-with-index-on-one-to-many-relation-and-filter-no-data", "index.index-query-with-index-on-one-to-many-relation-not-filter-data", "index.index-query-with-index-on-one-to-many-relation-not-filter-no-data", "index.index-query-with-index-on-one-to-many-relation-or-filter-data", "index.index-query-with-index-on-one-to-many-relation-or-filter-no-data", "index.query-with-composite-index-on-many-to-one-with-multiple-indexed-child-nodes-should-succeed", "index.query-with-index-with-filter-on2-relations-should-filter", "index.query-with-index-with-multiple-scalars-and-relation-filter-should-apply-all-as-and", "index.query-with-index-with-scalar-and-relation-filter-at-top-level-should-apply-both-as-and"]

Scalar and relation conditions at the top level apply as an AND; `_and`, `_or` and `_not` over an indexed one-to-many relation return the right documents or none; filters on two relations, `groupBy` with a filter on an indexed relation, and a composite index on several indexed child fields all return correct results.

# `defra.index.relation.patch_self`: One-to-one links added to the same collection

- **Parents:** ["go.index.definition.one-to-one-patch"]
- **Scenarios:** ["index::patch_self_relation::a_patched_mentor_is_unique_after_restart", "index::patch_self_relation::a_patched_mentor_can_have_many_mentees"]

When a patch adds a mentor and a single mentee to `Person`, the primary link gets one unique ascending index on `_mentorID`. After a restart the index still prevents a second person from naming the same mentor. With a list of mentees the patch adds no unique index and both links succeed.

# `defra.index.relation.filter_keeps_joined_parent`: An indexed FK filter keeps joined relations

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["query::one_to_many::with_relation_filter_indexed_fk::relation_filter_through_an_indexed_fk_keeps_a_joined_list_relation", "query::one_to_many::with_relation_filter_indexed_fk::relation_filter_through_an_indexed_fk_keeps_a_list_relation_filter", "query::one_to_many::with_relation_filter_indexed_fk::relation_filter_through_an_indexed_fk_keeps_a_nested_joined_relation", "query::one_to_many::with_relation_filter_indexed_fk::relation_filter_through_an_indexed_fk_keeps_a_second_relation_filter", "query::one_to_many::with_relation_filter_indexed_fk::relation_filter_through_an_indexed_fk_keeps_another_joined_relation"]

When a parent-side foreign key is indexed and the query filters through it, a relation already joined into the parent plan, such as a selected publisher, survives the FK lookups and is rendered with the matching parent, together with the relations nested under it (the publisher's owner). A list relation, such as the book's reviews, survives the same way with all its children. A filter on that other relation still applies: a parent whose publisher fails it, or none of whose reviews pass it, is not returned.

# `defra.index.relation.aggregate`: Aggregates over relations through indexes

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["index::aggregate_over_relation::group_by_indexed_fk_with_fk_filter_sums_the_group", "index::aggregate_over_relation::group_by_unindexed_fk_with_fk_filter_sums_the_group", "index::aggregate_over_relation::group_by_indexed_fk_with_indexed_related_filter_counts_the_group", "index::aggregate_over_relation::group_by_unindexed_fk_with_related_filter_counts_the_group", "index::aggregate_over_relation::indexed_parent_filter_aggregates_children_through_indexed_fk", "index::aggregate_over_relation::unindexed_parent_filter_aggregates_children", "index::aggregate_over_relation::child_aggregates_with_filter_on_indexed_child_field", "index::aggregate_over_relation::child_aggregates_with_filter_on_unindexed_child_field", "index::aggregate_over_relation::indexed_child_average_excludes_a_null_before_its_limit", "index::aggregate_over_relation::unindexed_child_average_excludes_a_null_before_its_limit"]

Aggregates over a relation return the same values whether or not the fields involved are indexed: `groupBy` on an indexed foreign key with an `_eq` filter on that key and `SUM`/`COUNT` over `GROUP` (the query shape of sourcenetwork/defradb#2829), `groupBy` on the foreign key with a filter on an indexed field of the related document, `SUM` and `AVG` over children of a parent found through a unique index, and a `COUNT` of children whose filter is on an indexed child field. An `AVG` with a limited, ordered child read excludes a null averaged field before the limit. The child-index form reads the index and reports its `indexFetches` in execute explain; it may include entries for other parents that satisfy the indexable filter, so this requirement fixes the result rather than matching Go's narrower fetch count. Selecting the grouped row's joined parent returns the same parent and aggregate with or without the foreign-key index.

# `go.index.relation.sub-filter`: Child sub-filters through indexes

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["index.query-with-index-on-one-to-many-if-sub-filter-and-order-on-indexed-field-should-use-index-for-filter", "index.query-with-index-on-one-to-many-if-sub-filter-on-indexed-field-should-filter", "index.query-with-index-on-one-to-many-if-sub-filter-on-non-indexed-field-should-not-use-index", "index.query-with-index-on-one-to-many-with-order-on-parent-and-sub-filter-should-filter-both-with-indexes", "index.query-with-index-on-one-to-many-with-order-on-parent-and-sub-filter-should-filter-per-parent", "index.query-with-index-on-one-to-many-with-parent-filter-on-own-field-and-relation-and-sub-filter-should-combine-all-filters", "index.query-with-index-on-one-to-many-with-parent-filter-on-relation-and-sub-filter-on-different-indexed-field-should-use-both-indexes", "index.query-with-index-on-one-to-many-with-parent-filter-on-relation-and-sub-filter-on-non-indexed-field-should-use-parent-index", "index.query-with-index-on-one-to-many-with-same-filter-on-parent-and-sub-type-should-filter-both-with-indexes", "index.query-with-index-on-one-to-many-with-same-filter-value-on-parent-and-sub-type-should-return-matching-docs"]

A filter on a one-to-many child selection (`devices(filter: ...)`), alone or with a parent filter, parent ordering, or the same condition at both levels, returns each parent's matching children, using the child's index when the field is indexed and not otherwise.

# `go.index.relation.sub-order`: Child ordering through indexes

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["index.query-with-order-on-one-to-many-with-index-on-order-field-ascending-should-order", "index.query-with-order-on-one-to-many-with-index-on-order-field-ascending-with-limit-should-order-and-limit", "index.query-with-order-on-one-to-many-with-index-on-order-field-descending-should-order", "index.query-with-order-on-one-to-many-with-multiple-authors-and-index-on-relation-should-order-each-authors-books", "index.query-with-order-on-one-to-many-with-multiple-authors-should-order-each-authors-books", "index.query-with-order-on-one-to-many-with-parent-filter-on-relation-and-sub-order-should-order-children", "index.query-with-order-on-one-to-many-with-sub-filter-and-order-and-relation-index-should-filter-then-order", "index.query-with-order-on-one-to-many-with-sub-filter-and-order-on-same-indexed-field-should-filter-then-order-asc", "index.query-with-order-on-one-to-many-with-sub-filter-and-order-on-same-indexed-field-should-filter-then-order-desc"]

`published(order: {rating: ASC|DESC})` on a one-to-many child with an indexed order field orders each parent's children independently, with `limit`, with a sub-filter on the same or another field (filter then order), and with a parent filter on the relation.

# `go.index.relation.order-orphans-excluded`: Ordering by a related field drops orphans without `@exhaustive`

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["index.query-with-nested-order-by-relation-field-with-asc-and-limit-excludes-orphans", "index.query-with-nested-order-by-relation-field-with-asc-and-limit-recursive-explain", "index.query-with-nested-order-by-relation-field-with-desc-and-limit-excludes-orphans", "index.query-with-nested-order-by-relation-field-with-desc-and-limit-recursive-explain", "index.query-with-order-by-relation-field-with-parent-primary-asc-excludes-orphans", "index.query-with-order-by-relation-field-with-parent-secondary-asc-excludes-orphans"]

Without `@exhaustive`, ordering by an indexed field of a related document (`Book(order: {publisher: {establishedYear: ASC}})`, at the root or in a nested selection, with or without `limit`) returns only documents that have the related document; explain shows the index-based inverted join at each level.

# `go.index.relation.order-orphans-exhaustive`: `@exhaustive` keeps orphans when ordering by a related field

- **Parents:** ["go.index.relation"]
- **Scenarios:** ["index.query-with-filter-on-null-relation-secondary-doc-without-relation-should-return-orphans", "index.query-with-index-exhaustive-order-by-relation-with-scalar-filter-descending-should-filter-orphans", "index.query-with-index-exhaustive-order-by-relation-with-scalar-filter-should-filter-orphans", "index.query-with-nested-order-by-relation-field-exhaustive-with-asc-and-limit-should-include-orphans-first", "index.query-with-nested-order-by-relation-field-exhaustive-with-desc-and-limit-should-append-orphans-last", "index.query-with-nested-order-by-relation-field-exhaustive-with-primary-parent-asc-should-include-orphans", "index.query-with-order-by-relation-field-exhaustive-asc-many-books-shows-full-pipeline", "index.query-with-order-by-relation-field-exhaustive-asc-with-limit-many-orphans-early-termination", "index.query-with-order-by-relation-field-exhaustive-desc-with-limit-many-orphans-skips-orphan-phase", "index.query-with-order-by-relation-field-exhaustive-with-parent-primary-asc-should-include-orphans", "index.query-with-order-by-relation-field-exhaustive-with-parent-primary-desc-should-include-orphans", "index.query-with-order-by-relation-field-exhaustive-with-parent-secondary-asc-should-include-orphans", "index.query-with-order-by-relation-field-exhaustive-with-parent-secondary-desc-should-include-orphans", "index.query-with-order-by-relation-field-with-some-docs-without-relation-should-include-all"]

With `query @exhaustive`, ordering by a related document's field returns every document: orphans (null related value) come first for ASC and last for DESC, at the root or nested, from the primary or secondary side, with `limit` stopping early, and with same-object scalar filters still applied to orphans.

# `go.index.array.types`: Array element types

- **Parents:** ["go.index.array"]
- **Scenarios:** ["index.array-index-bool-should-use-index", "index.array-index-float-should-use-index", "index.array-index-optional-bool-should-use-index", "index.array-index-optional-float-should-use-index", "index.array-index-optional-int-should-use-index", "index.array-index-optional-string-should-use-index"]

An index on `[Int]`, `[Float]`, `[Boolean]`, `[String]` and their nillable-element variants serves `_any: {_eq: ...}` filters and returns the matching documents.

# `go.index.array.operators`: `_any`, `_all`, `_none` on indexed arrays

- **Parents:** ["go.index.array"]
- **Scenarios:** ["index.array-index-with-all-and-in-operator-succeed", "index.array-index-with-all-and-nin-operator-succeed", "index.array-index-with-any-and-in-operator-succeed", "index.array-index-with-any-and-nin-operator-succeed", "index.array-index-with-filter-on-indexed-array-using-all-should-use-index", "index.array-index-with-filter-on-indexed-array-using-any-should-use-index", "index.array-index-with-filter-on-indexed-array-using-none-should-not-use-index", "index.array-index-with-none-and-in-operator-succeed", "index.array-index-with-none-and-nin-operator-succeed"]

`_any` and `_all` filters on an indexed array (with `_eq`, `_in`, `_nin`) use the index and return the matching documents; `_none` returns correct results without using the index.

# `defra.index.array.all-empty`: `_all` on an indexed array finds empty arrays

- **Parents:** ["go.index.array.operators"]
- **Scenarios:** ["index::all_empty_array::all_on_an_indexed_array_finds_an_empty_array", "index::all_empty_array::all_on_an_indexed_composite_array_finds_an_empty_array", "index::all_empty_array::all_with_a_range_on_a_descending_indexed_array_finds_an_empty_array", "index::all_empty_array::all_with_a_range_on_an_indexed_array_finds_an_empty_array"]

`_all` over an empty array is true, so `_all` (with `_eq`, `_in` or a range) on an indexed scalar array returns the documents whose array is empty, exactly as the same query on an unindexed array does, while still using the index; a null array and an array holding only failing elements are not returned. This holds for an ascending or a descending index, and when the array is the first field of a composite index. Go misses these documents (its index writes no entry for an empty array), so these scenarios are listed as Go divergences.

# `go.index.array.nil-elements`: Null elements in indexed arrays

- **Parents:** ["go.index.array"]
- **Scenarios:** ["index.array-index-with-nil-elements-and-all-op-succeed", "index.array-index-with-nil-elements-and-any-op-succeed", "index.array-index-with-nil-elements-and-none-op-succeed"]

Arrays containing null elements are indexed; `_any`, `_all` and `_none` filters with `_eq: null` or a value return the matching documents.

# `go.index.array.update`: Array index maintenance on update

- **Parents:** ["go.index.array"]
- **Scenarios:** ["index.array-index-delete-if-update-removes-sought-element-should-not-fetch", "index.array-index-update-if-update-adds-sought-element-should-fetch", "index.array-index-update-if-update-rearranges-array-elements-should-fetch", "index.array-index-update-if-update-removes-sought-element-should-not-fetch"]

After an update adds, removes or reorders array elements, `_any` filters return the document only if the sought element is present in the new array.

# `go.index.array.composite`: Composite indexes with array fields

- **Parents:** ["go.index.array"]
- **Scenarios:** ["index.array-composite-index-delete-with2-consecutive-array-fields-succeed", "index.array-composite-index-update-with2-array-fields-succeed", "index.array-composite-index-with-any-none-all-succeed", "index.array-composite-index-with-filter-on-indexed-array-using-all-should-use-index", "index.array-composite-index-with-filter-on-indexed-array-using-any-should-use-index", "index.array-composite-index-with-filter-on-indexed-array-using-none-should-use-index", "index.array-composite-index-with2-consecutive-array-fields-succeed", "index.array-composite-index-with2-separate-array-fields-succeed"]

Composite indexes with two array fields (adjacent or separated by a scalar) serve `_any`, `_all` and `_none` filters and stay correct after updates and deletes.

# `go.index.json.scalar-ops`: Comparison filters on JSON paths

- **Parents:** ["go.index.json"]
- **Scenarios:** ["index.json-index-upon-update-should-use-new-index-values", "index.json-index-with-compound-filter-condition-should-use-index", "index.json-index-with-eq-filter-on-bool-field-should-use-index", "index.json-index-with-eq-filter-on-string-field-should-use-index", "index.json-index-with-filter-on-number-field-should-use-index", "index.json-index-with-ge-filter-on-number-field-should-use-index", "index.json-index-with-greater-than-filter-on-top-level-json-field-should-use-index", "index.json-index-with-gt-filter-on-number-field-should-use-index", "index.json-index-with-in-filter-of-different-types-should-use-index", "index.json-index-with-in-filter-should-use-index", "index.json-index-with-le-filter-on-number-field-should-use-index", "index.json-index-with-like-filter-on-string-field-should-use-index", "index.json-index-with-lt-filter-on-number-field-should-use-index", "index.json-index-with-n-like-filter-on-string-field-should-use-index", "index.json-index-with-ne-filter-on-bool-field-should-use-index", "index.json-index-with-ne-filter-on-number-field-should-use-index", "index.json-index-with-nin-filter-should-use-index", "index.json-index-with-non-nillable-field-with-filter-on-number-field-should-use-index", "index.json-index-with-not-and-in-filter-should-not-use-index"]

Filters on a path inside an indexed JSON field (`custom: {height: {_eq: 168}}`) for numbers, strings and booleans with `_eq`, `_ne`, `_gt`, `_ge`, `_lt`, `_le`, `_in` (including mixed-type lists), `_nin`, `_like`, `_ilike`, `_nlike`, `_nilike`, `_and`, and top-level `_gt` return the matching documents through the index, also for `JSON!` and after updates; `_not` over `_in` does not use the index.

# `go.index.json.null`: Null semantics on indexed JSON

- **Parents:** ["go.index.json"]
- **Scenarios:** ["index.json-index-with-eq-filter-against-explicit-null-field-should-fetch-null-values", "index.json-index-with-eq-filter-on-null-field-should-use-index", "index.json-index-with-geq-null-filter-on-nested-json-path-should-not-use-index", "index.json-index-with-geq-null-filter-on-top-level-json-field-should-not-use-index", "index.json-index-with-leq-null-filter-on-nested-json-path-should-not-use-index", "index.json-index-with-leq-null-filter-on-top-level-json-field-should-use-index", "index.json-index-with-ne-filter-against-bool-field-should-fetch-null-values", "index.json-index-with-ne-filter-against-number-field-should-fetch-null-values", "index.json-index-with-ne-filter-against-string-field-should-fetch-null-values", "index.json-index-with-ne-filter-on-null-nested-field-should-use-index"]

`_eq: null` on a JSON path or on the whole field returns documents where it is null; `_ne: <value>` also returns documents where the path is null or missing; `_ne: null` returns non-null ones. `_le: null` on the whole field uses the index; `_ge: null` (top-level or nested) and `_le: null` on a nested path do not, with correct results.

# `go.index.json.object-values`: Object and array values in JSON filters

- **Parents:** ["go.index.json"]
- **Scenarios:** ["index.json-index-with-eq-filter-with-object-value-on-nested-path-should-filter", "index.json-index-with-in-filter-with-object-value-on-nested-path-should-filter", "index.json-index-with-neq-filter-with-object-value-on-nested-path-should-filter", "index.json-index-with-nin-filter-with-object-value-on-nested-path-should-filter", "index.query-with-index-with-eq-filter-on-json-field-with-nested-array-value-should-not-use-index", "index.query-with-index-with-eq-filter-on-json-field-with-object-value-should-not-use-index", "index.query-with-index-with-in-filter-on-json-field-with-object-value-should-not-use-index"]

`_eq`, `_ne`, `_in` and `_nin` whose value is a JSON object or nested array (`nested: {_eq: {foo: "bar"}}`) return the matching documents by full-scan comparison without using the index (0 index fetches).

# `go.index.json.array`: JSON arrays in an index

- **Parents:** ["go.index.json"]
- **Scenarios:** ["index.json-array-index-with-all-eq-and-comparison-filter-should-fetch-correctly-using-index", "index.json-array-index-with-all-eq-filter-should-fetch-correctly-using-index", "index.json-array-index-with-any-and-comparison-filter-should-not-consider-them", "index.json-array-index-with-any-eq-filter-should-not-consider-them", "index.json-array-index-with-different-element-values-and-types-should-fetch-correctly-using-index", "index.json-array-index-with-none-eq-and-comparison-filter-should-fetch-correctly-using-index", "index.json-array-index-with-none-eq-filter-should-fetch-correctly-using-index"]

Elements of JSON arrays are indexed: `_any: {_eq|_gt: ...}` matches top-level elements only (not elements of nested arrays or a scalar in place of the array); `_all` with `_eq`/`_gt` uses the index; `_none` returns correct results without the index; elements of mixed types are matched correctly.

# `defra.index.json.all-empty`: `_all` on an indexed JSON path finds empty arrays

- **Parents:** ["go.index.json.array"]
- **Scenarios:** ["index::json_all_empty_array::all_on_an_indexed_json_path_finds_an_empty_array", "index::json_all_empty_array::the_empty_array_entry_matches_no_other_filter", "index::json_all_empty_array::all_on_a_descending_json_index_finds_an_empty_array", "index::json_all_empty_array::all_on_a_composite_json_index_finds_an_empty_array", "index::json_all_empty_array::all_on_two_paths_finds_an_empty_array_at_either_path", "index::json_all_empty_array::all_on_a_top_level_empty_array_finds_it", "index::json_all_empty_array::empty_arrays_never_collide_in_a_unique_json_index", "index::json_all_empty_array::an_update_moves_the_empty_array_entry"]

`_all` over an empty array is true, so `_all` (with `_eq`, `_in` or a range) on a path inside an indexed JSON field (`custom: {a: {_all: {_eq: 1}}}`) returns the documents whose array at that path is empty, exactly as the same query on an unindexed field does, while still using the index; a null, missing or scalar value at the path is not returned. When one filter has `_all` conditions on several paths, the index scan includes the empty-array marker for each path that the narrowed scan does not already reach, unless an `_any` on that path rules out an empty array there. A JSON index keeps one entry under each empty array for this, which `_eq`, `_any` and `_none` on the path never return, which a unique JSON index never counts (any number of documents may hold an empty array at the same path), and which an update adds or removes as the array becomes empty or not. A store whose JSON indexes were written before these entries existed rebuilds those indexes, and only those, when it opens. This holds for descending and composite JSON indexes. Go misses these documents (its index writes no entry for an empty array), so these scenarios do not run against Go.

# `go.index.maintenance.delete-with-filter`: Filter deletes clean up index entries

- **Parents:** ["go.index.maintenance"]
- **Scenarios:** ["index.doc-delete-with-filter-with-multiple-matching-docs-cleans-up-all-index-entries", "index.doc-delete-with-filter-with-unique-index-cleans-up-index-entries"]

`delete_<Type>(filter: ...)` removes the index entries of every deleted document, so re-adding documents with the same unique or non-unique indexed values succeeds.

# `go.txn.docs.uncommitted-invisible`: Uncommitted document writes are invisible

- **Parents:** ["go.txn.docs"]
- **Scenarios:** ["txn.txn-add-doc-without-commit-empty-results", "txn.txn-delete-doc-without-commit-does-not-delete", "txn.txn-request-without-commit-empty-results", "txn.txn-update-doc-with-filter-without-commit-does-not-update-document", "txn.txn-update-doc-without-commit-does-not-update-document"]

Before commit, documents added, updated (by ID or filter), deleted or created by a mutation inside a transaction are not visible to queries outside it, which still return the previous state.

# `go.txn.docs.read-own-writes`: Transactions see their own document writes

- **Parents:** ["go.txn.docs"]
- **Scenarios:** ["txn.txn-delete-doc-exhibits-transactional-isolation-succeeds", "txn.txn-update-doc-exhibits-transactional-isolation-succeeds", "txn.txn-update-with-filter-exhibits-transactional-isolation-succeeds"]

Inside a transaction, `UpdateDoc`, update-with-filter and `DeleteDoc` operate on documents created earlier in the same transaction, and the result is visible after commit.

# `defra.txn.docs.rest-id-pages`: REST document ID pages count and list the same visible documents

- **Parents:** ["defra.txn"]
- **Scenarios:** ["txn::rest_id_pages::document_id_pages_count_and_list_the_same_transaction"]

On the Rust HTTP API, `GET /api/v0/collections/{name}?limit=L&offset=O` returns the number of visible documents in `total` and echoes `limit` and `offset`. `doc_ids` holds up to `L` distinct IDs in the order of the collection's full list, starting after the first `O` IDs. At or beyond `total` the page is empty. `has_more` is true exactly when more IDs follow the page. With `x-defradb-tx`, both the count and the IDs include that transaction's creates and exclude its deletes. Without the header, neither changes until commit; a discard leaves both unchanged.

# `go.index.definition.patch-immutable`: Indexes cannot be changed through PatchCollection

- **Parents:** ["go.index.definition"]
- **Scenarios:** ["index.patch-collection-add-secondary-index-should-error", "index.patch-collection-modify-secondary-index-should-error", "index.patch-collection-modify-vector-index-metric-should-error", "index.patch-collection-remove-secondary-index-should-error"]

A collection patch that adds, removes or modifies a secondary index, or changes a vector index's metric, fails with `collection indexes cannot be mutated`.

# `defra.index.fulltext.patch-immutable`: Collection patches preserve full-text indexes

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["index::patch_fulltext::a_patch_cannot_rewrite_a_fulltext_index", "index::patch_fulltext::a_patch_cannot_add_a_fulltext_index", "index::patch_fulltext::a_lensed_rename_preserves_fulltext_analysis"]

A collection patch that adds or removes a `FullTextIndexes` entry, points it at another field or changes its `Language`, `K1` or `B` fails with `collection full-text indexes cannot be mutated. CollectionID: <version ID>`. The original index remains searchable. A lensed field rename carries the index to the new name without changing its settings. Declare an index with `@fulltext` at creation or use `NewIndex` to add one later.

# `defra.txn.docs.unique-filter-read`: A query through a unique index does not fail its transaction's commit

- **Parents:** ["go.txn.docs"]
- **Scenarios:** ["txn::unique_filter_read::a_unique_eq_filter_read_does_not_fail_the_commit", "txn::unique_filter_read::a_unique_in_filter_read_does_not_fail_the_commit", "txn::unique_filter_read::a_nil_writers_unique_filter_read_does_not_fail_the_commit", "txn::unique_filter_read::a_writer_of_the_filtered_value_still_loses_the_commit", "mutation::add::field_kinds::one_to_one_to_one::with_txn::transactional_creation_and_linking_of_relational_documents_forward"]

With `type User { name: String @index(unique: true) age: Int }`, an explicit transaction runs `User(filter: {name: {_eq: "alice"}}) { name }` (or `{_in: ["alice"]}`) and gets `[]`, then adds `{name: "bob", age: 3}` or a document with no name, `{age: 3}`. An autocommit `add_User(input: {name: "alice", age: 1})` then succeeds, and committing the transaction succeeds too: a query read decides nothing, so it is not checked at commit, exactly as a filter on a field without an index. `User { name age }` then returns alice and the transaction's document. A transaction that adds `{name: "alice", age: 2}` instead still fails its commit with `transaction conflict. Please retry`, and only the autocommit alice is stored. The same holds for the unique index behind a one-to-one relation: with `Book { publisher: Publisher @primary }` and `Publisher { published: Book }`, two explicit transactions each add a book for a different publisher and run `Publisher { name published { name } }`, and both commit, leaving both books stored. Go checks these reads and fails the second commit in both cases; that is a deliberate divergence.

# `defra.index.definition.create-duplicate`: Creating an index the collection already has is refused

- **Parents:** ["go.index.definition"]
- **Scenarios:** ["index::new_duplicate::index_new_same_generated_index_twice_is_refused", "index::new_duplicate::index_new_named_copy_of_existing_index_is_refused", "index::new_duplicate::index_new_copy_of_sdl_index_is_refused", "index::new_duplicate::index_new_same_unique_index_twice_is_refused", "index::new_duplicate::index_new_same_vector_index_twice_is_refused", "index::new_duplicate::index_new_taken_name_reports_the_name", "index::new_duplicate::index_new_differing_definitions_are_created", "index::new_duplicate::index_new_over_the_hidden_relation_index_is_created"]

`NewIndex` with the same fields, in the same order and with the same directions, and the same kind as an index the collection already lists (an ordered index with the same uniqueness, or a vector index with the same configuration once the defaults fill its unset HNSW parameters: a zero parameter or no `HNSW` block is the same as the defaults) fails with `index with the same definition already exists. Name: User_name_ASC`, naming the existing index, and creates nothing. This holds whether the new index's name is generated or given, and whether the existing index came from `NewIndex` or from an `@index` directive. A given name that is already taken fails first with `index with name already exists. Name: <name>`. An index that differs in any field, the field order, a direction or uniqueness is created, and so is a vector index with a different metric or HNSW parameter. The unlisted index the node adds on its own for a primary relation's `_<name>ID` field does not count. The refusal applies to index creation requests (`NewIndex`, inside a transaction or not); the node's reconcile API for embedders (`ensure_ordinary_index`) still defines its stable name beside an index of the same definition. Go instead creates a copy named `User_name_ASC_2`; Rust refuses it because the copy only doubles every write's index maintenance.

# `defra.index.cli.new-output`: `client index new` prints Go's public JSON shape

- **Parents:** ["go.index.definition.create"]
- **Scenarios:** ["index::new_output::client_index_new_prints_the_public_json_shape", "index::new_output::client_index_new_preserves_vector_configuration", "crates/entry-points/cli/tests/integration/index_output.rs::client_index_new_prints_gos_key_order", "crates/entry-points/cli/tests/integration/index_output.rs::client_index_list_prints_gos_key_order", "crates/entry-points/cli/tests/integration/index_output.rs::client_index_list_without_collection_prints_gos_collection_map"]

`defradb client index new` prints the server's index description, as Go's CLI does: `Name`, `ID`, `Fields` (each with `Name` and `Descending`), `Kind`, `KindDescription` and `Unique`, in that key order. Ordered create-response kind descriptions include `Unique` and the same `Fields`, in that order; vector create responses include their field names followed by their vector configuration, as Go declares `VectorIndexDescription`. `defradb client index list`, with or without `--collection`, prints Go's `{CollectionName, Description, Execution}` entries in that key order, matching the server's inner key order; unscoped `client index list` prints its outer collection map with collection names sorted.

# `defra.index.cli.new-directions`: `client index new` accepts field directions

- **Parents:** ["go.index.definition.create"]
- **Scenarios:** ["index::new_output::client_index_new_preserves_descending_fields", "index::new_output::client_index_new_accepts_explicit_case_insensitive_directions"]

For ordered indexes, `defradb client index new` fields accept `name`, `name:ASC` or `name:DESC`, with case-insensitive directions and ASC as the default. A direction reaches the stored definition, including through autocommit HTTP, and subsequent listings retain it. A descending vector field is refused as in `defra.index.vector.direction`.

# `defra.index.cli.new-refusals`: `client index new` refuses malformed field directions

- **Parents:** ["go.index.definition.create"]
- **Scenarios:** ["index::new_output::malformed_index_field_directions_are_refused", "crates/entry-points/cli/tests/integration/index_output.rs::client_index_new_refusal_echoes_the_error_prefix"]

An invalid direction fails with `Error: invalid order: expected ASC or DESC. Field: <input>`; more than one colon fails with `Error: invalid or malformed field description. Field: <input>`. Neither refusal creates an index.

# `defra.index.http.listing-fields`: Index listings carry fields only at the top level

- **Parents:** ["go.index.definition.list"]
- **Scenarios:** ["index::new_output::http_index_listings_omit_kind_description_fields", "index::new_output::http_txn_index_listing_for_permitted_member_omits_kind_description_fields"]

An ordered index listing's top-level `Fields` carry directions, and its `KindDescription` contains the existing configuration without an additional `Fields` member. This deliberately differs from Go's listing, whose `KindDescription` also includes `Fields`; clients can use the top-level `Fields`. This holds for both collection-scoped and all-collection HTTP listings. Collection-scoped listings also preserve this shape in explicit transactions.

# `go.txn.definitions.commit-visible`: Committed definition changes take effect

- **Parents:** ["go.txn.definitions"]
- **Scenarios:** ["txn::add_collection::txn_add_collection_with_commit_succeeds", "txn::add_lens::txn_add_lens_with_commit_succeeds", "txn::add_view::txn_add_view_with_commit_succeeds", "txn::patch_collection::txn_patch_collection_with_commit_succeeds", "txn::patch_collection::txn_patch_collection_added_in_the_same_transaction_is_visible", "txn::refresh_view::txn_refresh_view_with_commit_succeeds", "txn::set_active_collection_version::txn_set_active_collection_version_with_commit_succeeds"]
- **Scope:** "TestTxn_RefreshView_WithCommit_Succeeds: materialized views only"

After commit, a collection added, a collection patch (including a patch to a collection added in that transaction), `SetActiveCollectionVersion`, a view added or refreshed, and a lens added inside the transaction are in effect for later requests.

# `go.txn.definitions.uncommitted-invisible`: Uncommitted definition changes do not take effect

- **Parents:** ["go.txn.definitions"]
- **Scenarios:** ["txn::add_collection::txn_add_collection_without_commit_empty_results", "txn::add_lens::txn_add_lens_without_commit_fails", "txn::add_view::txn_add_view_without_commit_fails", "txn::patch_collection::txn_patch_collection_without_commit_patch_not_applied", "txn::set_active_collection_version::txn_set_active_collection_version_without_commit_version_not_changed", "txn::set_migration::txn_set_migration_without_commit_succeeds"]
- **Scope:** "database types: badger file, badger in-memory, defra in-memory (not leveldb, Go issue #4442)"

A transaction can query its patched schema immediately. Outside it, the original schema remains in effect until commit and after discard. Without commit, a collection added in a transaction is not listed outside it, a removed field remains queryable outside the transaction, an unswitched version field fails with `Cannot query field "email" on type "Users".`, a view fails with `Cannot query field "UserView" on type "Query".`, a lens fails with `lens CID not found`, and a migration set in the transaction is not applied (field reads null).

# `go.txn.definitions.same-txn-visibility`: Definition reads see only their own transaction

- **Parents:** ["go.txn.definitions"]
- **Scenarios:** ["txn.txn-get-collections-inside-txn-with-add-schema-succeeds", "txn.txn-get-collections-inside-txn-without-add-schema-no-collections", "txn.txn-list-lenses-inside-txn-with-add-lens-succeeds", "txn.txn-list-lenses-inside-txn-without-add-lens-no-lenses"]

`GetCollections` and `ListLenses` inside the transaction that added a collection or lens return it; run in a different transaction they return nothing.

# `defra.txn.definitions.patch`: A collection patch inside a transaction

- **Parents:** ["go.txn.definitions"]
- **Scenarios:** ["txn::patch_collection_scope::txn_patch_collection_is_seen_by_its_txn_alone_until_commit", "txn::patch_collection_scope::txn_patch_collection_discarded_leaves_no_trace", "txn::patch_collection_scope::txn_patch_collection_that_fails_leaves_its_txn_unchanged", "txn::patch_collection_scope::txn_patch_collection_that_fails_after_writing_leaves_its_txn_unchanged", "txn::patch_collection_scope::txn_patch_collection_conflicts_with_a_patch_committed_first", "txn::patch_collection_scope::txn_patch_collection_conflicts_with_another_definition_committed_first", "txn::patch_collection_scope::txn_patch_collection_without_nac_permission_is_refused", "txn::patch_collection_scope::txn_patch_collection_after_permission_revocation_conflicts"]

`PatchCollection` with a transaction applies the patch in that transaction. Requests in the transaction see the patched definitions, a document it adds included; a request outside it fails on a field the patch added with `Cannot query field "email" on type "Users".` until the commit, and succeeds after it. A discarded transaction leaves no trace of its patch: the field stays unknown, the lenses it registered are not listed, and the same collection can be patched again as if the discarded patch never ran. A patch that fails in the transaction (`collection name can't be empty`) leaves nothing in it, and the transaction can still patch and commit. A lens registered by a patch that fails later is gone from the transaction too. A multi-collection patch that fails after storing its first collection (`relation name cannot be empty. Field: author`) rolls that first write back too. An identity without `patch-collection` NAC permission gets `not authorized to perform operation. Permission: patch-collection`. If that permission is revoked after the transaction begins, the patch's read conflicts: the commit fails with `transaction conflict. Please retry`. A transaction that patches a collection conflicts with any definition change (a patch or a new collection) committed before it: the first commit wins and the second fails with `transaction conflict. Please retry`.

# `defra.txn.definitions.nac-snapshot`: A definition change inside a transaction decides NAC in it

- **Parents:** ["go.txn.definitions"]
- **Scenarios:** ["txn::definition_nac_scope::txn_add_collection_after_permission_revocation_conflicts", "txn::definition_nac_scope::txn_set_active_collection_version_after_permission_revocation_conflicts", "txn::definition_nac_scope::txn_set_migration_after_permission_revocation_conflicts", "txn::definition_nac_scope::txn_delete_collection_after_permission_revocation_conflicts"]

`AddCollection`, `SetActiveCollectionVersion` and `SetMigration` with a transaction read the caller's node permission (`create-collection` or `patch-collection` for an add, `patch-collection` for setting the active version, `set-migration` for a migration) in that transaction, as `PatchCollection` does, through every client: over HTTP the edge leaves the check to the operation when the request names a transaction. `DeleteCollections` does the same in-process; the HTTP API deletes outside the transaction a request names. An identity granted the permission when the transaction began, and revoked from it by a commit after that, still makes the change in the transaction; the transaction's commit then fails with `transaction conflict. Please retry` and the change is not applied.

# `defra.txn.verify-signature.view`: Verification inside a transaction decides at its view

- **Parents:** ["go.txn.verify-signature"]
- **Scenarios:** ["signature::txn_acp::an_anonymous_caller_cannot_verify_a_block_the_txn_created", "signature::txn_acp::an_anonymous_caller_cannot_verify_a_block_of_a_collection_the_txn_created"]

`VerifySignature` inside a transaction checks NAC `SignatureVerify`, reads the block and checks document access as the caller, all at the transaction's view, its own writes included. With a `users` policy whose `read` is `reader`, a document that identity 1 creates in a transaction begun anonymously is registered to identity 1 there, before the transaction commits, so it is not public: the anonymous caller verifying the signature of its composite block in that transaction gets `missing permission`. The block's collection is found at the transaction's view too: when the protected collection itself is created in the transaction, the same anonymous verification gets `missing permission`, never a signature served without a document access check.

# `defra.txn.indexes.list-all`: Listing every collection's indexes inside a transaction

- **Parents:** ["go.txn.indexes"]
- **Scenarios:** ["crates/surfaces/http/tests/index_txn_listing.rs::an_unscoped_listing_in_a_transaction_sees_its_own_index_until_commit", "crates/surfaces/http/tests/index_txn_listing.rs::a_dropped_index_is_gone_inside_its_transaction_until_discard"]

An unscoped index listing (HTTP `GET /api/v0/collections/indexes`, the CLI's `client index list` without `--collection`) given a transaction (`x-defradb-tx`) lists each collection's active definition's indexes as that transaction sees them, as Go's `ensureContextTxn` does: an index created in the transaction is listed and one deleted in it is gone, while a listing outside the transaction still returns the committed indexes until it commits; a discarded transaction leaves the committed listing unchanged. Go's unscoped listing also walks inactive collection versions, so an index dropped on the active version can survive on an old one there; Rust deliberately lists only each collection's active definition, matching its autocommit and scoped listings. The answer is Go's object keyed by collection name, with collections that have no index left out. NAC checks node permission `list-index` in the transaction.

# `defra.txn.indexes.list-all-encrypted`: Listing every encrypted index inside a transaction

- **Parents:** ["go.txn.indexes"]
- **Scenarios:** ["txn::list_all_encrypted_indexes::txn_list_all_encrypted_indexes_sees_its_own_changes_until_commit"]

`ListAllEncryptedIndexes` given a transaction (the embedded node's request context, the HTTP `x-defradb-tx` header on `GET /api/v0/encrypted-indexes`, the CLI's `encrypted-index list --tx` without `--collection`) lists every collection's encrypted indexes as that transaction sees them, as Go's `ensureContextTxn` does: an index added in the transaction is listed and one deleted in it is gone, while a listing outside the transaction still returns the committed indexes until it commits. The answer is Go's: an object keyed by collection name, each a list of `{FieldName, Type: "equality"}`, with collections that have no encrypted index left out. NAC checks `list-all-encrypted-index` in the transaction; a caller without it gets `not authorized to perform operation. Permission: list-all-encrypted-index`.

# `defra.index.backfill.http-build-mode`: `BuildInBackground` on the HTTP create-index request

- **Parents:** ["go.index.backfill"]
- **Scenarios:** ["index::build_in_background::an_index_created_in_the_background_lists_as_building_until_its_backfill_ends"]

`POST /api/v0/collections/{name}/indexes` takes an optional boolean `BuildInBackground`, a field Go's request does not have. Left out or `false`, the response is sent once the backfill over the collection's existing documents has ended, so a listing straight after it never shows the index building. With `true`, the response is sent once the index definition has committed, with the same body (`Name`, `ID`, `Fields`, `Unique`, `Kind`), and the backfill goes on by itself: `ListIndexes` reports the index with `Execution` `Status: 1, Action: 3` (building) and filtered queries full-scan until the backfill ends, then `Status: 3, Action: 0` (ready) and queries use the index. The field decides only when the response is sent, never what is built: a `Vector` configuration sent with it creates a vector index, and without one the index is an ordered one. Under `x-defradb-tx` the field changes nothing, because that backfill runs when the transaction commits.

# `defra.index.fulltext.manage`: Add, list and remove a full-text index dynamically

- **Parents:** ["defra.bm25"]
- **Scenarios:** ["index::dynamic_fulltext::a_populated_collection_gains_lists_and_loses_a_fulltext_index", "index::dynamic_fulltext::a_fulltext_backfill_resumes_after_restart_and_indexes_writes_made_while_gated", "index::dynamic_fulltext::fulltext_creation_validates_requests", "index::dynamic_fulltext::sdl_index_can_be_replaced_with_a_transactional_index_using_defaults", "index::dynamic_fulltext::fulltext_creation_requires_node_authorization"]

The native scope operations and `POST /api/v0/collections/{name}/indexes` accept a `FullText` configuration on one `String` field, with `Language` defaulting to `english`, `K1` to `1.2` and `B` to `0.75`. The HTTP create response reports `Kind: 2` with `FieldName`, `Language`, `K1` and `B` in `KindDescription`, without a nested `Fields` member. The definition is added to the existing collection without changing its identity or documents, and the existing bounded, checkpointed backfill indexes the documents already stored. Writes made while the backfill is building maintain the index themselves. `ListIndexes` reports kind `2`, the configuration, the canonical name `__fulltext__:field` and the backfill action state; it reports the index ready only after backfill completes, and after a restart an unfinished build remains building until it resumes. `BM25(query:, fields:)` reads the dynamic index once backfill completes, including after reopen. An explicit name must match the canonical name. Listing and deletion also include indexes declared with SDL `@fulltext`. `DELETE /api/v0/collections/{name}/indexes/__fulltext__:field` accepts the listed canonical name, removes the definition and entries, and a reopen does not reconstruct it. Collection reads and index creation check `get-collection` and `create-index`, listing checks `list-indexes`, and removal checks `delete-index`.

The path uses the existing `IndexDropBackfill.tla`, `IndexBuildGateClose.tla` and `IndexMaintenanceConsistency.tla` models; a dynamic full-text index gets a fresh retired-sequence ID like every other created index, and its backfill and removal use the same validated definition and checkpoint owners as ordered and vector indexes.

# `defra.txn.indexes.concurrent-encrypted-changes`: Concurrent encrypted index changes outside a transaction

- **Parents:** ["go.txn.indexes"]
- **Scenarios:** ["txn::new_encrypted_index_concurrent::concurrent_encrypted_index_adds_all_land", "txn::new_encrypted_index_concurrent::a_concurrent_encrypted_index_delete_and_adds_all_land", "txn::new_encrypted_index_concurrent::concurrent_encrypted_index_adds_out_of_retries_fail"]

Encrypted index changes made outside a transaction (`NewEncryptedIndex` and `DeleteEncryptedIndex` with no transaction), at the same time, on different fields of one collection, all succeed and none is lost, as long as the total number of changes does not exceed the node's retry budget (`max_txn_retries` + 1 attempts, 6 by default): a change loses an attempt only to another change's commit, and each change commits once. A change that loses the race runs again on the committed definition, so `ListEncryptedIndexes` afterwards lists every added index and none of the deleted ones. A change that runs out of retries fails with the storage error `transaction retry attempts exhausted: ` followed by the race it last lost (such as `a read lost to a newer put`), and changes nothing.

# `defra.node.identity_only_transactions`: An identity-only node runs requests in the transactions it begins

- **Parents:** ["go.node"]
- **Scenarios:** ["node::identity_only::an_identity_only_node_runs_requests_in_a_transaction_it_begins"]

A node that has an identity but does not sign (Go's `NodeIdentity` with `EnableSigning` off, defradb.rs's `NodeBuilder::with_identity_only`) acts as no one when a call names no identity. A transaction begun without an identity on it is owned by no one, so a request that names no identity runs in it: `add_Users(input: [{ name: "John" }])` in the transaction succeeds, and after the commit `Users` returns that document.

# `defra.node.identity_only_nac`: Node access control checks an identity-only node's anonymous calls as anonymous

- **Parents:** ["go.node"]
- **Scenarios:** ["node::identity_only::an_identity_only_node_checks_an_anonymous_write_in_its_transaction_under_nac"]

With node access control enabled and owned by identity 1, an identity-only node gives no anonymous call the node's access, inside a transaction it began as outside one: adding a `Users` document without an identity in that transaction fails with `not authorized to perform operation. Permission: get-collection`, as the same write outside a transaction does, and nothing is written. A refused write in a transaction never answers with empty data. Identity 1 adds and reads documents as usual.

# `defra.node.vector_memory_budget`: A node-level budget caps what vector indexes keep in memory

- **Parents:** ["go.node"]
- **Scenarios:** ["node::vector_memory_budget::a_node_with_no_vector_memory_returns_the_nearest_documents", "defra_node::vector_sweep::a_sweep_merge_stays_inside_the_vector_memory_budget"]

`defradb start --vector-memory-budget <bytes>`, the `datastore.vector_memory_budget` key of `config.yaml`, and `NodeBuilder::with_vector_memory_budget` set how many bytes the node's vector indexes may keep in memory between searches, all indexes on the node together: DiskANN's resident codes, the codes a search reads on a miss, and the copies of pending lists. Unset, the budget is `268435456` (256 MiB). This is a steady-state bound: a reload can briefly overlap its old and new generation while in-flight searches finish. A DiskANN index's background merge is one more reader of those codes: it takes them from the same in-memory copy, charged to the same budget, and what the budget does not hold it reads from storage, with the same graph as a result. What does not fit is read from storage when a search needs it, so a smaller budget makes searches slower, mostly at the tail, and never changes what they return: under any budget, `0` included, a similarity query returns the same documents in the same order with the same scores. Room is first-come, except that an index whose searches keep being refused room takes the codes of an idle one (`defra.node.vector_cache_reclamation`): a partial load is retried when its generation is refreshed or the index is evicted, not because another index later frees room. The node logs the first refusal, and exports `defradb.vector.memory.used`, `.limit` and `.refusals` through telemetry. Go has no such setting at the pinned v1.2.0 (sourcenetwork/defradb#5074 is still open), so the key and its default are the Rust node's own, and there is no per-index override.

# `defra.node.vector_cache_reclamation`: A searched DiskANN index takes the codes of an idle one

- **Parents:** ["go.node"]
- **Scenarios:** ["node::vector_cache_reclamation::a_hot_index_reclaims_room_from_an_older_cold_index", "node::vector_cache_reclamation::dropping_an_index_leaves_its_room_to_the_searched_one"]

When the node's vector memory budget is full, a resident-code DiskANN index whose searches keep being refused room for the codes they read takes the codes of an idle index. An index is idle to another once that other has been searched eight times since the index's own last search, so indexes searched about as often as each other keep their codes, however many indexes the node serves; of the idle indexes the one searched longest ago goes first. The searched index then keeps its recurring working set in memory, and its execute explain reports fewer index fetches after warm-up. The reclaimed index's bytes go back to the budget, and it takes room again like any other index when it is searched or reloaded. Dropping an index removes its codes from memory and from reclamation, and leaves their room to the indexes that remain. Searches on every index return the same documents and scores before and after either. An idle index is not reclaimed in the background, only when another index's searches are refused room. This is the Rust node's own behaviour: Go has no vector memory budget at the pinned v1.2.0.

# `defra.node.vector_merge_workers`: A DiskANN merge on several threads commits what one thread commits

- **Parents:** ["go.node"]
- **Scenarios:** ["db::vector::diskann_merge_parallel::new_vectors_merge_the_same_on_any_thread_count", "db::vector::diskann_merge_parallel::updates_of_nearby_nodes_merge_the_same_on_any_thread_count", "db::vector::diskann_merge_parallel::re_inserted_tombstones_merge_the_same_on_any_thread_count", "db::vector::diskann_merge_parallel::an_emptied_graph_merges_the_same_on_any_thread_count", "db::vector::diskann_merge_parallel::a_budget_stops_every_thread_count_at_the_same_insert", "db::vector::diskann_merge_parallel::a_cache_the_budget_cannot_fill_merges_the_same_on_any_thread_count", "db::vector::diskann_merge_parallel::a_node_a_merge_links_is_validated_on_any_thread_count", "db::vector::diskann_merge_parallel::a_node_past_the_budget_fails_no_commit_on_any_thread_count", "db::index::vector::rebuild_task::sweep_threads_tests::a_close_waits_until_no_merge_thread_holds_the_store", "db::index::vector::rebuild_task::sweep_threads_tests::a_close_waits_for_a_merge_that_is_opening_its_transaction", "db::index::vector::rebuild_task::sweep_threads_tests::a_dropped_sweep_stops_its_merge_threads", "db::index::vector::rebuild_task::sweep_threads_tests::a_database_dropped_under_a_merge_reopens_at_once", "db::index::vector::rebuild_task::sweep_threads_tests::merge_threads_run_on_every_cpu_of_the_pool_below_its_workers", "db::index::vector::rebuild_task::sweep_threads_tests::a_read_error_on_a_merge_thread_fails_the_merge", "db::index::vector::rebuild_task::sweep_threads_tests::a_panic_on_a_merge_thread_fails_the_merge", "db::index::vector::rebuild_task::sweep_threads_tests::a_read_error_is_the_same_failure_on_any_thread_count", "db::index::vector::rebuild_task::sweep_threads_tests::the_sweep_s_worker_stays_free_while_its_merge_reads", "node::vector_merge_workers::a_node_merging_on_several_threads_returns_the_nearest_documents"]

`defradb start --vector-merge-workers <auto|COUNT>`, the `DEFRA_VECTOR_MERGE_WORKERS` environment variable, the `datastore.vector_merge_workers` key of `config.yaml`, and `NodeBuilder::with_vector_merge_workers` set how many threads one DiskANN background merge runs on. `auto`, the default, is a quarter of the node's worker pool, at least 1 and at most 8. A count below 1, or any other value, is refused at start with the setting and what it accepts. A count of 1 runs the merge on the sweep's worker, and is what a wasm build does whatever the setting. The threads of a merge on more than one may run on every CPU the node's worker pool holds, the request workers' CPUs among them, whatever worker the sweep runs on: on Linux at the ordinary scheduling policy and nice 10, below request workers and periodic jobs and never idle-only; on macOS at the Utility quality of service. Consolidating the edges into deleted vectors runs on one thread whatever the count.

The count changes how fast a merge is, never what it commits: for any count, the same store, plan and budget commit the same keys and values byte for byte, stop at the same insert when the merge's budget runs out, and truncate the pending log at the same place. A merge reads every node it takes in the same way for any count, so a concurrent change to such a node conflicts with it, and a change to a node past where its budget stopped does not.

A merge on more than one thread runs on threads of its own at background priority, never on a pool worker, while the sweep's task waits for it. A failure to read, or a panic, on one of those threads fails the merge as it fails on one thread (`defra.index.vector.diskann_merge_failure_visible`). A close of the database stops a running merge, which then commits nothing and counts as no failure, and waits until those threads hold nothing of the store, so the store can be reopened at once. It waits 30 s at most, which only one read or commit of the store taking longer than that can use up: the close then goes on, and the store's own close waits up to its close timeout for the merge's transaction. While that transaction is open the store's close fails, saying how many transactions are in flight, and the close can be run again; once it has ended the close succeeds, and opening the store is refused as already locked until the thread has let the store go. A merge whose sweep is dropped stops the same way. A database then dropped without a close, off a pool worker, waits for those threads, 30 s at most, so the store can be reopened once the drop returns; dropped on a pool worker, where nothing may wait, it is released when the threads stop.

# `defra.txn.outcome-query`: HTTP transaction outcome after a lost commit answer

- **Parents:** ["go.txn"]
- **Scenarios:** ["txn::outcome::an_outcome_is_visible_to_its_owner_and_malformed_ids_are_refused", "txn::outcome::an_indeterminate_commit_is_a_final_outcome_and_unknown_keeps_its_meaning"]

`GET /api/v0/tx/{id}` returns `{"outcome":"open"}` while its owner's transaction has no commit queued, `{"outcome":"committing"}` from the moment a commit or discard is queued until its final result is known, `{"outcome":"committed"}` after a successful commit, `{"outcome":"aborted"}` after a discard, an idle expiry, an abandon, or a commit refused before anything was durable, and `{"outcome":"indeterminate"}` after a commit whose storage commit failed in a way that may have left it durable (`defra.txn.commit_outcome.indeterminate`). `unknown` is never a final result: it means the node will not answer for the ID. The request belongs to the identity that began the transaction; every other caller, including no identity, gets `{"outcome":"unknown"}` with HTTP 200, exactly as an ID that names nothing does. A malformed ID is refused with HTTP 400 and the error `invalid transaction id`. A final result is retained for at least the transaction idle age; after that it is `unknown`. Each worker retains at most 4096 outcomes: past that the oldest final results are dropped early and read `unknown`, while the outcome of a transaction that is still open or committing is never dropped. An ID carries a token for the server start that issued it, so an ID from an earlier start is `unknown` and never names a new transaction.

The wire ID is Go-compatible numeric `u64`. For compatibility, a bare numeric route whose high bits are zero is still accepted; it names the reserved legacy start `0`, which no new transaction uses. Every new ID is below 2^53, so a client that reads it as a JSON number, as JavaScript does, gets the same ID back.

# `defra.index.vector.json`: Numeric arrays in a JSON vector index

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["index::vector_deferred::a_vector_index_on_json_backfills_numeric_arrays", "db::index::backfill::json_vectors_are_whole_on_backfill_write_and_reindex", "db::vector::vector_field_reads::a_node_over_a_json_field_is_read_from_the_numeric_array_its_document_holds"]

Creating a vector index on a `JSON` field containing numeric arrays of the declared dimension completes with a ready index. Each array contributes one vector, whether the document predates the index, is written afterward or is read again during a rebuild.

# `defra.index.vector.browser`: Vector index support in the browser

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["vector::browser_refuses_a_vector_index_kind_it_cannot_run", "vector::a_stored_index_the_browser_cannot_run_still_loads_and_patches", "vector::the_vector_index_stays_correct_across_many_writes_and_a_reload", "vector::the_page_sweep_rebuilds_a_wasted_graph"]
- **Scope:** "wasm tests, not testo: no testo client runs the published browser client, so these are exempt from testo and checked by crate tests in headless Firefox (crates/surfaces/wasm/tests/vector.rs)"

A browser collection declares vector indexes with `HNSW`, `DISKANN` or `FLAT`; declaring one with `IVF_PQ`, `IVF_FLAT` or `SSG` fails with `index '<name>': <ALG> cannot run in the browser, which trains it inside a write on the page's one worker; use 'hnsw' or 'flat' instead`. Native indexes keep every algorithm.

A stored `IVF_FLAT` index does not prevent the browser reopening its collection or adding an unrelated collection: the refusal applies only to indexes being declared.

The browser client runs the vector index sweep in the background on the page's one worker, a bounded slice per index with a yield between slices, so a page write lands while the sweep is suspended. A due HNSW graph is rebuilt (its tombstones reclaimed) without losing live vectors, deleted documents stay unreachable, and nearest-neighbour answers stay correct across writes and a close and reopen.

# `go.index.vector.maintenance`: When a vector index applies a write to its graph

- **Parents:** ["go.index.vector"]

`@index(vector: {maintenance: SYNC | DEFERRED})`, from Go's sourcenetwork/defradb#5326.

# `go.index.vector.maintenance.mode`: Declaring the maintenance mode

- **Parents:** ["go.index.vector.maintenance"]
- **Scenarios:** ["index::vector_deferred::vector_index_create_with_deferred_maintenance_in_sdl_is_stored", "index::vector_deferred::vector_index_create_without_maintenance_defaults_to_sync", "index::vector_deferred::vector_index_create_with_explicit_sync_maintenance_is_stored_as_default", "index::vector_deferred::vector_index_create_with_unknown_maintenance_in_sdl_is_rejected", "index::vector_deferred::vector_index_create_with_deferred_maintenance_through_the_index_api", "index::vector_deferred::vector_index_create_with_unknown_maintenance_through_the_index_api_is_rejected"]

`maintenance: DEFERRED` in `@index(vector: {...})`, or `"Maintenance": "DEFERRED"` in the vector config the index API and `defradb client index new --vector` take, is stored, and the listed index's `KindDescription` carries `"Maintenance": "DEFERRED"`. Without it, or with `SYNC` (`"SYNC"` or `""` on the wire), the index is synchronous and its `KindDescription` has no `Maintenance` member, so a description stored before the modes keeps its bytes. An unknown mode in SDL fails with `Expected type "VectorIndexMaintenance", found LAZY`; one in the index API's JSON with `vector index with unknown maintenance. Maintenance: LAZY`.

# `go.index.vector.maintenance.deferred`: A deferred index's writes are searchable at once

- **Parents:** ["go.index.vector.maintenance"]
- **Scenarios:** ["index::vector_deferred::vector_index_deferred_add_update_delete_search_is_correct", "index::vector_deferred::vector_index_deferred_concurrent_writers_all_searchable", "index::vector_deferred::vector_index_deferred_writes_are_searchable_after_a_restart"]

On a deferred vector index a created, updated or deleted document is reflected by the next similarity query (`order: {_alias: {sim: DESC}}, limit: k`): a new vector is ranked, an updated one ranks by its new value, and a deleted document is gone, before the graph has caught up. Concurrent writers do not conflict with each other on the index, and their documents are all found. Writes not yet applied when the node stops are found after it restarts, and are applied then.

# `defra.index.vector.maintenance.pending-limit`: Bounding a deferred index's pending writes

- **Parents:** ["go.index.vector.maintenance"]
- **Scenarios:** ["index::vector_deferred_pending::a_pending_limit_is_stored_and_listed_with_the_pending_count", "index::vector_deferred_pending::a_pending_limit_through_the_index_api_is_stored", "index::vector_deferred_pending::deferred_parameters_without_deferred_maintenance_are_refused", "index::vector_deferred_pending::a_zero_pending_limit_leaves_nothing_pending", "index::vector_deferred_pending::a_negative_pending_limit_accepts_every_document", "index::vector_deferred_pending::a_positive_pending_limit_refuses_a_new_document_until_the_drain_makes_room", "index::vector_deferred_pending::a_pending_document_is_replaced_at_the_limit", "index::vector_deferred_pending::a_refused_statement_and_a_discard_leave_no_count", "net::vector_pending_limit::a_replicated_document_lands_on_a_receiver_at_its_pending_limit", "db::merge::deferred_vector_limit::a_replicated_create_and_update_land_at_the_limit"]

`@index(vector: {maintenance: DEFERRED, deferred: {pendingLimit: N}})`, or `"Deferred": {"PendingLimit": N}` in the vector config the index API and `defradb client index new --vector` take, is stored, and the listed index's `KindDescription` carries `"Deferred": {"PendingLimit": N}`. The spelling is the one Go proposes in sourcenetwork/defradb#5328, which is still open: Go v1.2.0 has neither the member nor a configurable limit, and a Go node drops the member when it decodes a description. A `deferred` object without `maintenance: DEFERRED` fails in SDL with `@index vector deferred requires maintenance DEFERRED` and through the index API with `index '<name>' cannot set deferred parameters unless maintenance is DEFERRED`; one without `pendingLimit` fails with `@index vector deferred must set pendingLimit`. Without the object a deferred index keeps Go's fixed behaviour: it defers until the node counts 1000 pending writes, then updates the graph inline.

`pendingLimit` below zero defers every write, without bound. Zero updates the graph in the writing transaction and leaves nothing pending. Above zero it is a soft limit on the documents with a pending entry, applied to this node's own writes:

- What is counted: the index's pending entries the writing transaction sees, which are the entries committed when it began plus its own, those of its earlier statements included. Entries other transactions have not committed yet are not seen.
- When it is read: at each write that would give a document its first pending entry, before the entry is written.
- A write whose document already has a pending entry replaces it and is never refused. If the drain applied that entry after the writing transaction began, the transaction's commit fails with a conflict, so a replacement never brings back an applied entry. A delete of a document whose value the index does not index (no vector, or one its metric cannot rank, such as a zero vector under cosine) writes nothing and is never refused.
- Any other write is refused when the count is at or above the limit, with `deferred vector index pending limit reached. Index: <name>, Limit: <N>` and, on the in-process and Rust HTTP clients, the code `VECTOR_PENDING_LIMIT` (`extensions.code`, the REST body's `code`). The refused statement changes neither its documents nor the pending set; in an explicit transaction only that statement rolls back. The same write can succeed once the drain has applied pending writes.
- Replicated writes: a peer's create, update or delete that this node merges is never refused for the limit. It lands with its pending entry however full the set is, so replication never stalls on a local admission rule, and a document linked from a branchable collection's block is not skipped. The pending set may exceed the limit by what peers send; the limit bounds local writes.
- Overshoot: local writers that run at the same time do not see each other's entries, so the stored set can pass the limit by what they add. Each writer adds a document only while the set it sees holds fewer than N, so with W local writers running at once their documents number at most W × N, plus what peers send; a lone writer never passes N by its own writes.
- No residue: nothing is reserved outside the pending set. A statement that rolls back, a discarded or aborted transaction and a crash leave the count exactly as the stored set they leave.

The listed index's `Execution.Pending` reports how many pending writes a deferred index holds: the stored entries, or inside a transaction the entries that transaction sees. Outside a transaction, a listing reads every collection's build states and pending counts from one snapshot.

# `defra.index.vector.direction`: Vector indexes have no field direction

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["index::vector_direction::a_descending_vector_index_is_refused_without_creating_one", "index::vector_direction::a_descending_vector_index_is_refused_inside_a_transaction", "index::vector_direction::ascending_vectors_and_descending_ordered_indexes_remain_valid", "index::vector_direction::autocommit_authorization_precedes_index_kind_refusals"]

Creating a vector index on a field marked `DESC` is refused with `vector index cannot have a direction. Field: <name>`, through embedded, HTTP, CLI and explicit-transaction creation, and creates no index. Ascending or default vector fields remain valid, and ordered indexes may still be descending.
Inside an explicit transaction, refusal leaves neither a staged index nor a committed one.
Autocommit checks collection access and index creation permission before returning index-kind errors:
`not authorized to perform operation. Permission: get-collection`, or, for a caller
allowed to read the collection but not create indexes,
`not authorized to perform operation. Permission: new-index`.

# `defra.index.fields.parse`: CLI field shape is checked before direction

- **Parents:** ["go.index"]
- **Scenarios:** ["index::vector_direction::cli_extra_colons_are_malformed_before_order_validation", "index::vector_direction::ascending_vectors_and_descending_ordered_indexes_remain_valid"]

The CLI accepts `name`, `name:ASC` and `name:DESC`, with case-insensitive orders.
More than one colon is refused with `invalid or malformed field description. Field: <description>`
before examining the order: both `a:b:c` and `a:DESC:c` are malformed, not order errors.

# `defra.index.vector.diskann_codes_only`: A trained DiskANN index that sets CodesOnly keeps its vectors in the documents

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["vector_codes_only::a_trained_diskann_index_answers_from_the_documents_alone", "vector_codes_only::a_deleted_or_updated_document_is_ranked_by_what_its_document_says", "vector_codes_only::a_trained_diskann_index_holds_no_vector_in_its_nodes", "vector_codes_only::a_diskann_index_without_the_option_keeps_its_vectors_in_its_nodes", "vector_codes_only::the_codes_only_option_is_shown_back_in_the_index_description", "vector_codes_only::a_lens_ranks_by_the_migrated_vector", "vector_codes_only::an_index_trained_after_a_lens_ranks_by_the_migrated_vector", "vector_codes_only::an_index_trained_after_a_lens_a_plain_patch_and_a_restart_ranks_by_the_migrated_vector", "vector_codes_only::a_collection_with_a_lens_in_its_history_keeps_its_vectors_in_its_nodes", "vector_codes_only::an_index_trained_after_a_lens_on_an_earlier_version_ranks_by_the_migrated_vector", "vector_codes_only::an_index_trained_in_the_transaction_that_configures_a_lens_ranks_by_the_migrated_vector", "vector_codes_only::an_index_created_on_a_populated_collection_holds_no_vector_in_its_nodes", "vector_codes_only::an_index_rebuilt_after_a_plain_patch_holds_no_vector_in_its_nodes", "vector_codes_only::a_codes_only_index_created_after_a_lens_keeps_its_vectors_in_its_nodes", "vector_codes_only::a_default_index_beside_a_codes_only_one_keeps_its_vectors_in_its_nodes", "vector_codes_only::codes_only_cannot_be_added_to_an_index_by_a_patch", "vector_codes_only::codes_only_cannot_be_removed_from_an_index_by_a_patch", "vector_codes_only::codes_only_cannot_be_turned_off_for_an_index_by_a_patch", "vector_codes_only::a_search_after_another_index_is_created_reads_the_documents", "vector_codes_only::a_search_in_an_explicit_transaction_reads_the_documents", "vector_codes_only::a_metadata_patch_keeps_a_trained_index_in_the_codes_only_layout", "db::vector::vector_field_reads::a_vector_at_the_edge_of_f32_is_read_as_the_write_indexed_it", "db::merge::vector_codes_only::a_peers_create_update_and_delete_leave_no_vector_in_a_trained_index", "db::vector::vector_index_bytes::autocommit_writes_before_and_after_training_hold_no_vector", "db::vector::vector_index_bytes::autocommit_creates_after_a_bulk_load_hold_no_vector"]

A DiskANN index created with the `CodesOnly` option (`diskann: {codesOnly: true}` in the SDL, `"CodesOnly": true` in the index API; false unless set, and shown in the index description only when set) behaves as follows; an index without it keeps the vector in each of its nodes, as every DiskANN index did before the option, also when another index of the same collection sets it. Like every other parameter of an index it cannot be changed after the index is created. Once such an index is trained, each of its nodes is an id and a tombstone: the graph record holds the product-quantized code the edges were chosen by, and a search re-ranks its final candidates by the full vector read from the document the node indexes, in the searching transaction. The index stores no second copy of a vector, so its bytes per vector fall by the width of one vector, 3072 bytes at 768 dimensions. That holds for every write that reaches the index: a node's own mutations, one request each, a peer's merged writes and a bulk load in a transaction, as much as the rebuild of a backfill or a reindex.

What a search returns does not change: the same documents in the same order with the same scores as with the vector in the node, and the recall@10 of a DiskANN search against the exact scan is unchanged. A deleted document is not returned, and an updated one is ranked by its new vector, because the read is on the search's own snapshot. Before it is trained the index answers by scanning its nodes, so a node keeps its vector until then: a collection below DiskANN's training threshold stores its vectors in its nodes as it did.

An index defined before the option existed reads as not setting it, and keeps its vectors in its nodes; its nodes are read as they are, so it answers unchanged. A `CodesOnly` index that was written with vectors still in its nodes is read as it is, and a rebuild of it drops the copies, whether the rebuild is a backfill of an index created on a populated collection or the reindex after a patch.

A `CodesOnly` index over a collection any version of whose history came through a lens transform keeps its vectors in its nodes. A reindex indexes the migrated documents, and a migrated value is not always written back, so the stored bytes can differ from what the index recorded: the read must not assume they agree. That holds for a plain patch applied on top of a lensed version, whose own `PreviousVersion` link carries no transform, as much as for the lensed version itself, and for a lens that joins an earlier or an inactive version of the collection after the active one is in use. Whether the history holds a lens is read from the stored versions, never assumed from a version having no previous one.

# `defra.index.vector.drop_pending_entries`: Dropping a vector index reclaims its pending entries

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["vector_drop_pending::dropping_a_vector_index_reclaims_its_pending_entries"]

Dropping a vector index removes it from the collection's index list. When the drop's storage cleanup finishes, none of that index's stored build entries, deferred writes, or DiskANN pending-log entries remain. The pending log's append position is left unchanged, and other indexes keep their definitions and stored entries.

# `defra.collection.truncate.vector-epoch`: Truncating a collection retires vector epochs in bounded transactions

- **Parents:** ["go.collection.truncate.basic"]
- **Scenarios:** ["a_surviving_document_keeps_the_live_epoch", "vector_epoch::truncate_retires_the_old_build_and_keeps_new_writes", "vector_epoch::reopen_resumes_retired_epoch_cleanup", "vector_epoch::drop_reclaims_retired_and_live_epochs", "vector_epoch::client::truncate_then_write_through_explicit_clients", "vector_epoch::cleanup_keeps_storage_full_and_latched_errors_typed", "db::vector::diskann_merge_clear::a_merge_under_way_when_a_truncate_moves_the_index_is_a_conflict", "db::vector::diskann_merge_clear::a_merge_that_commits_before_a_switch_is_cleared_with_the_retired_epoch", "db::vector::diskann_merge_clear::a_merge_under_way_when_a_clear_reaches_the_live_build_does_not_commit", "db::vector::diskann_merge_clear::the_first_page_of_a_live_build_behind_a_retired_one_runs_again_under_a_merge", "db::vector::diskann_merge_clear::a_clear_resumed_after_a_switch_takes_the_new_build_from_its_first_page", "db::vector::diskann_retrain::a_search_of_a_new_epoch_gives_the_retired_builds_room_back"]

Empty vector indexes keep their current epoch. A full collection truncate switches each populated vector index to a fresh live epoch in one durable transaction, then removes the retired epoch's graph keys and pending log in bounded pages. Searches and writes see either the whole old build or the whole new build, never a half-cleared graph. Writes that commit after the switch land in the new epoch and survive cleanup. If cleanup stops, its marker resumes from the last committed page; a discarded switch leaves the old pointer, graph and pending log unchanged.

Opening the database resumes recorded cleanup without requiring another truncate. Dropping the index removes its live and retired builds and epoch metadata; append heads retain their monotonic positions. Cleanup propagates typed storage failures unchanged. A truncate does not retire a vector build while documents that survived its purge still exist.

A DiskANN merge still running when the switch commits fails with a conflict, and the cleanup removes what a merge committed into the retired epoch before the switch. The retired build's codes and pending copy that the node holds in memory stay inside the vector memory budget. The codes stay until a search or a plan of the new build loads its own, a merge of the new build commits and releases them, the budget takes them back from an index gone idle, or the index is dropped. Neither a merge's release nor the budget takes back the copy of the pending list: it stays until a search publishes a new one, a search or a plan that loads codes clears it, or the index is dropped.

# `defra.index.vector.epoch_identity`: Cached vectors and merge plans belong to one epoch

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["vector_epoch::cache_reads_and_merge_plans_do_not_cross_epochs", "vector_epoch::reindex_clear_retains_epoch_and_counts_bounded_pages", "db::vector::diskann_merge_codes::a_merge_ignores_a_cache_loaded_at_another_generation"]

A DiskANN search or merge never uses loaded codes or a pending-log copy from another epoch, even when graph generations, node IDs and log positions repeat. Old snapshots may still read their own epoch. Applying a merge plan prepared for a retired epoch does not change the live epoch's graph or pending log, including when that live graph is already trained. These properties do not depend on a post-truncate process-local cache reset.

Paged clearing for a reindex retains the live epoch pointer; only destruction of the index removes it. Pages count the actual graph and log entries removed, across the retired and live builds together.

# `defra.index.vector.diskann_merge_bounded`: A DiskANN merge always commits, and a backlog of any size drains

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["vector_merge::a_backlog_over_the_merge_budget_drains_in_rounds", "vector_merge::a_sweep_runs_a_bounded_number_of_merges", "vector_diskann_settings::an_sdl_whose_diskann_insert_cannot_fit_a_merge_is_refused", "vector_diskann_settings::an_index_whose_diskann_insert_cannot_fit_a_merge_is_refused", "vector_diskann_settings::an_m_that_does_not_divide_the_dimensions_is_refused_when_the_index_is_created", "vector_diskann_settings::a_wide_diskann_index_under_the_bound_takes_a_write", "vector_diskann_settings::a_view_whose_diskann_insert_cannot_fit_a_merge_is_refused", "vector_diskann_settings::a_view_with_an_m_that_does_not_divide_the_dimensions_is_refused", "vector_diskann_settings::a_view_with_diskann_settings_that_fit_is_created", "db::vector::diskann_merge_budget::an_index_over_the_creation_bound_still_takes_writes", "db::vector::diskann_streaming::a_tombstone_re_inserted_after_the_plan_loses_its_edges_into_deleted_records", "db::vector::diskann_merge_budget::a_plan_made_through_a_vector_index_respects_its_merge_budget", "db::vector::diskann_merge_budget::a_merge_stops_at_its_budget_and_the_next_plan_carries_on", "db::vector::diskann_merge_budget::settings_whose_one_insert_outgrows_a_merge_are_refused_at_creation", "db::vector::diskann_merge_meter::an_independent_meter_agrees_each_round_fits_its_budget", "db::vector::diskann_merge_meter::a_re_embedded_vector_s_truncation_stays_in_the_budget", "db::vector::diskann_merge_meter::a_round_sets_aside_the_truncation_it_ends_with", "index::vector::rebuild_task::tests::a_sweep_of_merges_that_link_nothing_stops_after_eight", "index::vector::rebuild_task::tests::a_sweep_of_full_plans_stops_after_eight", "index::vector::rebuild_task::tests::a_sweep_of_small_merges_stops_at_its_merge_limit"]

A DiskANN index's background merge keeps each write transaction it commits within a byte budget, 268,435,456 bytes (256 MiB), counted as the storage engine will log the merge's writes: each record, code and tombstone it stages, and a delete for each pending-log entry it truncates. The storage engine refuses one write that would log more than 1 GiB; a merge over it would be refused whole and planned again unchanged by every later sweep, so a graph past the size where one merge outgrows the limit would stop taking in its pending vectors for good. When what a merge has to do would stage more than the budget, it does a prefix of it and commits: it reads at most 65,536 pending-log entries, and no more than a quarter of the budget's worth of their deletes, links the pending vectors they name, oldest first, and patches the back-edges they owe, until the next vector, with the deletes for the entries read set aside, could pass the budget, and the next merge plans from what is left. A merge that links vectors always links at least one, so a vector that alone stages more than the budget still drains. For that to fit the storage engine's limit, creating an index whose single insert could stage more than 536,870,912 bytes (512 MiB), whether from a collection's SDL, a view's SDL or the index API, is refused with a message ending `lower R or m`, as is a `m` that does not divide the vector's dimensions. An index stored before that check is not refused: it still loads, searches and takes writes, and a backup that holds one restores it (`defra.backup.car.import.faithful`). Consolidating tombstones is split the same way: a merge that runs out of budget patches the edges of the nodes it reached and leaves every tombstone and its record in place, and consolidation removes them once a later merge has patched every node with an edge into them. One merge consolidates at most 65,536 tombstones. Three writes are counted but not set aside, and so may pass the budget by their size: the first vector a merge links, the deletes that remove the consolidated tombstones, at most three each, 65,536 of them at about 220 bytes, 13.7 MiB, and the graph's state record.

Every merge commits a consistent state. A pending-log entry leaves the log only in the same commit that links its vector into the graph, or that finds the vector deleted, so a similarity query finds every vector through the graph, the pending log, or both, between merges and after a crash between them. A vector updated while pending has an entry per version: the merge that links it uses the newest version it read, the entries of it after the last the merge read stay in the log, and a later merge links it again. The entries of a vector deleted while pending leave the log without the vector being linked. The sweep runs merges back to back until nothing is pending, it has taken in 131,072 vectors, or it has run 512 merges, so an idle node's backlog drains whatever its size. A merge that links no vector, one that only consolidates tombstones or runs out of budget doing it, counts as a whole plan of 16,384 vectors toward the 131,072, so a sweep runs at most eight of them and the next sweep carries on: one index's tombstones do not hold up the others. A merge that runs out of budget while consolidating tombstones links no vector and truncates no entry, so under deletes that arrive as fast as rounds consolidate them the backlog can wait; it drains once the deletes stop.

# `defra.index.vector.diskann_merge_shared_codes`: A DiskANN merge reads the codes the node already keeps in memory

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["db::vector::diskann_merge_codes::a_merge_over_the_shared_cache_writes_what_a_merge_without_it_writes", "db::vector::diskann_merge_codes::a_merge_reads_from_storage_only_the_codes_of_nodes_it_adds", "db::vector::diskann_merge_codes::a_merge_leaves_the_codes_it_wrote_out_of_the_cache", "db::vector::diskann_merge_codes::a_merge_ignores_a_cache_loaded_at_another_generation", "db::vector::diskann_merge_codes::a_plan_loads_the_codes_once_per_generation", "db::vector::diskann_merge_codes::a_merge_over_a_cache_the_budget_cannot_fill_writes_the_same_graph", "db::vector::diskann_merge_codes::a_merge_over_the_shared_cache_conflicts_with_a_concurrent_merge", "db::vector::diskann_merge_codes::a_merge_without_room_for_the_codes_it_writes_writes_the_same_graph", "db::vector::diskann_merge_codes::a_merge_counts_the_codes_it_keeps_in_the_budget", "db::vector::diskann_merge_codes::a_merge_that_fails_or_is_cancelled_gives_its_room_back", "db::vector::diskann_merge_codes::a_merge_takes_no_room_for_its_codes_while_a_reload_runs", "db::vector::diskann_merge_codes::a_merge_after_a_retrain_ranks_by_no_code_of_the_training_before", "db::vector::diskann_retrain::a_search_after_a_rebuild_takes_nothing_from_the_training_before", "db::vector::diskann_retrain::a_copy_of_the_training_before_published_late_is_replaced_not_used", "db::vector::diskann_merge_clear::a_merge_under_way_when_a_clear_takes_its_first_page_does_not_commit", "db::vector::diskann_merge_clear::a_merge_that_starts_after_the_first_page_of_a_clear_does_not_commit", "db::vector::diskann_merge_clear::a_first_page_a_merge_commits_under_runs_again", "db::vector::diskann_merge_clear::a_merge_under_way_when_a_clear_reaches_the_live_build_does_not_commit", "db::vector::diskann_merge_clear::the_first_page_of_a_live_build_behind_a_retired_one_runs_again_under_a_merge", "db::vector::diskann_merge_clear::a_clear_resumed_after_a_switch_takes_the_new_build_from_its_first_page", "defra_node::vector_sweep::a_sweep_merge_keeps_no_codes_of_the_graph_it_replaced", "db::vector::diskann_merge_codes::a_plan_too_small_to_pay_for_a_load_loads_nothing", "db::vector::diskann_merge_codes::a_plan_that_reaches_the_line_loads_the_codes", "db::index::vector::rebuild_task::sweep_drop_tests::a_sweep_keeps_no_cache_for_an_index_dropped_while_it_yields", "db::vector::diskann_merge_codes::a_plan_that_only_consolidates_loads_the_codes", "db::vector::diskann_merge_codes::a_bulk_catch_up_loads_the_codes_of_ten_million_vectors", "db::vector::diskann_memory_budget::a_reload_of_a_later_epoch_takes_over_and_an_earlier_one_waits", "db::vector::diskann_pending_cache::a_copy_of_an_earlier_epoch_never_replaces_a_later_ones", "db::vector::diskann_code_release::a_release_gives_back_the_codes_and_misses_of_older_versions", "db::vector::diskann_code_release::a_release_keeps_the_codes_the_merge_did_not_make_old", "db::vector::diskann_code_release::a_release_leaves_a_running_reload_alone", "db::vector::diskann_code_release::a_released_version_is_not_loaded_again_and_the_next_one_is", "db::vector::diskann_code_release::a_released_cache_keeps_an_old_readers_misses_only", "db::index::vector::rebuild_task::sweep_release_tests::a_sweep_releases_the_codes_its_merge_made_old", "db::index::vector::rebuild_task::sweep_release_tests::a_merge_that_conflicts_releases_nothing"]

A DiskANN index with `residentCodes` keeps the product-quantized code of every node in one in-memory copy that its searches share, within the node's vector memory budget. The background merge ranks its walks by the codes in that same copy: it does not read each neighbour's code from storage, and it does not keep a second copy. The sweep loads the copy, from the committed state of the index, when the merge it plans reads enough codes to pay for reading every one of them once. A plan with few inserts for the size of the graph, and no consolidation reading enough codes, loads nothing: its merge reads from the copy if a search has loaded this version, and from its own transaction if not, and writes the same graph. Only the codes of the version the merge reads are used: its epoch, which a truncate moves the index to, its training and its generation. A copy of any other version is left alone and the merge reads those codes from its own transaction. A truncate and a reindex both start the generations over, so searches too use what the node holds in memory, the codes and the copy of the pending list, only for the version it was loaded at. What is held of a later epoch stays for that epoch's searches: a transaction opened before the truncate reads its own codes from storage. The codes a merge writes itself, those of vectors it links, links again after an update, or consolidates away, are kept by the merge itself, read from there, and never reach the shared copy, so nothing a merge has not committed is visible to a search, and a merge that fails leaves the copy as it was. A search inside an explicit transaction that itself trained the index can load that transaction's uncommitted codes into the copy, under the random ID of its training: no other reader can use them, and the next load of a committed version replaces them. Under a vector memory budget too small for the codes, the merge reads the codes the copy does not hold from storage and the budget is never exceeded.

The codes a running merge keeps of its own writes are inside the same budget. It takes room for each as it writes it, and gives all of it back when it ends, whether it committed, failed or was cancelled. When the budget has no room for one, or a reload of the index's codes is running, or the copy of the pending list is being published or cleared, the merge does not keep it: it reads that code from its own transaction, never from the shared copy, and writes the same graph. A reload that begins while a merge already keeps codes loads what fits beside them; the codes it leaves out are read from storage.

Once a merge of the sweep has committed, the node gives back the codes it holds of the generations before the one the merge wrote, with the codes read on misses and the room both took: no search of the merged graph could use them. After a sweep has merged an index nothing searches, the budget holds none of its codes until a search or a later plan loads them. A merge that fails, conflicts or is cancelled releases nothing. The release leaves alone a reload under way, codes a search has already loaded of the merged graph or a later one, codes of another training in the same epoch, and the copy of the pending list. Codes of an earlier epoch go, whatever their training. A search still reading an older snapshot reads its codes from storage and does not load them all again; a code it reads there may be kept for it, as for any reader of the version the copy names.

Using the shared copy changes how fast a merge is, never what it writes: the graph it commits is byte for byte the graph a merge without the copy commits, and the vectors it links are found as before. A merge that reads the copy still conflicts with a merge that committed first on the same generation: the graph state that both merges read and write is what detects it, as before. No merge commits once a reindex or an index drop has started to clear the index: a merge reads the first codebook, which the clear removes first, and the clear's first page reads the graph state, which every merge writes, so a merge that commits under that page makes it run again. A truncate can move the index to a new epoch between two pages of a clear: the next page is then the new epoch's first, and reads its graph state like any first page. The background merge keeps no copy for an index that is dropped beside it.

# `defra.index.vector.diskann_merge_failure_visible`: A DiskANN merge that fails is an error and is counted

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["vector_merge::a_failed_diskann_merge_is_an_error_and_a_counted_failure", "db::vector::diskann_merge_budget::a_conflicting_merge_is_counted_as_a_conflict_and_any_other_as_failed", "db::index::vector::rebuild_task::sweep_overtaken_tests::a_merge_of_a_healthy_index_without_its_codebook_is_a_failure", "db::index::vector::rebuild_task::sweep_overtaken_tests::a_merge_that_meets_an_owed_reindex_is_a_conflict", "db::index::vector::rebuild_task::sweep_overtaken_tests::a_reindex_that_finishes_before_a_merge_reports_is_still_seen_as_owed", "db::index::vector::rebuild_task::sweep_overtaken_tests::a_merge_of_a_dropped_index_is_a_conflict", "db::index::vector::rebuild_task::sweep_overtaken_tests::a_merge_that_meets_a_reindex_of_its_index_alone_is_a_conflict", "db::index::vector::rebuild_task::sweep_overtaken_tests::a_merge_that_meets_a_reindex_of_another_index_is_a_failure", "db::index::vector::rebuild_task::sweep_overtaken_tests::a_merge_that_meets_a_stopped_reindex_of_its_index_is_a_failure", "db::index::vector::rebuild_task::sweep_overtaken_tests::a_merge_that_cannot_read_the_owed_reindex_is_a_failure_and_warns_why", "db::vector::diskann_merge_clear::a_merge_under_way_when_a_truncate_moves_the_index_is_a_conflict"]

A background merge of a DiskANN index that does not commit adds one to the `defradb.vector.merge.errors` counter, with the labels `collection`, `index` and `reason`: `failed` for any reason other than a transaction conflict, and `conflict` for a conflict with a concurrent update of a node being merged, except as the paragraphs below say of a merge overtaken by a drop, a reindex or a truncate. A failure is also logged at `error` level, with the message `DiskANN merge failed; its pending backlog is not draining` and the fields `collection`, `index` and `error`, so a node at the default log level shows it. The merge changes nothing, so the pending entries stay and the next sweep tries again. A conflict is retried by the next sweep and logged at `warn` level only.

A drop or a reindex can clear an index while the sweep is merging it, and the merge then fails on what the clear has removed, such as `vector index: codebook 0 is missing`. That merge found no damage, so it is counted as `conflict` and logged at `warn`: when the index is no longer in the collection's definition, or when the merge's own transaction shows a reindex owed to the collection that rebuilds this index and has not stopped at a unique index. The same failure of an index that is still there, which no such reindex rebuilds, is `failed`. So is one whose owed reindex record cannot be read; that read's error is also logged at `warn`. While a reindex stays owed, which it does until a rebuild of it finishes, every failed merge of the indexes it rebuilds is counted as `conflict`, except while it is stopped at a unique index: the rebuild is then clearing nothing and the backlog does not drain until it is tried again, so the failed merge is `failed`. A try removes the recorded stop no later than it removes the first key, so a merge that meets it is counted as `conflict` again.

A truncate clears an index by moving it to a new epoch. A merge of the old epoch that has not committed then fails with a transaction conflict and is counted as `conflict`. A merge planned before the switch and applied after it changes nothing and is not counted.

# `defra.index.owed_reindex.resume`: A migration's reindex that stops part way resumes

- **Parents:** ["go.index.backfill"]
- **Scenarios:** ["index::owed_reindex::a_stopped_rebuild_stays_owed_and_the_next_open_settles_it", "index::owed_reindex::a_stopped_rebuild_stays_owed_and_the_next_schema_change_settles_it", "index::owed_reindex::maintenance_retries_a_failed_rebuild_without_another_schema_change", "db::index::reindex_resume::the_open_resumes_a_stopped_walk_after_its_last_committed_page"]

A patch with a migration commits even when the rebuild of the collection's indexes over the migrated documents stops part way. With `Users { name: String age: Int @index }` holding 300 users `u000` to `u299` aged 0 to 299, then a user `ageless` with no `age`, a patch adding `level` with the `increment` lens adding 5 to `age` succeeds, although the lens fails on `ageless` (`The requested property was not found. Requested: age`) once the rebuild has committed its first pages. Until the rebuild finishes, the collection's indexes answer no query. Once `ageless` is purged, periodic maintenance retries the durable debt without another schema change or restart. Opening the node also resumes after the last page committed: the documents those pages indexed are not walked again, and their entries stand as those pages wrote them. The next schema change (a patch adding `rank` with no lens) rebuilds the indexes again instead. After settlement, `Users(filter: {age: {_eq: 25}})` is answered from the index (1 index fetch) and returns `u020` at age 25, and every user is indexed at its migrated age: `Users(filter: {age: {_ge: 5}})`, answered from the index, returns the ages 5 to 304. Go's parity pin has no document purge, so the scenarios run on the Rust clients only.

A schema change's follow-up waits for an in-flight settlement on the same collection before attempting the current debt. A later token that supersedes that attempt is left to maintenance, so the schema change does not wait for a replication burst to end.

# `defra.index.update.filter-through-index`: A filter-based mutation finds its documents through an index

- **Parents:** ["go.index.query"]
- **Scenarios:** ["index::update_filter::an_indexed_in_filter_updates_only_the_documents_the_whole_filter_matches", "index::update_filter::an_indexed_filter_update_sees_an_earlier_statement_of_its_request", "index::update_filter::a_concurrent_write_of_another_field_commits_beside_an_indexed_filter_update", "index::update_filter::a_concurrent_change_of_the_filtered_field_fails_an_indexed_filter_update", "index::update_filter::an_indexed_or_filter_update_returns_its_documents_in_collection_order", "index::update_filter_candidates::two_indexed_filter_updates_of_different_documents_both_commit", "index::update_filter_candidates::indexed_filter_updates_of_different_documents_all_commit", "index::update_filter_candidates::a_matched_document_that_stops_matching_fails_an_indexed_filter_update", "index::update_filter_candidates::a_matched_document_deleted_concurrently_fails_an_indexed_filter_update", "index::update_filter_candidates::a_document_that_starts_matching_is_left_out_of_an_indexed_filter_update", "index::update_filter_candidates::an_indexed_filter_delete_commits_beside_a_write_of_a_rejected_candidate", "index::update_filter_candidates::an_indexed_filter_upsert_commits_beside_a_write_of_a_rejected_candidate", "index::update_filter_candidates::an_indexed_filter_upsert_that_adds_fails_when_a_candidate_starts_matching", "index::update_filter_candidates::an_indexed_filter_upsert_that_adds_commits_beside_a_write_of_another_field", "index::update_filter_candidates::a_rejected_candidate_deleted_concurrently_fails_an_indexed_filter_update", "db::read::update_filter_index::an_indexed_eq_update_reads_only_the_document_the_index_names", "db::read::update_filter_index::an_indexed_or_update_reads_only_the_documents_its_branches_name", "index::update_filter_candidates::a_matched_document_that_stops_matching_fails_an_indexed_filter_delete", "index::update_filter_candidates::a_matched_document_that_stops_matching_fails_an_indexed_filter_upsert", "index::update_filter_candidates::acp::a_hidden_index_match_does_not_block_an_upsert_add"]

An `update_<Collection>`, `delete_<Collection>` or `upsert_<Collection>` whose filter a select would answer from an index, such as `_eq`, `_in` or an `_or` of them on an `@index` field with no relation or alias condition, reads the documents the index names instead of the whole collection. No client surface counts the documents a mutation reads, so a store-level test counts them: over 2000 documents, an update through `_eq` and one through an `_or` of two `_eq` branches each read fewer than 200 keys. The `update_filter` bench shows the indexed update costing what an update by `_docID` costs at 1, 1000 and 10000 documents. The documents come in collection order, as the collection scan gave them: `filter: {_or: [{objectId: {_eq: "c"}}, {objectId: {_eq: "a"}}]}` updates and returns `a`, then `c`. Every condition of the filter still decides: with `User { objectId: String @index age: Int note: String }` holding `a`, `b`, `c` aged 1, 2, 3, `filter: {objectId: {_in: ["c", "a", "z"]}, age: {_gt: 1}}` updates only `c`, and `filter: {objectId: {_in: ["c", "a"]}}` updates `a` and `c`; `delete_User(filter: {objectId: {_eq: "b"}})` deletes only `b`. A later statement of one request finds what an earlier one wrote: `first` setting `a`'s `objectId` to `z` and `second` filtering for `z` update the same document. Inside an explicit transaction, the update decides on the field its filter compares and the fields it writes, as it does without the index: an autocommit write of `note` on the matched document commits beside it, while an autocommit change of its `objectId` fails the transaction's commit with `transaction conflict. Please retry`. The update decides only on the documents its whole filter matches, not on every document the index names. With `Run { owner: String @index runId: String state: String note: String }` holding the runs `r00` to `r15` of owner `o`, all `running`, sixteen open transactions that each run `update_Run(filter: {owner: {_eq: "o"}, runId: {_eq: <its own run>}, state: {_eq: "running"}}, input: {state: "done"})` all commit, and every run is `done`. A change that takes a matched document out of the filter still fails the commit: after a transaction's `update_Run` through that filter for `r00` with `input: {note: "seen"}`, an autocommit update of `r00`'s `state` to `cancelled`, or an autocommit delete of `r00`, fails the transaction's commit with `transaction conflict. Please retry`. A document that starts matching after the update read its candidates is left out, as with a filter no index answers: with `r00` `running` and `r01` `queued`, a transaction's `update_Run(filter: {owner: {_eq: "o"}, state: {_eq: "running"}}, input: {note: "seen"})` commits after an autocommit update sets `r01` to `running`, and only `r00` carries the note. A delete and an upsert decide the same way. With `r00` and `r01` `running`, a transaction's `delete_Run` through the filter for `r00` commits after an autocommit update of `r01`'s `note`, and so does a transaction's `upsert_Run` through that filter with `update: {note: "seen"}`. An upsert that matches nothing adds a document, which rests on every document the index names being rejected, so it decides on the fields its filter compares in each of them: with `r00` and `r01` `queued`, a transaction's `upsert_Run(filter: {owner: {_eq: "o"}, runId: {_eq: "r01"}, state: {_eq: "running"}}, add: {owner: "o", runId: "r01", state: "running"}, update: {note: "seen"})` fails its commit with `transaction conflict. Please retry` after an autocommit update sets `r01` to `running`, and one `r01` is stored; a transaction's upsert for `r02`, which no run matches, commits after an autocommit update of `r01`'s `note`. Every document the index names is checked to be live, as the collection scan checks it: an autocommit delete of `r01` fails the commit of a transaction's update through the filter for `r00`.

The same matched-run conflict applies to `delete_Run` and to the update branch of `upsert_Run`: if the matched `r00` changes to `cancelled` before commit, the transaction fails with `transaction conflict. Please retry`, leaving that run and the other run unchanged by the transaction. Candidate liveness and stored version are checked independently of the compared fields. If a writable read migrates an older candidate and writes it back, validating the stored value for that write can also conflict, even when the filter ultimately rejects the candidate.

When the index-backed filter has a match but document access control hides all its matches from the caller, the upsert uses its add branch without issuing the separate compared-field check used for a filter that matched no document. For example, the caller cannot read either of another owner's runs, `r00` running and `r01` queued. An indexed upsert for a running run adds its own `r01` and can commit beside the other owner's change of their `r01` to running. The original rows remain hidden from the caller. This scenario diverges from Go's conflict behavior; it does not claim that all hidden and absent cases have identical conflict outcomes.

# `defra.index.vector.diskann.backlog-recall`: A DiskANN index returns its nearest documents behind a pending backlog

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["index::vector_diskann_backlog_recall::a_diskann_index_ranks_its_nearest_documents_beside_a_pending_backlog"]

A DiskANN vector index with the default parameters answers a similarity query with the collection's true nearest documents while a pending backlog of writes larger than its trained graph has not yet been merged. Over 3000 four-dimension documents drawn in 10 clusters, loaded in 200-document creates so the index's training threshold fires part way through and 1976 documents wait to be merged, `Item(order: {_alias: {sim: DESC}}, limit: 10)` returns, for a probe at each cluster centre, the same ten documents an exact cosine scan over all 3000 returns.

# `defra.index.vector.diskann.default-l-build`: A DiskANN index is built with a candidate list of 64 unless it sets one

- **Parents:** ["go.index.vector"]
- **Scenarios:** ["index::vector_diskann_default_l_build::a_diskann_index_without_l_build_is_built_with_64", "index::vector_diskann_default_l_build::a_diskann_index_with_l_build_keeps_it", "index::vector_diskann_default_l_build::a_diskann_index_created_without_a_block_is_stored_with_64", "index::vector_diskann_default_l_build::a_diskann_index_created_with_an_empty_block_is_stored_with_64", "index::vector_diskann_default_l_build::a_diskann_index_repeated_with_its_defaults_spelled_out_is_refused", "db::database::legacy_diskann_l_build::a_new_index_with_the_default_is_not_a_copy_of_a_legacy_index", "db::database::legacy_diskann_l_build::an_index_spelling_out_a_legacy_indexes_l_build_is_a_copy", "db::database::legacy_diskann_l_build::keep_same_reads_a_legacy_index_as_100", "db::database::legacy_diskann_l_build::keep_same_does_not_read_a_stored_64_as_100", "db::database::legacy_diskann_l_build::a_backup_restores_a_legacy_index_with_100", "db::vector::diskann_stored_l_build::an_index_stored_without_a_diskann_block_runs_with_100", "db::vector::diskann_stored_l_build::an_index_stored_with_its_l_build_runs_with_it", "db::vector::diskann_stored_l_build::a_stored_diskann_block_always_carries_its_l_build", "db::collection::if_missing::a_diskann_collection_is_the_same_as_its_sdl_that_omits_l_build", "db::collection::if_missing::a_kept_legacy_diskann_index_is_not_judged_by_the_creation_bound", "db::database::legacy_diskann_l_build::keep_same_keeps_a_collection_with_two_legacy_diskann_indexes", "db::database::legacy_diskann_l_build::a_listing_shows_a_legacy_indexes_effective_l_build", "db::database::legacy_diskann_l_build::a_backup_restores_a_legacy_index_beside_an_explicit_100", "index::vector_diskann_default_l_build::a_collection_with_two_diskann_indexes_is_kept_by_a_partly_legacy_sdl", "db::database::legacy_diskann_l_build::a_backup_does_not_restore_a_copy_of_the_targets_index", "db::database::legacy_diskann_l_build::a_backup_with_two_identical_indexes_is_refused", "http::collection_selectors::a_listed_legacy_diskann_index_carries_its_effective_block", "db::database::legacy_diskann_l_build::a_backup_restores_a_legacy_index_listed_before_an_explicit_100", "db::database::legacy_diskann_l_build::a_restored_legacy_pair_survives_export_and_import", "db::database::legacy_diskann_l_build::a_backup_with_two_legacy_copies_is_refused", "db::database::legacy_diskann_l_build::a_targets_explicit_100_and_a_backups_legacy_index_are_distinct_definitions"]

A DiskANN vector index that does not set `lBuild` is created with `LBuild` 64, the size of the candidate list its merge keeps while it links each new document into the graph, and the index listing reports `DISKANN.LBuild` as 64. This holds whether the index comes from the schema's `diskann` block or from the index API (HTTP or CLI) with no `DISKANN` block or an empty one: every DiskANN parameter is stored with the index. An index that sets `lBuild: 128` keeps 128. A second index request on the same field that leaves `lBuild` unset, or leaves out the `DISKANN` block, is the same definition as the first and is refused; one that sets `lBuild: 100` is a different index and is created.

An index created before the default changed keeps the `lBuild` it was built with: one that stored a DiskANN block keeps the value stored, and one created through the index API without a block, which stored none, keeps running with 100. It runs with 100 and is read as 100 wherever an index that exists is built, listed or compared with a new request: a new index request on its field is the same definition only when it runs with 100 (`LBuild: 100`), and a request for the default 64 is a different index and is created. Restoring a backup stores it as exported, without a block, and it still runs with 100; the duplicate check on restore compares the raw stored blocks, so a legacy index and one spelling out `lBuild: 100` are distinct definitions (see below).

Adding a collection with `IfExists::KeepSame` and a schema that leaves `lBuild` out keeps a stored collection whose DiskANN index runs with 64 or 100, because a schema that omits `lBuild` cannot be told from one that says 64, and a collection created while the default was 100 stored 100. The allowance is per index: a collection created while the default was 100 with two DiskANN indexes, one spelling out `lBuild: 100` and one omitting it, is kept by that same schema, the spelled-out one matching by equality and the omitting one by the allowance. A schema that says `lBuild: 100` against a stored 64, `lBuild: 128` against either, or a different `R`, `lSearch` or any other parameter, is a different definition and is refused. One case cannot be told apart and is kept: a schema that spells out `lBuild: 64` against a stored 100.

An index that is kept through `IfExists::KeepSame` is not judged again by today's creation bounds, including a legacy index that exceeds the insert bound of today's rules. Restoring a backup stores every index exactly as it was exported, with no DiskANN block filled in or resolved, and a restored legacy index still runs with 100. The duplicate check on restore compares raw stored definitions: two indexes are one definition exactly when their stored DiskANN blocks are equal. A legacy index stored without a DiskANN block and an index spelling out `lBuild: 100` are therefore distinct definitions, so a collection an older binary wrote with both on the same field restores in either record order and survives export and import; a target's explicit-100 index and a backup's legacy block-less index on the same field are kept beside each other as distinct stored definitions. Two copies of one stored definition are refused with `index with the same definition already exists. Name: <existing index>`: a target's differently named copy of a restored index, and a backup that stores two copies of one definition, whether both are block-less or both spell out `lBuild: 100`. The index listing reports `DISKANN.LBuild` as 100 for an index stored without a DiskANN block, and the collection listing (`GET /api/v0/collections`) carries the same `DISKANN` block.
