# `defra.query.simple.large_read_ownership`: A rendered field moves into the response

- **Parents:** ["defra"]
- **Scenarios:** ["owned_document_rendering_is_byte_identical", "owned_rendering_refuses_unrenderable_json_like_borrowed_rendering", "a_large_read_makes_a_bounded_number_of_whole_value_allocations"]

A simple query returns the same JSON bytes for each selected field and its aliases. Stored JSON deeper than 128 containers fails with `stored JSON exceeds 128 containers; replace the whole field`. With compiled queries disabled, a 20 MiB String read makes at most three allocations at least half the value's size, including stored-value read buffers. This bound covers a scan without limits, joins, ordering or ACP wrappers.

# `go.query.simple.select.unknown-field`: Selecting an undefined field is rejected

- **Parents:** ["go.query.simple.select"]
- **Scenarios:** ["query.simple.with-similarity-on-query-should-error", "query.simple.with-undefined-field", "query.simple.with-commits-field-on-collection", "query.simple.with-undefined-object-field"]

Selecting a field the type does not define fails validation with `Cannot query field "ThisFieldDoesNotExists" on type "Users".`; `query { SIMILARITY }` at the root fails with `Cannot query field "SIMILARITY" on type "Query".`. A field the type does not define given a sub-selection fails the same way, naming the field and the type: `Book { _commits { cid } }` fails with `Cannot query field "_commits" on type "Book".` (a document's commits are its `_version` field), and `Book { author { name } }` on a `Book` with no `author` fails with `Cannot query field "author" on type "Book".`.

# `go.query.simple.select.collection-isolation`: A collection query sees only its own documents

- **Parents:** ["go.query.simple.select"]
- **Scenarios:** ["query.simple.test-simple-with-eight-dummy-types-after", "query.simple.test-simple-with-eight-dummy-types-before", "query.simple.test-simple-with-eight-dummy-types-before-in-split-declaration", "query.simple.test-simple-with-seven-dummy-types-before", "query.simple.test-simple-with-seven-dummy-types-before-and-one-after", "query.simple.with-deleted-docs-in-collection2-should-not-yield-deleted-docs-on-collection1-query"]

`query { User { ... } }` returns exactly that collection's live documents however many other collections exist and in whatever order or SDL block they were declared (seven or eight extra types before or after, Go #2810); deleted documents of the next collection never appear in it (Go #3242).

# `go.query.simple.select.alias`: Field and root aliases rename result keys

- **Parents:** ["go.query.simple.select"]
- **Scenarios:** ["query.simple.alias", "query.simple.collection-alias"]

`Users { username: Name age: Age }` returns the values under the alias keys, and `allUsers: Users { ... }` returns the document list under `allUsers`. A field selected more than once, under different keys, answers its value under each of them: `Users { a: Name b: Name }`, `_docID` included, and also in a mutation's answer, a related record and a view.

# `go.query.simple.select.typename`: `__typename` meta field

- **Parents:** ["go.query.simple.select"]
- **Scenarios:** ["query.simple.typename", "query.simple.typename-alias", "query.simple.with-group-by-with-child-type-name", "query.simple.with-group-by-with-type-name"]

Selecting `__typename` (also under an alias such as `t1: __typename`) returns `"Users"` on every document, on every group row of a `groupBy` query, and on every document inside `GROUP`.

# `go.query.simple.select.show-deleted`: `showDeleted` and the `_deleted` field

- **Parents:** ["go.query.simple.select"]
- **Scenarios:** ["query.simple.with-cid-after-delete-operation-should-return-user", "query.simple.with-deleted-field"]

`User(showDeleted: true) { _deleted name }` returns deleted documents alongside live ones, with `_deleted: true` on the deleted ones; querying with the CID of the delete commit and `showDeleted: true` returns the document with `_deleted: true`.

# `go.query.simple.filter.equality.eq`: `_eq` on a non-null value

- **Parents:** ["go.query.simple.filter.equality"]
- **Scenarios:** ["query.simple.with_filter.filter-float-eq-value", "query.simple.with_filter.filter-int-eq", "query.simple.with_filter.filter-select-different-field", "query.simple.with_filter.filter-select-same-field", "query.simple.with_filter.filter-string-eq", "query.simple.with_filter.filter-string-no-match", "query.simple.with_filter.with-date-time-equals-filter-block", "query.simple.with_filter.with-eq-op-on-blob-field-should-filter", "query.simple.with_filter.with-nil-date-time-equals-and-non-nil-filter-block-should-succeed", "explain::default::filter_applied_once::filter_with_order_and_limit_returns_only_matching_documents"]

`filter: {Age: {_eq: 21}}` (and the same on Float, String and DateTime) returns only documents whose field equals the value; on a Blob field `_eq` compares `{hash, size}` (`defra.blob.filter.eq`); documents with the field unset never match, the filtered field need not be selected, and no match returns an empty list. Adding an `order` and a `limit` keeps the result to the matching documents only.

# `go.query.simple.filter.equality.eq-null`: `_eq: null` matches unset fields

- **Parents:** ["go.query.simple.filter.equality"]
- **Scenarios:** ["query.simple.with_filter.filter-float-eq-null", "query.simple.with_filter.filter-int-eq-null", "query.simple.with_filter.filter-string-eq-null", "query.simple.with_filter.with-date-time-equals-nil-filter-block"]

`filter: {Age: {_eq: null}}` on Int, Float, String and DateTime fields returns exactly the documents whose field is null or unset.

# `go.query.simple.filter.equality.neq`: `_neq` on a non-null value

- **Parents:** ["go.query.simple.filter.equality"]
- **Scenarios:** ["query.simple.with_filter.filter-bool-neq-false", "query.simple.with_filter.filter-bool-neq-true", "query.simple.with_filter.filter-float-neq-value", "query.simple.with_filter.filter-int-neq", "query.simple.with_filter.filter-string-neq-value", "query.simple.with_filter.with-date-time-not-equals-filter-block", "query.simple.with_filter.with-nil-date-time-not-equal-and-non-nil-filter-block-should-succeed"]

`filter: {X: {_neq: v}}` on Int, Float, String, DateTime and Boolean returns every document whose field differs from `v`, including documents where the field is unset (e.g. `Verified: {_neq: true}` returns the `false` and the unset documents).

# `go.query.simple.filter.equality.neq-null`: `_neq: null` matches set fields

- **Parents:** ["go.query.simple.filter.equality"]
- **Scenarios:** ["query.simple.with_filter.filter-bool-neq-null", "query.simple.with_filter.filter-float-neq-null", "query.simple.with_filter.filter-int-neq-null", "query.simple.with_filter.filter-string-neq-null", "query.simple.with_filter.with-date-time-not-equals-nil-filter-block"]

`filter: {X: {_neq: null}}` on Int, Float, String, DateTime and Boolean returns exactly the documents whose field has a value (a Boolean `false` counts as a value).

# `go.query.simple.filter.range.gt`: `_gt` on a non-null value

- **Parents:** ["go.query.simple.filter.range"]
- **Scenarios:** ["query.simple.with_filter.filter-float-gt-all", "query.simple.with_filter.filter-float-gt-integer-bound", "query.simple.with_filter.filter-float-gt-none", "query.simple.with_filter.filter-float-gt-one", "query.simple.with_filter.filter-int-gt-all", "query.simple.with_filter.filter-int-gt-none", "query.simple.with_filter.filter-int-gt-one", "query.simple.with_filter.with-date-time-gtfilter-block-with-equal-value", "query.simple.with_filter.with-date-time-gtfilter-block-with-greater-value", "query.simple.with_filter.with-date-time-gtfilter-block-with-lesser-value", "query.simple.with_filter.with-nil-date-time-gtand-non-nil-filter-block-should-succeed", "query::simple::with_filter::negative_fraction::negative_fraction_ranges"]

`filter: {Age: {_gt: 20}}` returns documents whose value is strictly greater (zero, one or all may match); a Float field accepts an Int operand (`HeightM: {_gt: 2}`), DateTime compares RFC 3339 instants across offsets, and documents with the field unset never match a non-null operand.

# `go.query.simple.filter.range.geq`: `_geq` on a non-null value

- **Parents:** ["go.query.simple.filter.range"]
- **Scenarios:** ["query.simple.with_filter.filter-float-geq-equal", "query.simple.with_filter.filter-float-geq-greater", "query.simple.with_filter.filter-float-geq-integer-bound", "query.simple.with_filter.filter-int-geq-equal", "query.simple.with_filter.filter-int-geq-greater", "query.simple.with_filter.with-date-time-gefilter-block-with-equal-value", "query.simple.with_filter.with-date-time-gefilter-block-with-greater-value", "query.simple.with_filter.with-date-time-gefilter-block-with-lesser-value", "query.simple.with_filter.with-nil-date-time-geand-non-nil-filter-block-should-succeed", "query::simple::with_filter::negative_fraction::negative_fraction_ranges"]

`filter: {Age: {_geq: 32}}` returns documents whose value is greater than or equal to the operand, an equal value included; Float accepts Int operands and fine-grained values like `2.0999999999999`; documents with the field unset do not match.

# `go.query.simple.filter.range.lt`: `_lt` on a non-null value

- **Parents:** ["go.query.simple.filter.range"]
- **Scenarios:** ["query.simple.with_filter.filter-float-lt-integer-bound", "query.simple.with_filter.filter-float-lt-one", "query.simple.with_filter.filter-int-lt-one", "query.simple.with_filter.with-date-time-ltfilter-block-with-greater-value", "query.simple.with_filter.with-nil-date-time-ltand-non-nil-filter-block-should-succeed", "query::simple::with_filter::negative_fraction::negative_fraction_ranges"]

`filter: {Age: {_lt: 22}}` returns documents whose value is strictly less than the operand (Int operand accepted on Float); documents with the field unset do not match a non-null operand.

# `go.query.simple.filter.range.leq`: `_leq` on a non-null value

- **Parents:** ["go.query.simple.filter.range"]
- **Scenarios:** ["query.simple.with_filter.filter-float-leq-equal", "query.simple.with_filter.filter-float-leq-integer-bound", "query.simple.with_filter.filter-float-leq-less", "query.simple.with_filter.filter-int-leq-equal", "query.simple.with_filter.filter-int-leq-less", "query.simple.with_filter.with-date-time-lefilter-block-with-equal-value", "query.simple.with_filter.with-date-time-lefilter-block-with-greater-value", "query.simple.with_filter.with-nil-date-time-leand-non-nil-filter-block-should-succeed", "query::simple::with_filter::negative_fraction::negative_fraction_ranges"]

`filter: {Age: {_leq: 21}}` returns documents whose value is less than or equal to the operand, an equal value included (Int operand accepted on Float); documents with the field unset do not match a non-null operand.

# `go.query.simple.filter.range.null-operand`: Range operators with a `null` operand

- **Parents:** ["go.query.simple.filter.range"]
- **Scenarios:** ["query.simple.with_filter.filter-float-geq-null", "query.simple.with_filter.filter-float-gt-null", "query.simple.with_filter.filter-float-leq-null", "query.simple.with_filter.filter-float-lt-null", "query.simple.with_filter.filter-int-geq-null", "query.simple.with_filter.filter-int-gt-null", "query.simple.with_filter.filter-int-leq-null", "query.simple.with_filter.filter-int-lt-null", "query.simple.with_filter.with-date-time-gefilter-block-with-nil-value", "query.simple.with_filter.with-date-time-gtfilter-block-with-nil-value", "query.simple.with_filter.with-date-time-lefilter-block-with-null-value", "query.simple.with_filter.with-date-time-ltfilter-block-with-null-value"]

On Int, Float and DateTime, `null` sorts below every value: `{_gt: null}` returns documents with the field set, `{_geq: null}` returns all documents, `{_lt: null}` returns none, and `{_leq: null}` returns only documents with the field unset.

# `go.query.simple.filter.membership`: `_in` and `_nin`

- **Parents:** ["go.query.simple.filter"]
- **Scenarios:** ["query.simple.with_filter.with-in-op-on-blob-field-should-filter", "query.simple.with_filter.with-int-in-filter", "query.simple.with_filter.with-int-in-filter-on-float", "query.simple.with_filter.with-int-in-filter-with-null-value", "query.simple.with_filter.with-not-in-filter"]

`filter: {Age: {_in: [19, 40, 55]}}` returns documents whose value is in the list; a `null` element also matches documents with the field unset, Int elements match equal Float values (`HeightM: {_in: [21, 21.2]}` matches 21.0 and 21.2), and on a Blob field the list holds values compared by `{hash, size}` (`defra.blob.filter.in`). `_nin: [19, 40, 55, null]` returns documents whose value is set and not in the list.

# `go.query.simple.filter.pattern.like`: `_like` and `_ilike`

- **Parents:** ["go.query.simple.filter.pattern"]
- **Scenarios:** ["query.simple.with_filter.with-case-insensitive-like-should-match-string", "query.simple.with_filter.with-case-insensitive-like-string-should-match-exact-string", "query.simple.with_filter.with-case-insensitive-like-string-should-match-prefix-string", "query.simple.with_filter.with-case-insensitive-like-string-should-match-suffix-string", "query.simple.with_filter.with-like-op-on-blob-field-should-filter", "query.simple.with_filter.with-like-string-contains-filter-block-as-prefix-string", "query.simple.with_filter.with-like-string-contains-filter-block-as-suffix-string", "query.simple.with_filter.with-like-string-contains-filter-block-contains-string", "query.simple.with_filter.with-like-string-contains-filter-block-contains-string-muplitple-results", "query.simple.with_filter.with-like-string-contains-filter-block-exact-string", "query.simple.with_filter.with-like-string-contains-filter-block-has-both", "query.simple.with_filter.with-like-string-contains-filter-block-has-either", "query.simple.with_filter.with-like-string-contains-filter-block-has-start-and-end", "query.simple.with_filter.with-like-string-contains-filter-block-prop-not-set"]

`_like` matches contains (`"%Stormborn%"`), prefix (`"Viserys%"`), suffix (`"%Andals"`), exact and start-and-end (`"Daenerys%Name"`) patterns case-sensitively; `_ilike` does the same ignoring case. Patterns combine under `_and`/`_or`, documents with the field unset never match, and `_like` on a Blob field is refused (`defra.blob.filter.like`).

# `go.query.simple.filter.pattern.nlike`: `_nlike` and `_nilike`

- **Parents:** ["go.query.simple.filter.pattern"]
- **Scenarios:** ["query.simple.with_filter.with-not-case-insensitive-like-string-match-exact-string", "query.simple.with_filter.with-not-case-insensitive-like-string-should-match-prefix-string", "query.simple.with_filter.with-not-case-insensitive-like-string-should-match-string", "query.simple.with_filter.with-not-case-insensitive-like-string-should-match-suffix-string", "query.simple.with_filter.with-not-like-string-contains-filter-block-as-prefix-string", "query.simple.with_filter.with-not-like-string-contains-filter-block-as-suffix-string", "query.simple.with_filter.with-not-like-string-contains-filter-block-contains-string", "query.simple.with_filter.with-not-like-string-contains-filter-block-contains-string-muplitple-results", "query.simple.with_filter.with-not-like-string-contains-filter-block-exact-string", "query.simple.with_filter.with-not-like-string-contains-filter-block-has-both", "query.simple.with_filter.with-not-like-string-contains-filter-block-has-either", "query.simple.with_filter.with-not-like-string-contains-filter-block-has-start-and-end", "query.simple.with_filter.with-not-like-string-contains-filter-block-prop-not-set"]

`_nlike` (case-sensitive) and `_nilike` (case-insensitive) return the documents that the matching `_like`/`_ilike` pattern would not, for contains, prefix, suffix, exact and start-and-end patterns and under `_and`/`_or`.

# `go.query.simple.filter.logical.and-or`: `_and` and `_or`, including list-field `_all`/`_any`

- **Parents:** ["go.query.simple.filter.logical"]
- **Scenarios:** ["query.simple.with_filter.filter-and", "query.simple.with_filter.filter-or", "query.simple.with_filter.with-inline-int-array-equal-to-xor-yfilter-succeeds", "query.simple.with_filter.with-inline-int-array-greater-than-and-less-than-filter-succeeds"]

`_and: [{Age: {_gt: 20}}, {Age: {_lt: 50}}]` returns documents matching every condition and `_or: [...]` documents matching any; on an `[Int]` field, `{FavoriteNumbers: {_all: {...}}}` requires every element to match and `{_any: {...}}` at least one.

# `go.query.simple.filter.logical.not`: `_not`

- **Parents:** ["go.query.simple.filter.logical"]
- **Scenarios:** ["query.simple.with_filter.with-empty-not-filter-return-error", "query.simple.with_filter.with-not-and-comparison-xfilter-no-error", "query.simple.with_filter.with-not-equal-to-xand-not-yfilter-no-error", "query.simple.with_filter.with-not-equal-to-xfilter-no-error", "query.simple.with_filter.with-not-equal-to-xor-yfilter-no-error"]
- **Go-Bug-Suspect:** "'_not: {}' returns an empty list with no error although the test is named '..._ReturnError', so the intended result is unclear"

`_not: {cond}` returns the documents not matching `cond`, including compound `_or` conditions and a nested `_not` beside a field condition. `_not: {}` returns no documents.

# `go.query.simple.filter.alias`: Filtering on aliased fields with `_alias`

- **Parents:** ["go.query.simple.filter"]
- **Scenarios:** ["query.simple.with_filter.with-alias-equals-filter-block-should-filter", "query.simple.with_filter.with-alias-with-compound-should-match-filter", "query.simple.with_filter.with-compound-alias-should-match-filter", "query.simple.with_filter.with-empty-alias-should-not-filter", "query.simple.with_filter.with-non-aliased-field-should-match-filter", "query.simple.with_filter.with-non-existant-alias-should-return-error", "query.simple.with_filter.with-non-object-alias-should-filter-all", "query.simple.with_filter.with-null-alias-should-filter-all"]
- **Go-Bug-Suspect:** "'_alias: null' and '_alias: 1' silently return no documents instead of being ignored or rejected, while the order counterpart '_alias: 1' errors with 'invalid order input'"

`filter: {_alias: {UserAge: {_eq: 21}}}` filters on the selection aliased `UserAge` (or on an unaliased field name such as `Age`), and `_alias` works both inside `_and` and with `_and` inside it. `_alias: {}` does not filter, `_alias: null` and `_alias: 1` return an empty list, and an alias that is not selected fails with `field or alias not found. Name: UserAge`.

# `go.query.simple.filter.null-input.arguments`: `null` top-level arguments are ignored

- **Parents:** ["go.query.simple.filter.null-input"]
- **Scenarios:** ["query.simple.with-null-cid-succeeds", "query.simple.with-null-doc-id-succeeds", "query.simple.with-null-doc-ids-succeeds", "query.simple.with-null-filter-succeeds", "query.simple.with-null-group-by-succeeds", "query.simple.with-null-limit-succeed", "query.simple.with-null-offset-succeeds", "query.simple.with-null-order-fields-succeeds", "query.simple.with-null-order-succeeds", "query.simple.with-null-show-deleted-succeeds"]

`Users(filter: null)`, `order: null`, `order: {Name: null}`, `limit: null`, `offset: null`, `docID: null`, `cid: null`, `groupBy: null` and `showDeleted: null` each behave as if the argument were absent and return the documents without error.

# `go.query.simple.filter.null-input.logical`: `null` logical operators and list elements

- **Parents:** ["go.query.simple.filter.null-input"]
- **Scenarios:** ["query.simple.with-filter-with-null-and-element-returns-error", "query.simple.with-filter-with-null-and-succeeds", "query.simple.with-filter-with-null-not-succeeds", "query.simple.with-filter-with-null-or-element-returns-error", "query.simple.with-filter-with-null-or-succeeds"]

`filter: {_or: null}`, `{_and: null}` and `{_not: null}` are ignored and return the documents; a `null` element inside the list (`_or: [null]`, `_and: [null]`) fails validation with `Expected "UsersFilterArg!", found null`.

# `go.query.simple.filter.null-input.field`: `null` as a field condition

- **Parents:** ["go.query.simple.filter.null-input"]
- **Scenarios:** ["query.simple.with-filter-with-null-and-field-returns-error", "query.simple.with-filter-with-null-not-field-succeeds", "query.simple.with-filter-with-null-or-field-returns-error", "query.simple.with-null-filter-fields-succeeds"]

A field condition given as `null` (`filter: {Name: null}`, also inside `_or: [{Name: null}]` and `_and: [{Name: null}]`) is accepted and returns the document whose `Name` is null; `_not: {Name: null}` returns a document whose `Name` is set. Two tests are named `..._ReturnsError` but assert success.

# `go.query.simple.doc-id.argument`: `docID` argument, single or list

- **Parents:** ["go.query.simple.doc-id"]
- **Scenarios:** ["query.simple.returns-nothin-given-empty-doc-ids-filter", "query.simple.test-query-with-doc-ids-filter-duplicate-doc-ids", "query.simple.test-query-with-doc-ids-filter-single-target-found", "query.simple.test-query-with-doc-ids-filter-single-target-not-found", "query.simple.with-doc-idfilter-multiple-documents-target-found", "query.simple.with-doc-idfilter-single-document-target-found", "query.simple.with-doc-idfilter-target-not-found", "query.simple.with-doc-ids-filter-all-found-from-multiple-targets", "query.simple.with-doc-ids-filter-one-found-from-multiple-targets"]

`Users(docID: "bae-...")` or `docID: [...]` returns only the listed documents that exist, once each even when an ID is repeated; an unknown DocID returns an empty list without error, and `docID: []` returns an empty list.

# `go.query.simple.doc-id.filter`: `_docID` in `filter`

- **Parents:** ["go.query.simple.doc-id"]
- **Scenarios:** ["query.simple.with-doc-idfilter-block", "query.simple.with-doc-idfilter-in-block", "query::simple::with_doc_id_exclusions::negated_filters_return_the_complement", "query::simple::with_doc_id_exclusions::negated_filters_return_the_complement_volcano"]

`filter: {_docID: {_eq: "<id>"}}` returns that document and `filter: {_docID: {_in: [...]}}` returns the listed ones. `_neq` excludes one ID and `_nin` excludes the listed IDs, just as wrapping the corresponding `_eq` or `_in` filter in `_not` does. Unknown IDs exclude nothing. `_nin: []` returns every document, and `_nin` listing every ID returns none.

# `go.query.simple.order.single-field`: Ordering by one field

- **Parents:** ["go.query.simple.order"]
- **Scenarios:** ["query.simple.order-int-ascending", "query.simple.order-int-descending", "query.simple.orders-by-doc-id", "query.simple.wit-float64-order-descending", "query.simple.with-blob-order-ascending", "query.simple.with-blob-order-descending", "query.simple.with-date-time-order-ascending", "query.simple.with-date-time-order-descending", "query.simple.with-empty-order", "query.simple.with-float32-order-ascending", "query.simple.with-float32-order-descending", "query.simple.with-float64-order-ascending", "query.simple.with-numeric-greater-than-filter-and-numeric-order-descending"]

`order: {Age: ASC}` / `DESC` sorts by Int, Float32, Float64, DateTime or `_docID` in the requested direction, and ordering by a Blob field is refused (`defra.blob.filter.order`); ordering combines with `filter`, and `order: {}` returns documents unsorted without error.

# `go.query.simple.order.multi-field`: Ordering by a list of fields

- **Parents:** ["go.query.simple.order"]
- **Scenarios:** ["query.simple.order-multiple-asc-asc", "query.simple.order-multiple-asc-desc", "query.simple.order-multiple-desc-asc", "query.simple.order-multiple-desc-desc", "query.simple.with-numeric-order-descending-and-boolean-order-ascending"]

`order: [{Name: ASC}, {Age: DESC}]` sorts by the first entry and breaks ties with the next, in every ASC/DESC combination.

# `defra.query.numeric.exact_comparison`: Adjacent large Int values filter and sort separately

- **Parents:** ["go.query.simple"]
- **Scenarios:** ["query::numeric_comparison::adjacent_large_ints_filter_and_sort_separately"]

For documents with `Age` values `9007199254740992` and `9007199254740993`, `_eq` on either value matches only that document, `_gt` on the lower value matches only the higher one, and `_lt` on the higher value matches only the lower one. Ordering by `Age` puts the lower value first in ASC and the higher value first in DESC, even if a secondary sort would put them in the opposite order.

# `go.query.simple.order.validation`: Invalid order arguments are rejected

- **Parents:** ["go.query.simple.order"]
- **Scenarios:** ["query.simple.with-invalid-order-enum-returns-error", "query.simple.with-multiple-order-fields-nested-within-multple-fields-returns-error", "query.simple.with-multiple-order-fields-returns-error"]

`order: {Age: INVALID}` fails with `Argument "order" has invalid value {Age: INVALID}`; an order object naming two fields (`{Age: ASC, Name: DESC}`, also as a list element) fails with `each order argument can only define one field`.

# `go.query.simple.order.alias`: Ordering by aliased fields with `_alias`

- **Parents:** ["go.query.simple.order"]
- **Scenarios:** ["query.simple.order-alias", "query.simple.order-alias-unaliased-field", "query.simple.with-alias-order-on-non-existant-field-should-error", "query.simple.with-compound-alias-order-should-order-results", "query.simple.with-empty-alias-order-should-do-nothing", "query.simple.with-int-alias-order-should-error", "query.simple.with-invalid-alias-order-should-error", "query.simple.with-null-alias-order-should-do-nothing"]

`order: {_alias: {UserAge: ASC}}` sorts by the selection aliased `UserAge` (or an unaliased field name), and a list of `_alias` entries sorts by each in turn. `_alias: {}` and `_alias: null` leave order unchanged; an unselected alias fails with `field or alias not found. Name: UserAge`, a bad direction with `invalid order direction`, and `_alias: 1` with `invalid order input`.

# `go.query.simple.order.aggregate-alias`: Ordering by an aliased per-document aggregate

- **Parents:** ["go.query.simple.order"]
- **Scenarios:** ["query.simple.with-average-with-order-succeeds", "query.simple.with-max-with-order-succeeds", "query.simple.with-min-with-order-succeeds", "query.simple.with-sum-with-order-succeeds"]

Inside a document, `total: AVG(HeightM: {}, Age: {})` (and `MAX`, `MIN`, `SUM`) aggregates over the listed scalar fields of that document, and `order: {_alias: {total: DESC}}` / `ASC` sorts documents by that computed value.

# `defra.query.numeric.empty_max_alias`: An empty relation's MAX is null, not zero

- **Parents:** ["go.query.one_to_many.aggregate"]
- **Scenarios:** ["query::numeric_comparison::an_empty_relation_max_is_not_zero"]

For an author with no published books, `maxRating: MAX(published: {field: rating})` returns `null`. Filtering on `_alias: {maxRating: ...}` with a numeric bound never matches that null under `_lt`, `_leq`, `_gt`, or `_geq`, and `_eq: 0` does not match it either. Ordering by `_alias: {maxRating: ASC}` puts the empty author's row before authors with numeric maxima, including a maximum of zero.

When the aggregate values tie, a secondary string key compares the strings themselves: `"Z\nEmpty"` sorts before `"Z Empty"`, not after it as the escaped JSON spelling would.

# `go.query.simple.limit-offset`: `limit` and `offset`

- **Parents:** ["go.query.simple"]
- **Scenarios:** ["query.simple.limit-one", "query.simple.limit-one-offset-one", "query.simple.limit-over-total", "query.simple.limit-two", "query.simple.limit-two-offset-two", "query.simple.limit-zero", "query.simple.limit-zero-offset-zero", "query.simple.offset-one", "query.simple.offset-over-total", "query.simple.offset-two", "query.simple.offset-zero"]

`Users(limit: n, offset: m)` skips the first `m` documents and returns at most `n`; `limit: 0` means no limit, `offset: 0` skips nothing, and a limit or offset beyond the document count returns the remaining documents (or none).

# `go.query.simple.aggregate.validation`: Aggregates without a target are rejected

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query.simple.with-average-on-undefined-field", "query.simple.with-average-on-undefined-object", "query.simple.with-count-on-undefined", "query.simple.with-max-on-undefined-field-returns-error", "query.simple.with-max-on-undefined-object-returns-error", "query.simple.with-min-on-undefined-field-returns-error", "query.simple.with-min-on-undefined-object-returns-error", "query.simple.with-sum-on-undefined-field", "query.simple.with-sum-on-undefined-object"]

A bare `query { AVG }` (likewise `COUNT`, `SUM`, `MIN`, `MAX`) fails with `aggregate must be provided with a property to aggregate`; `AVG(Users: {})` (likewise `SUM`, `MIN`, `MAX`) without `field` fails with `Argument "Users" has invalid value {}.\nIn field "field": Expected "UsersNumericFieldsArg!", found null.`.

# `go.query.simple.aggregate.count`: `COUNT`

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query.simple.with-aliased-count-on-empty-collection-succeeds", "query.simple.with-count", "query.simple.with-count-on-empty-collection", "query.simple.with-count-with-date-time-filter", "query.simple.with-count-with-filter"]

`COUNT(Users: {})` returns the number of documents (0 on an empty collection, also under an alias such as `number:`), and `COUNT(Users: {filter: {...}})` counts only documents matching the filter, DateTime comparisons included.

# `go.query.simple.aggregate.count-group-by`: `COUNT` with `groupBy` counts groups

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query.simple.with-count-with-group-by-all-same-group-value", "query.simple.with-count-with-group-by-and-filter", "query.simple.with-count-with-group-by-on-empty-collection", "query.simple.with-count-with-group-by-on-multiple-fields", "query.simple.with-count-with-group-by-on-single-field"]

`COUNT(Users: {groupBy: [Age]})` returns the number of distinct groups (distinct value tuples for `[Age, Name]`), 0 on an empty collection, 1 when all documents share a value, and applies `filter` before grouping.

# `go.query.simple.aggregate.sum`: `SUM`

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query.simple.with-sum", "query.simple.with-sum-on-empty-collection", "query.simple.with-sum-with-filter"]

`SUM(Users: {field: Age})` returns the total of the field over all documents (0 on an empty collection), restricted to filter matches when `filter` is given.

# `defra.query.sum.exact_integer`: `SUM` preserves exact Int totals

- **Parents:** ["go.query.simple.aggregate.sum", "go.query.simple.group.aggregate.of-same"]
- **Scenarios:** ["query::exact_sum::nested_integer_sums_preserve_exact_totals", "query::exact_sum::mixed_sources_sum_in_floating_point_from_the_first_value"]

`SUM` over signed 64-bit Int values returns the exact total when it fits in a signed 64-bit integer, including odd totals above `2^53` and cancellation between large positive and negative values. For nested `SUM(GROUP: {field: SUM})`, this applies when the inner totals and the final total all fit: the `Cancel` group in the tagged scenario has inner totals of `9007199254740993` and `-9007199254740992`, and returns `1`. A `SUM` over a floating-point source still uses floating-point arithmetic, even if a subtotal is rendered as a whole JSON number and read by an outer `SUM` under an alias. Exactness applies to the selected operands; it does not specify filter comparisons, ordering, or what an executor returns for a total outside `i64`.

When one `SUM` names both Int and floating-point sources, it adds in floating point from the first value, in the requested order. A declared floating-point source selects that arithmetic even if it is empty or comes last. For example, with `testScores: [9007199254740992, 1, 1]` and `pageRatings: [0.5]`, both `SUM(testScores: {}, pageRatings: {})` and `SUM(pageRatings: {}, testScores: {})` return `9007199254740992`. An inline Float32 array still adds its own values in Float32 before contributing its subtotal; a Float32 field of a related document is widened before it is added.

# `defra.query.aggregate.filtered-any-size`: Filtered totals work at any number of matches

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query::filtered_totals::filtered_totals_cover_every_match_of_a_large_collection"]

`COUNT`, `SUM` and `AVG` with a `filter` cover every matching document, however many match, and so does `COUNT(GROUP: {})` in a filtered selection with `groupBy`. With 8,000 documents whose `amount` runs from 0 to 7999, of which the first three in every twenty match, `COUNT` returns `1200`, `SUM` of `amount` returns `4789200`, `AVG` returns `3991`, and grouping the matches by the filtered field returns one group with a count of `1200`.

# `go.query.simple.aggregate.average`: `AVG`

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query.simple.with-aliased-average-on-empty-collection-succeeds", "query.simple.with-average", "query.simple.with-average-on-empty-collection", "query.simple.with-average-with-date-time-filter", "query.simple.with-average-with-filter"]

`AVG(Users: {field: Age})` returns the mean as a Float (`0` on an empty collection, also under an alias), restricted to filter matches when `filter` is given, DateTime filters included.

# `go.query.simple.aggregate.min-max`: `MIN` and `MAX`

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query.simple.with-aliased-max-on-empty-collection-succeeds", "query.simple.with-aliased-min-on-empty-collection-succeeds", "query.simple.with-max-filter-succeeds", "query.simple.with-max-on-empty-collection-succeeds", "query.simple.with-max-succeeds", "query.simple.with-min-filter-succeeds", "query.simple.with-min-on-empty-collection-succeeds", "query.simple.with-min-succeeds"]

`MAX(Users: {field: Age})` / `MIN(...)` return the largest / smallest value of the field (Int stays Int), restricted to filter matches when `filter` is given; on an empty collection they return `null`, also under an alias.

# `go.query.simple.aggregate.int64-extreme`: `MAX` of a 64-bit Int

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query.simple.with-max-and-max-value-int-succeeds", "query.simple.with-min-and-max-value-int-succeeds"]
- **Scope:** "client types: go, cli, http (not JS); mutation types: collection save and collection named (not GraphQL), because the document is created with Age = math.MaxInt64"
- **Go-Bug-Suspect:** "'TestQuerySimple_WithMinAndMaxValueInt_Succeeds' queries 'MAX', not 'MIN', so 'MIN' at MaxInt64 is untested"

With a document whose `Age` is `9223372036854775807`, `MAX(Users: {field: Age})` returns exactly `9223372036854775807` with no float precision loss.

# `defra.query.simple.aggregate.min-max-exact-int`: `MIN` and `MAX` of an Int beyond 2^53

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query::simple::with_min_max_large_int::query_simple_with_min_and_max_of_large_scalar_int_succeeds", "query::simple::with_min_max_large_int::query_simple_with_top_level_min_and_max_of_large_int_succeeds", "query::simple::with_min_max_large_int::query_simple_with_filtered_min_and_max_of_large_int_succeeds", "query::simple::with_min_max_large_int::query_simple_with_group_min_and_max_of_large_int_succeeds", "query::simple::with_min_max_large_int::query_inline_int_array_with_min_and_max_of_large_int_succeeds", "query::simple::with_min_max_large_int::query_one_to_many_with_min_and_max_of_large_int_succeeds"]

`MIN` and `MAX` over Int values return the smallest or largest value exactly, as it was stored, however large it is. With documents whose `Age` is `9007199254740993` and `9007199254740995`, `MIN(Users: {field: Age})` returns `9007199254740993` and `MAX(...)` returns `9007199254740995`, never a value rounded to the nearest float such as `9007199254740992` or `9007199254740996`. This holds for a document's own scalar field (`Users { MIN(Age: {}) }`), a top-level aggregate with or without a filter, `GROUP`, an inline `[Int]` array, and a one-to-many relation.

# `go.query.simple.aggregate.non-nillable`: Aggregates over non-nullable fields

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query.simple.with-average-on-non-nillable-float32", "query.simple.with-average-on-non-nillable-float64", "query.simple.with-average-on-non-nillable-int", "query.simple.with-count-on-non-nillable-float32", "query.simple.with-count-on-non-nillable-float64", "query.simple.with-count-on-non-nillable-int", "query.simple.with-max-on-non-nillable-float32", "query.simple.with-max-on-non-nillable-float64", "query.simple.with-max-on-non-nillable-int", "query.simple.with-min-on-non-nillable-float32", "query.simple.with-min-on-non-nillable-float64", "query.simple.with-min-on-non-nillable-int", "query.simple.with-sum-on-non-nillable-float32", "query.simple.with-sum-on-non-nillable-float64", "query.simple.with-sum-on-non-nillable-int"]
- **Go-Bug-Suspect:** "on 'score: Int!' the tests expect 'MAX'/'MIN' as float64 (30, 10) and 'SUM' as int64, while 'MAX' on nullable 'Age: Int' expects int64; possibly a type quirk or only harness numeric normalisation"

`SUM`, `AVG`, `MIN`, `MAX` and `COUNT` work on `Int!`, `Float64!` and `Float32!` fields (e.g. scores 10, 20, 30 give SUM 60, AVG 20, MIN 10, MAX 30, COUNT 3).

# `go.query.simple.group.basic`: Grouping by one or more fields

- **Parents:** ["go.query.simple.group"]
- **Scenarios:** ["query.simple.with-group-by-boolean-then-number", "query.simple.with-group-by-date-time", "query.simple.with-group-by-empty", "query.simple.with-group-by-number", "query.simple.with-group-by-number-with-group-string", "query.simple.with-group-by-string", "query.simple.with-group-by-string-then-boolean", "query.simple.with-group-by-string-with-inner-group-boolean", "query.simple.with-group-by-without-grouped-field-selected-with-inner-group"]

`Users(groupBy: [Age]) { Age GROUP { Name } }` returns one row per distinct value (Int, String, Boolean, DateTime) with the grouped documents under `GROUP`; several fields group by value tuple, `GROUP(groupBy: [...])` nests a further grouping, and `groupBy: []` puts every document in one group.

# `go.query.simple.group.undefined-value`: Documents with the grouped field unset

- **Parents:** ["go.query.simple.group"]
- **Scenarios:** ["query.simple.with-group-by-number-on-undefined", "query.simple.with-group-by-number-on-undefined-with-children"]

Documents whose grouped field is unset form one group with key `null` (e.g. `{"Age": null}`), alongside the groups of set values.

# `go.query.simple.group.validation`: Invalid grouped selections are rejected

- **Parents:** ["go.query.simple.group"]
- **Scenarios:** ["query.simple.errors-with-non-group-fields-selected", "query.simple.with-group-by-number-with-count-on-inner-non-existant-group", "query.simple.with-group-by-number-with-undefined-field", "query.simple.with-group-by-string-without-rendered-group-and-average-of-undefined", "query.simple.with-group-by-string-without-rendered-group-and-max-of-undefined-returns-error", "query.simple.with-group-by-string-without-rendered-group-and-min-of-undefined-returns-error", "query.simple.with-group-by-string-without-rendered-group-and-sum-of-undefined", "query.simple.without-group-by-with-count-on-group"]

Selecting a non-grouped field at group level fails with `cannot select a non-group-by field at group-level`; `COUNT(GROUP: {})` outside a `groupBy` level (also inside `GROUP` with no inner groupBy) fails with `group may only be referenced when within a groupBy request`; a bare `COUNT`, `AVG`, `SUM`, `MIN` or `MAX` at group level fails with `aggregate must be provided with a property to aggregate`.

# `go.query.simple.group.filter`: Filtering groups and their documents

- **Parents:** ["go.query.simple.group"]
- **Scenarios:** ["query.simple.with-group-by-string-with-group-number-filter", "query.simple.with-group-by-string-with-group-number-with-parent-filter", "query.simple.with-group-by-string-with-inner-group-boolean-then-inner-number-filter-that-excludes-all", "query.simple.with-group-by-string-with-multiple-group-number-filter", "query.simple.with-group-by-string-with-unrendered-group-number-with-parent-filter"]

A root `filter` applies before grouping, so groups with no matching documents disappear; `GROUP(filter: {...})` filters only the documents inside each group (groups stay, possibly with an empty `GROUP`), independently for each aliased `GROUP` and at nested levels.

# `go.query.simple.group.limit-offset`: Paging groups and their documents

- **Parents:** ["go.query.simple.group"]
- **Scenarios:** ["query.simple.with-group-by-number-with-group-limit", "query.simple.with-group-by-number-with-group-limit-and-offset", "query.simple.with-group-by-number-with-group-limit-and-root-order", "query.simple.with-group-by-number-with-limit-and-group-with-higher-limit", "query.simple.with-group-by-number-with-limit-and-group-with-lower-limit", "query.simple.with-group-by-number-with-limit-and-offset-and-with-group-limit-and-offset", "query.simple.with-group-by-number-with-multiple-groups-with-different-limits"]

Root `limit`/`offset` page the group rows; `GROUP(limit: n, offset: m)` pages documents within each group, independently per aliased `GROUP` and combined with root `order`.

# `go.query.simple.group.doc-id`: `docID` on `GROUP`

- **Parents:** ["go.query.simple.group"]
- **Scenarios:** ["query.simple.with-group-by-with-group-with-doc-id", "query.simple.with-group-by-with-group-with-doc-ids"]

`GROUP(docID: "<id>")` or `GROUP(docID: [...])` keeps only those documents inside each group; every group row is still returned, with an empty `GROUP` where none match.

# `go.query.simple.group.aggregate.count`: `COUNT(GROUP: {})`

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-number-with-rendered-group-and-child-count", "query.simple.with-group-by-number-without-rendered-group-and-aliases-child-count", "query.simple.with-group-by-number-without-rendered-group-and-child-count", "query.simple.with-group-by-number-without-rendered-group-and-child-count-on-empty-collection", "query.simple.with-group-by-number-without-rendered-group-and-duplicated-aliased-child-counts"]

`COUNT(GROUP: {})` returns each group's document count, with or without `GROUP` also selected and under one or several aliases; an empty collection returns no rows.

# `go.query.simple.group.aggregate.sum`: `SUM(GROUP: {field})`

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-string-without-rendered-group-and-child-empty-float-sum", "query.simple.with-group-by-string-without-rendered-group-and-child-float-sum", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-sum", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-sum-on-empty-collection", "query.simple.with-group-by-string-without-rendered-group-and-child-nil-sum"]

`SUM(GROUP: {field: Age})` returns each group's total over Int (negative values included) or Float fields, ignoring documents where the field is unset; an empty collection returns no rows.

# `go.query.simple.group.aggregate.average`: `AVG(GROUP: {field})`

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-string-without-rendered-group-and-child-empty-float-average", "query.simple.with-group-by-string-without-rendered-group-and-child-float-average", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-average", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-average-on-empty-collection", "query.simple.with-group-by-string-without-rendered-group-and-child-nil-average"]

`AVG(GROUP: {field: Age})` returns each group's mean over Int (negative values included) or Float fields, ignoring documents where the field is unset; a group with no set values averages to 0, and an empty collection returns no rows.

# `go.query.simple.group.aggregate.min-max`: `MIN` and `MAX` over `GROUP`

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-string-without-rendered-group-and-child-empty-float-max-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-empty-float-min-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-float-max-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-float-min-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-max-on-empty-collection-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-max-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-min-on-empty-collection-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-min-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-nil-max-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-nil-min-succeeds"]

`MAX(GROUP: {field: Age})` / `MIN(...)` return each group's largest / smallest value over Int (negative values included) or Float fields, ignoring unset values; a group with no set values returns `null`, and an empty collection returns no rows.

# `go.query.simple.group.aggregate.multiple`: Several different aggregates on one group

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-string-without-rendered-group-and-child-integer-average-and-count", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-average-and-max-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-average-and-min-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-average-and-sum"]

`AVG(GROUP: {field: Age})` selected together with `COUNT(GROUP: {})`, `MAX`, `MIN` or `SUM` on the same group returns each value correctly, negative values included.

# `go.query.simple.group.aggregate.of-same`: Aggregate of the same aggregate over inner groups

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-string-with-inner-group-boolean-and-average-of-average-of-average-of-float", "query.simple.with-group-by-string-with-inner-group-boolean-and-average-of-average-of-float", "query.simple.with-group-by-string-with-inner-group-boolean-and-average-of-average-of-int", "query.simple.with-group-by-string-with-inner-group-boolean-and-max-of-max-of-float-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-max-of-max-of-int-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-max-of-max-of-max-of-float-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-min-of-min-of-float-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-min-of-min-of-int-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-min-of-min-of-min-of-float-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-sum-of-sum-of-float", "query.simple.with-group-by-string-with-inner-group-boolean-and-sum-of-sum-of-int", "query.simple.with-group-by-string-with-inner-group-boolean-and-sum-of-sum-of-sum-of-float"]

With `GROUP(groupBy: [Verified]) { AVG(GROUP: {field: Age}) }`, an outer `AVG(GROUP: {field: AVG})` aggregates the inner groups' values; the same holds for `SUM` of `SUM`, `MIN` of `MIN` and `MAX` of `MAX`, over Int and Float and across three nesting levels.

# `go.query.simple.group.aggregate.of-other`: Aggregate of a different aggregate over inner groups

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.test-query-simple-with-group-by-string-with-inner-group-boolean-and-max-of-average-of-int-succeeds", "query.simple.test-query-simple-with-group-by-string-with-inner-group-boolean-and-min-of-average-of-int-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-max-of-count-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-min-of-count-succeeds", "query.simple.with-group-by-string-with-inner-group-boolean-and-sum-of-count", "query.simple.with-group-by-string-with-inner-group-boolean-and-sum-of-count-of-int"]

`MAX`, `MIN` and `SUM(GROUP: {field: AVG})` aggregate the inner groups' `AVG` values, and `MAX`, `MIN` and `SUM(GROUP: {field: COUNT})` aggregate the inner groups' `COUNT` values.

# `defra.query.group.target_filter`: Nested aggregates select their own members

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query::simple::with_group_target_filter::a_regrouped_sum_keeps_its_own_members", "query::simple::with_group_target_filter::third_level_sums_keep_independent_filters", "query::simple::with_group_target_filter::each_nested_reducer_filters_before_reading_its_field"]

At either level of a nested `GROUP(groupBy: ...)`, each aggregate's target filter selects from that subgroup's visible documents. It does not change the group's members or a sibling aggregate. For ages 10 and 30, sums above and below 20 are 30 and 10, a sum above 40 is 0, and the unfiltered sum is still 40. A predicate may read a field other than the one being aggregated.

# `go.query.simple.group.aggregate.filtered-average`: `AVG(GROUP: {filter})`

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-string-with-rendered-group-and-child-average-with-date-time-filter", "query.simple.with-group-by-string-with-rendered-group-and-child-average-with-filter", "query.simple.with-group-by-string-with-rendered-group-with-filter-and-child-average-with-different-filter", "query.simple.with-group-by-string-with-rendered-group-with-filter-and-child-average-with-matching-date-time-filter", "query.simple.with-group-by-string-with-rendered-group-with-filter-and-child-average-with-matching-filter", "query.simple.with-group-by-string-without-rendered-group-and-child-average-with-filter", "query.simple.with-group-by-string-without-rendered-group-and-child-average-with-filter-and-nil-item", "query.simple.with-group-by-string-without-rendered-group-and-child-averages-with-different-filters"]

`AVG(GROUP: {field: Age, filter: {...}})` averages only the group's documents matching the filter (Int and DateTime conditions), unaffected by a different `GROUP(filter: ...)` selected alongside or by other aliased averages with different filters, and ignoring documents where the field is unset.

# `go.query.simple.group.aggregate.filtered-count`: `COUNT(GROUP: {filter})`

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-number-with-rendered-group-and-child-count-with-filter", "query.simple.with-group-by-number-with-rendered-group-with-filter-and-child-count-with-different-filter", "query.simple.with-group-by-number-with-rendered-group-with-filter-and-child-count-with-matching-filter", "query.simple.with-group-by-number-without-rendered-group-and-child-count-with-filter", "query.simple.with-group-by-number-without-rendered-group-and-child-counts-with-different-filters"]

`COUNT(GROUP: {filter: {...}})` counts only the group's documents matching the filter, independently of any `GROUP(filter: ...)` selected alongside and of other aliased counts with different filters.

# `go.query.simple.group.aggregate.filtered-sum`: `SUM(GROUP: {filter})`

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-number-with-rendered-group-and-child-sum-with-filter", "query.simple.with-group-by-number-with-rendered-group-with-filter-and-child-sum-with-different-filter", "query.simple.with-group-by-number-with-rendered-group-with-filter-and-child-sum-with-matching-filter", "query.simple.with-group-by-number-without-rendered-group-and-child-sum-with-filter", "query.simple.with-group-by-number-without-rendered-group-and-child-sums-with-different-filters"]

`SUM(GROUP: {field: Age, filter: {...}})` sums only the group's documents matching the filter (0 when none match), independently of any `GROUP(filter: ...)` and of other aliased sums with different filters.

# `go.query.simple.group.aggregate.filtered-min-max`: `MIN`/`MAX(GROUP: {filter})`

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-number-with-rendered-group-and-child-max-with-filter-succeeds", "query.simple.with-group-by-number-with-rendered-group-and-child-min-with-filter-succeeds", "query.simple.with-group-by-number-with-rendered-group-with-filter-and-child-max-with-different-filter-succeeds", "query.simple.with-group-by-number-with-rendered-group-with-filter-and-child-max-with-matching-filter-succeeds", "query.simple.with-group-by-number-with-rendered-group-with-filter-and-child-min-with-different-filter-succeeds", "query.simple.with-group-by-number-with-rendered-group-with-filter-and-child-min-with-matching-filter-succeeds", "query.simple.with-group-by-number-without-rendered-group-and-child-max-with-different-filters-succeeds", "query.simple.with-group-by-number-without-rendered-group-and-child-max-with-filter-succeeds", "query.simple.with-group-by-number-without-rendered-group-and-child-min-with-different-filters-succeeds", "query.simple.with-group-by-number-without-rendered-group-and-child-min-with-filter-succeeds"]

`MAX`/`MIN(GROUP: {field: Age, filter: {...}})` consider only the group's documents matching the filter (`null` when none match), independently of any `GROUP(filter: ...)` and of other aliased aggregates with different filters.

# `go.query.simple.group.aggregate.limit-offset`: `limit`/`offset` inside a group aggregate

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-by-number-with-rendered-group-with-limit-and-child-count-with-limit", "query.simple.with-group-by-number-with-rendered-group-with-limit-and-child-count-with-limit-and-offset", "query.simple.with-group-by-number-without-rendered-group-and-child-count-with-limit", "query.simple.with-group-by-number-without-rendered-group-and-child-count-with-limit-and-offset", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-average-with-limit", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-average-with-limit-and-offset", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-max-with-limit-and-offset-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-max-with-limit-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-min-with-limit-and-offset-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-min-with-limit-succeeds", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-sum-with-limit", "query.simple.with-group-by-string-without-rendered-group-and-child-integer-sum-with-limit-and-offset"]

`COUNT`, `SUM`, `AVG`, `MIN` and `MAX(GROUP: {..., offset: m, limit: n})` aggregate only the window of the group's documents after skipping `m` and taking `n`, independently of a `GROUP(limit: ...)` selected alongside.

# `go.query.simple.group.aggregate.alias-filter`: Filtering group rows by an aliased aggregate

- **Parents:** ["go.query.simple.group.aggregate"]
- **Scenarios:** ["query.simple.with-group-average-alias-filter-filters-results", "query.simple.with-group-count-alias-filter-filters-results", "query.simple.with-group-max-alias-filter-filters-results", "query.simple.with-group-min-alias-filter-filters-results", "query.simple.with-group-sum-alias-filter-filters-results"]

`Users(groupBy: [Name], filter: {_alias: {totalScore: {_eq: 40}}}) { Name totalScore: SUM(GROUP: {field: Score}) }` returns only the groups whose aliased aggregate matches; likewise for `AVG`, `MIN`, `MAX` and `COUNT`.

# `go.query.simple.cid.doc-version`: `cid` returns the document state at that commit

- **Parents:** ["go.query.simple.cid"]
- **Scenarios:** ["query.simple.with-cid", "query.simple.with-cid-and-doc-id", "query.simple.with-cid-multiple-docs", "query.simple.with-shared-field-cid-returns-all-owners", "query.simple.with-update-and-first-cid-and-doc-id", "query.simple.with-update-and-first-cid-and-doc-idand-schema-version", "query.simple.with-update-and-last-cid-and-doc-id", "query.simple.with-update-and-middle-cid-and-doc-id", "query.simple.with-version-cid-on-merged-history-lists-each-version-once", "query.simple.with-version-cid-lists-a-history-over-a-thousand-versions"]
- **Scope:** "excluded from the encrypted-docs and signed-docs multipliers (CIDs are templated/hardcoded)"

`Users(cid: "<composite CID>")` (with or without a matching `docID`) returns only that document, with its field values and `_version` as of that commit, even after later updates and when other documents exist. A field-level CID shared by several documents with identical field content returns every owning document. The `_version` of a document queried by `cid` lists every commit of that history once, on a merged history and on one more than 1000 commits deep (a document updated 1001 times lists 1002 versions).

# `go.query.simple.cid.counter`: `cid` on documents with counter fields

- **Parents:** ["go.query.simple.cid"]
- **Scenarios:** ["query.simple.test-cid-and-doc-idquery-contains-pcounter-with-float-kind-no-error", "query.simple.test-cid-and-doc-idquery-contains-pcounter-with-int-kind-no-error", "query.simple.test-cid-and-doc-idquery-contains-pncounter-with-float-kind-no-error", "query.simple.test-cid-and-doc-idquery-contains-pncounter-with-int-kind-no-error", "query.simple.with-cidand-counter-after-update-should-succeed"]
- **Scope:** "excluded from the secondary-index multiplier (counter fields cannot be indexed, Go #4439) and the encrypted-docs and signed-docs multipliers"

For a `@crdt(type: pncounter)` or `pcounter` field of Int or Float kind, querying with a CID and `docID` returns the counter value accumulated as of that commit (e.g. the first CID returns the initial value, a later CID the incremented value), without error.

# `go.query.simple.cid.list`: `cid` given as a list

- **Parents:** ["go.query.simple.cid"]
- **Scenarios:** ["query.simple.duplicate-cids-for-same-doc", "query.simple.list-of-one-cid", "query.simple.multiple-cids", "query.simple.multiple-cids-for-same-doc"]
- **Scope:** "excluded from the encrypted-docs and signed-docs multipliers"

`Users(cid: ["<a>", "<b>"])` returns one result per distinct CID: each document at its version, two versions of the same document as two results, and a repeated CID only once.

# `go.query.simple.cid.doc-id-match`: `cid` combined with a `docID` list

- **Parents:** ["go.query.simple.cid"]
- **Scenarios:** ["query.simple.with-version-and-cid", "query.simple.with-version-and-cid-and-correct-and-incorrect-doc-id", "query.simple.with-version-and-cid-and-correct-doc-id", "query.simple.with-version-and-cid-and-incorrect-doc-id"]
- **Scope:** "excluded from the encrypted-docs and signed-docs multipliers"

`Users(cid: "<c>", docID: [...])` returns the document at that commit with its `_version` when the CID's document is among the listed DocIDs (other listed IDs are ignored), and an empty list when it is not.

# `go.query.simple.cid.branchable`: Collection-level CIDs of a `@branchable` collection

- **Parents:** ["go.query.simple.cid"]
- **Scenarios:** ["query.simple.with-cid-of-branchable-collection-and-doc-id", "query.simple.with-cid-of-branchable-collection-first-cid", "query.simple.with-cid-of-branchable-collection-last-cid", "query.simple.with-cid-of-branchable-collection-middle-cid"]
- **Scope:** "excluded from the encrypted-docs and signed-docs multipliers (hardcoded collection CIDs, Go #4744)"

On a `@branchable` collection, `Users(cid: "<collection commit CID>")` returns every document as of that collection commit (after create `Fred` → `Fred`; after update → `Freddddd`; after a second create → `John` and `Freddddd`); adding `docID` restricts the result to that document at that commit.

# `go.query.simple.cid.errors`: Invalid, unknown and foreign CIDs

- **Parents:** ["go.query.simple.cid"]
- **Scenarios:** ["query.simple.unknown-cid", "query.simple.with-cid-from-another-collection-returns-empty", "query.simple.with-invalid-cid", "query.simple.with-invalid-cid-and-invalid-doc-id", "query.simple.with-unknown-cid-and-invalid-doc-id"]
- **Go-Bug-Suspect:** "an unknown but well-formed CID errors with 'failed to get block in blockstore: ipld: could not find'; the test comment says this is documented only and the desired behaviour is an empty result"

A string that is not a CID fails with `invalid cid: selected encoding not supported`; a well-formed CID with no block fails with `failed to get block in blockstore: ipld: could not find` (with or without a `docID`); a CID belonging to another collection's document returns an empty list without panicking.

# `go.query.simple.version.latest-commit`: `_version` returns the latest composite commit

- **Parents:** ["go.query.simple.version"]
- **Scenarios:** ["query.simple.test-query-add-doc-with-nested-latest-commit", "query.simple.test-query-update-doc-with-nested-latest-commit", "query.simple.test-query-with-all-commit-fields-no-error", "query.simple.test-query-with-all-commit-fields-with-update-no-error", "query.simple.with-embedded-latest-commit-with-collection-version-id", "query.simple.with-embedded-latest-commit-with-doc-id", "query.simple.with-nested-latest-commit", "query.simple.with-version-and-order"]
- **Scope:** "the tests asserting CIDs and link order are excluded from the encrypted-docs and signed-docs multipliers"

`Users { _version { cid delta docID fieldName height links { cid fieldName } heads { cid } collectionVersionId } }` returns the document's composite commits, newest first, each with its CID, delta, DocID, `fieldName: "_C"`, height and collection version ID. A new document has one entry (height 1) that links every field commit, sorted by child CID, with empty `heads`. After one update there are two: the update commit (height 2) links only the changed field's commit and lists the create commit under `heads`, followed by the create commit. It combines with `order`.

# `go.query.simple.version.aliased`: Aliased and filtered `links`/`heads`

- **Parents:** ["go.query.simple.version"]
- **Scenarios:** ["query.simple.test-query-with-multiple-aliased-filtered-embedded-latest-commit", "query.simple.with-multiple-aliased-embedded-latest-commit", "query.simple.with-multiple-aliased-interleaved-nested-latest-commit"]
- **Scope:** "the tests asserting link order are excluded from the encrypted-docs and signed-docs multipliers"

Within `_version`, `links` and `heads` can be selected several times under different aliases with different sub-fields, interleaved, and `links(filter: {fieldName: {_eq: "Age"}})` returns only the matching links.

# `defra.query.simple.version.nested_selections`: `_version` renders nested selections and the signature

- **Parents:** ["go.query.simple.version"]
- **Scenarios:** ["query::simple::with_version_nested::version_renders_selections_nested_in_heads_and_links", "query::simple::with_version_nested::version_filters_and_aliases_a_nested_selection_at_its_own_level", "query::simple::with_version_nested::version_renders_a_missing_nested_signature_as_null", "query::simple::with_version_nested::version_renders_the_commit_signature", "query::simple::with_version_nested::version_orders_a_nested_selection_and_names_its_type"]

A selection nested inside `_version`'s `links` or `heads` is returned as `_commits` returns it, with its own aliases and filter. After a create of `{name: "John", age: 21}` and an update of `age`, `_version { height heads { height heads { height } links { fieldName } } links { fieldName heads { height } } }` returns the height-2 commit with its head at height 1 (no heads, linking `age` and `name`) and its `age` link heading to the height-1 `age` commit, then the height-1 commit with no heads and links to `age` and `name` that have no heads. `heads { ages: links(filter: {fieldName: {_eq: "age"}}) { fieldName } }` returns only the `age` link under `ages`. `heads { asc: links(order: {cid: ASC}) { cid } desc: links(order: {cid: DESC}) { cid } }` returns the same links in opposite orders. `__typename` is `Commit` on a `_version` entry and on its `links` and `heads`, and `Signature` on its `signature`. On a signing node, `_version { signature { type identity } }` returns the commit's signature object (`type: "ES256K"` for a secp256k1 key), not null. A nested `signature` selection under `links` or `heads` returns null when the item holds no signature, while the list-typed `links` and `heads` return an empty list when the item holds none.

# `go.query.simple.similarity.full-scan`: `SIMILARITY` values without an index

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["query.simple.query-simple-with-float32-similarity-should-succeed", "query.simple.query-simple-with-float64-similarity-should-succeed", "query.simple.query-simple-with-int-similarity-should-succeed", "query.simple.query-simple-with-json-doc-creation-similarity-should-succeed", "query.simple.with-similarity-on-empty-collection-should-succeed"]

`User { name SIMILARITY(pointsList: {vector: [1, 2, 0]}) }` returns, per document, the cosine similarity between the `[Int!]`, `[Float32!]` or `[Float64!]` field and the vector, also for documents created from JSON; an empty collection returns an empty list.

# `go.query.simple.similarity.alias`: Filtering and ordering by an aliased `SIMILARITY`

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["query.simple.query-simple-with-similarity-and-filtering-on-similarity-result-should-succeed", "query.simple.query-simple-with-similarity-and-ordering-with-limit-on-similarity-result-should-succeed", "query.simple.query-simple-with-two-similarity-and-filtering-on-second-should-succeed", "query.simple.with-two-similarity-and-filtering-on-both-should-succeed"]
- **Go-Bug-Suspect:** "'filter: {_or: [{_alias: {sim2: {_gt: 20}}}, {_alias: {sim: {_lt: 10}}}]}' is asserted to return no documents although every cosine similarity is below 10; Go #3468 documents this as a bug"

`filter: {_alias: {sim: {_lt: 0.9}}}` and `order: {_alias: {sim: DESC}}, limit: 2` filter and sort by an aliased `SIMILARITY`; with two similarity selections, filtering on the second works independently of the first.

# `go.query.simple.similarity.vector-index`: k-nearest search through a vector index

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["query.simple.query-simple-with-similarity-on-vector-index-excludes-deleted-doc", "query.simple.query-simple-with-similarity-on-vector-index-is-magnitude-invariant", "query.simple.query-simple-with-similarity-on-vector-index-reflects-updated-vector", "query.simple.query-simple-with-similarity-on-vector-index-respects-offset", "query.simple.query-simple-with-similarity-on-vector-index-returns-k-nearest"]

On a field with `@index(vector: {dimensions: 3, hnsw: {metric: COSINE}})`, `User(order: {_alias: {sim: DESC}}, limit: k, offset: m)` with `sim: SIMILARITY(vector: {...})` returns the k nearest documents after skipping m, reading only those through the index (`@explain(type: execute)` shows a positive index-fetch count and k doc fetches; Go reports 1, defradb.rs the index entries the search read, see `defra.explain.execute.vector_index_fetches`). Updated vectors are re-ranked, deleted documents are excluded, and similarity ignores magnitude (`[10,0,0]` and `[1,0,0]` both score 1).

# `defra.query.simple.similarity.flat_index_limits`: Flat cosine indexes rank their stored f32 vectors

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["query::simple::with_similarity_flat_index_limits::a_flat_cosine_page_omits_a_directionless_vector_but_exhaustive_scoring_keeps_it", "query::simple::with_similarity_flat_index_limits::a_flat_cosine_short_page_falls_back_to_an_omitted_vector", "query::simple::with_similarity_flat_index_limits::a_flat_cosine_tie_uses_the_short_id_break_where_exhaustive_scoring_orders_exactly", "query::simple::with_similarity_flat_index_limits::a_flat_cosine_page_scales_before_narrowing"]

Flat is a defradb.rs-only vector index. Flat COSINE omits vectors whose supplied squared length is non-finite or below 1e-30, including zero vectors. It scales usable vectors to unit length using the supplied values before narrowing the components to `f32`, even if narrowing first would cross the cutoff or overflow.

When the index fills the page, an omitted vector can be absent although exhaustive scoring would rank it. When the index runs out before filling the page, the query falls back to the collection and includes omitted vectors in scoring. If two index scores tie at the page boundary, the lower short ID wins the candidate slot. When both candidates fit, the query orders them by `SIMILARITY` recomputed from the document values, which can distinguish them in `f64`.

# `defra.query.simple.similarity.hnsw_repeated_vectors`: HNSW keeps routes beyond the search breadth

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["query::simple::with_similarity_hnsw_repeated_vectors::hnsw_finds_a_distinct_match_beyond_the_search_breadth"]

With default HNSW settings, inserting 100 copies of `[0, 1, 0]` followed by one `[1, 0, 0]` returns the latter at similarity 1 for a `[1, 0, 0]` query with `limit: 1`.

# `defra.query.simple.similarity.filtered_vector_warning`: Exact scoring for top-level filtered similarity

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["index::vector_fallback_warning::vector_index_warning_and_wrapped_filter_reports_warning", "index::vector_filter_scope::top_level_filter_uses_the_scalar_index", "index::vector_filter_scope::empty_filter_keeps_vector_routing", "index::vector_filter_scope::filter_warning_takes_precedence_over_missing_limit"]

A top-level similarity query with a non-empty filter, including one wrapped in `_and`, skips the vector index. It scores all eligible matches exactly, using a scalar index for candidate selection when applicable, then applies similarity order and pagination. If a selected similarity field has a vector index, the response includes `VECTOR_INDEX_UNUSED` with that field and reason `filter`, even when the limit is omitted. An explicit `filter: {}` leaves an otherwise eligible query on the vector index.

# `defra.query.simple.similarity.filtered_child_vector`: Filtered vector pages for one-to-many children

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["index::vector_filter_scope::scalar_filtered_children_page_per_parent"]

An eligible one-to-many child selection ordered by descending similarity can use the vector index with a scalar filter. The filter and parent relation determine which children count toward that parent's offset and limit. A child filter on a relation or a computed alias uses exact scoring. A child selection that skips the vector index does not emit `VECTOR_INDEX_UNUSED`.

# `defra.query.simple.similarity.alias_under_combinator`: An alias condition under `_or` sees the scores

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["query::simple::with_similarity_or_alias::similarity_alias_under_or_keeps_rows_the_alias_matches"]

`User(filter: {_or: [{status: {_eq: "public"}}, {_alias: {sim: {_gt: 0.9}}}]}) { name sim: SIMILARITY(vector: {...}) }` returns every document that is public or scores above 0.9. The whole filter is decided after the scores exist, so a document the alias branch matches is never dropped. The same holds under `_and` and `_not`.

# `defra.query.simple.similarity.hnsw_small_index`: A small HNSW index ranks every live vector

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["query::simple::with_similarity_hnsw_small_index::a_small_hnsw_index_finds_a_vector_added_second_among_duplicates", "query::simple::with_similarity_hnsw_small_index::a_small_hnsw_index_finds_a_vector_added_among_duplicates", "query::simple::with_similarity_hnsw_small_index::a_small_hnsw_index_finds_a_vector_added_after_duplicates"]

When an HNSW index's recorded live nodes and deletion waste fit within its search breadth (`max(ef_search, k)`), a similarity query through it ranks every live, eligible vector by distance, including vectors its graph cannot reach, so repeated vectors cannot hide the nearest one. On `type User { name: String n: Int vector: [Float32!] @index(vector: {dimensions: 3, hnsw: {metric: COSINE}}) }` with 41 documents at `[0, 1, 0]` and one `near` at `[1, 0, 0]`, added second, 21st or last, `User(order: {_alias: {sim: DESC}}, limit: 1) { name sim: SIMILARITY(vector: {vector: [1, 0, 0]}) }` returns `near` with similarity 1. Go's pinned release returns a duplicate, with similarity 0, when `near` is added last.

# `go.query.simple.select.fields`: Plain query returns every document with the selected fields

- **Parents:** ["go.query.simple.select"]
- **Scenarios:** ["query.simple", "query.simple.empty-document", "query.simple.missing-fields", "query.simple.multiple-rows", "query.simple.with-restart"]

`query { Users { Name Age } }` returns one object per document holding exactly the selected fields (including `_docID` when selected); fields never set on a document come back as `null`. Documents added after a node restart are returned like any others.

# `defra.similarity.access_first`: A similarity query scores only documents the reader may see

- **Parents:** ["defra"]
- **Scenarios:** ["acp::dac::similarity::a_root_similarity_never_scores_a_hidden_note", "acp::dac::similarity::a_nested_similarity_never_scores_a_hidden_note"]

Under a local policy, with only Alice's note holding a 3-dimension `vec`, `SIMILARITY(vec: {vector: [1, 0]})` in `Note { ... }` returns no notes to Bob, and in `Author { notes { ... } }` returns the author with no notes, with no error. For Alice both fail with `source and vector must be of the same length. Source: 3, Vector: 2`. The scores are computed after the access check, so a hidden document never changes the answer.

# `defra.query.simple.similarity.protected_vector`: A protected collection's similarity query uses the vector index

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["acp::dac::similarity_routes::a_protected_page_is_the_readers_nearest_notes", "acp::dac::similarity_routes::a_revoked_grant_leaves_the_page_at_the_next_query", "acp::dac::similarity_routes::a_protected_page_after_an_offset_is_the_readers_next_rows", "acp::dac::similarity_routes::a_page_wider_than_the_readers_rows_comes_from_the_collection_read", "acp::dac::similarity_routes::a_protected_fallback_returns_a_readable_note_the_index_never_held", "acp::dac::similarity_routes::an_hnsw_index_returns_the_same_page_as_the_exhaustive_scan", "acp::dac::similarity_routes::an_anonymous_explain_reveals_nothing_about_hidden_documents", "acp::dac::similarity_routes::an_app_read_validator_refuses_every_row_without_a_warning", "acp::dac::similarity_routes::a_protected_root_join_drains_without_waiting_on_a_hidden_page", "acp::dac::similarity_routes::a_joined_explain_counts_only_the_rows_the_reader_may_read", "acp::dac::similarity_routes::a_fallen_back_explain_does_not_count_the_hidden_index_entries", "acp::dac::similarity_routes::a_point_read_explain_does_not_count_a_hidden_index_entry"]

A top-level `SIMILARITY` query on a collection under a document policy, or under an app read validator, that meets the vector-index routing conditions (no non-empty filter, a present limit, ordered descending by its one similarity field, no `showDeleted`, and not a chunk-embedded similarity on a protected collection) uses the collection's vector index like an unprotected one: it returns up to the `limit` (after `offset`) documents the reader may read, exactly the `limit` when that many readable documents remain after the offset, ordered by similarity as an unprotected query of the same shape orders them, and carries no `VECTOR_INDEX_UNUSED` warning. A query that fails a routing condition does not route and, when a selected similarity field has a vector index, carries `VECTOR_INDEX_UNUSED` with that field and the condition's reason as an unprotected query does; a protected chunk-embedded similarity carries reason `filter`. When the reader may read some of the collection, the search widens past the hidden documents the index returns until the page is full; it falls back to scoring every document only when the index runs out of candidates. A reader who may read nothing gets an empty page, and a reader who may read everything gets the same page as on an unprotected collection. Under `@explain(type: execute)` a routed scan reports `indexFetches` equal to the entries of the rows the read check let through, never the raw count across widening passes, so hidden vectors leave no trace. A scan that read the collection instead (the index ran out of candidates, or the query is a point read by `docID`) reports `indexFetches` 0 and names no `vectorIndex`, however many hidden documents the index held. The access decision is taken at the query's snapshot: a grant or revoke that commits before the query changes what it returns. The ordered page follows the index as it does on an unprotected collection: an approximate index can differ from the exhaustive one exactly as it can there, and a Flat index scores vectors normalized and narrowed to `f32` and omits cosine vectors with no usable direction (a zero vector or squared length below 1e-30) as it does there.

# `defra.query.filter.input-validation`: Filters are checked against their generated input types

- **Parents:** ["go.query.simple.filter"]

Every filter a request writes (a collection, relation selection, `GROUP`, `_commits` or `encrypted_<Collection>` filter; the `links` and `heads` filter of a commit under `_commits` or a collection's `_version`; an aggregate selector's `filter`; the `filter` of `update_`, `delete_`, `upsert_` and `truncate_`, and the filters of a mutation's selection), under every root of the request and in a mutation `@skip` or `@include` leaves out (which still does not run), is checked against the input type Go generates for it before anything runs. A key the type does not define fails with graphql-go's text: `Argument "filter" has invalid value {nope: {_eq: 1}}.` then one line per bad key, such as `In field "nope": Unknown field.`, `In field "name": In field "_eqq": Unknown field.` or `In field "_and": In element #1: In field "nope": Unknown field.`. An aggregate selector names its own argument and prefixes `In field "filter": `: `Argument "books" has invalid value {filter: {nope: {_eq: 1}}, limit: 2}.`. A bad variable fails with `Variable "$f" got invalid value {"nope":{"_eq":1}}.` and the same lines, its value printed as Go's JSON (keys sorted, `<`, `>` and `&` escaped, and a number that is not an `int64` printed as the `float64` Go decodes it to: `1.0` as `1`, `1e17` as `100000000000000000`, `1e21` as `1e+21`); a variable that fills a whole `_and` or `_or` list is checked as that list: `Variable "$c" got invalid value [{"nope":{"_eq":1}}].` then `In element #1: In field "nope": Unknown field.`. Literal errors are reported before any variable's, whichever root each is under. A variable that gives a value neither an object nor null where a filter object belongs fails with graphql-go's text, naming the type: a whole filter variable with `Variable "$f" got invalid value [{"nope":{"_eq":1}}].` then `Expected "AuthorFilterArg", found not an object.`; an aggregate selector variable's `filter` with `Variable "$t" got invalid value {"filter":[{"nope":{"_eq":1}}]}.` then `In field "filter": Expected "BookFilterArg", found not an object.`; a variable in a relation's place with `Variable "$a" got invalid value 1.` then `Expected "AuthorFilterArg", found not an object.`; a variable in a field's operator block with `Variable "$v" got invalid value 7.` then `Expected "StringOperatorBlock", found not an object.`, the block named as Go names it (`IDOperatorBlock` for `_docID`, `NotNullStringListOperatorBlock` for a `[String!]` field and `NotNullStringOperatorBlock` for its `_any`, `NotNullStringFilterArg` for its aggregate's `filter`). `truncate_` checks its filter as written, before its `docID` list is folded in. A subscription is checked when it opens: a refused one sends that error as its stream's first and only result, then completes. Only an invalid request is refused this way (an unknown filter field, a non-object filter, a type error, a bad variable, an access denial); a check that fails for a reason that may pass (a store or collection lookup that fails, a provider that does not answer, a deadline, a spent retry budget) does not close the subscription, which keeps streaming the updates that follow; an update that then finds the request invalid sends that error as the last result and completes the subscription, over HTTP and FFI alike. Filters the collection API builds are not checked, as Go's collection API does not check them. An `encrypted_<Collection>` query on a collection with no encrypted index fails with `Cannot query field "encrypted_<Collection>" on type "Query".` whatever its filter holds, because Go generates no such field to check arguments on. Checking loads another collection only for a filter that reaches a relation, and then once for the whole request: a root or selection with no filter below it is not walked or looked up. A relation is checked against the collection it points at, a self reference in a set of collections against that set's member. Once a literal error is known with no relation filter before it left unchecked, nothing more is looked up, so a failed lookup does not replace it.

Divergences from Go, kept on purpose: a transient failure of a subscription's open check keeps the subscription, where Go's `execSSESubscription` ends the stream with that error; a literal's keys print sorted where Go prints them as written; the operator aliases `_ne`, `_gte`, `_ge`, `_lte` and `_le`, the range operators `_gt`, `_geq`, `_lt` and `_leq` (and their aliases) on `String` fields, which compare text lexicographically and RFC 3339 text as time, the list operator `_count`, the `_commits` key `height`, and the keys `_deleted`, `_version`, `GROUP` and `__typename` are accepted, only the first bad argument is reported where Go reports each, and of several bad variables the one reported is the first the request uses, where Go reports the first it declares.

# `defra.query.function.compute`: A registered WASM transform computes a field during a query

- **Parents:** ["defra.query.simple"]
- **Scenarios:** ["issues::t_3516::a_restored_function_field_runs_on_an_empty_node", "issues::t_3516::function_fields_are_available_to_selection_filter_and_order", "issues::t_3516::a_transform_output_that_misfits_the_kind_is_a_query_error", "issues::t_3516::a_materialized_view_caches_function_fields", "issues::t_3516::a_materialized_view_tracks_the_foreign_key_read_by_a_function", "issues::t_3516::updates_and_cid_reads_answer_function_fields_of_their_document", "issues::t_3516::filtered_aliased_and_transactional_updates_answer_function_fields", "issues::t_3516::create_and_upsert_responses_answer_function_fields_of_their_document", "issues::t_3516::a_cid_read_of_a_relation_answers_function_fields_of_its_document", "issues::t_3516::a_cid_read_of_a_policy_relation_answers_function_fields_of_its_document", "issues::t_3516::a_hidden_document_is_never_transformed", "issues::t_3516::a_policy_collection_computes_on_every_read_path", "issues::t_3516::a_policy_function_filter_prepares_and_runs_the_same_targets", "issues::t_3516::a_policy_mutation_computes_its_filter_and_response", "issues::t_3516::a_relation_child_computes_its_function_fields", "issues::t_3516::a_non_null_function_field_rejects_a_missing_output", "issues::t_3516::a_non_policy_mutation_filter_computes_before_it_deletes", "issues::t_3516::a_doc_id_update_checks_its_function_field_predicate", "issues::t_3516::an_alias_condition_on_a_function_field_decides_after_computing", "issues::t_3516::a_policy_doc_id_update_decides_its_function_filter_in_preparation", "issues::t_3516::input::a_filter_recheck_never_feeds_a_virtual_value_back_to_the_guest"]

A block backup restored into an empty node carries the function modules and their arguments so the field works without registering the lens again.

A materialized view that selects or filters on a function field tracks the heads of all stored source fields, including relation keys such as `_authorID`. Refreshing after an input changes recomputes the row even when the view only projects the computed value.

A scalar field declared with `@function(transform: "<lens-cid>")` is virtual: the registered Lens transform receives the stored document after any schema migration and returns the field's value. With `displayName: String @function(transform: "<copy-lens>")` copying `name`, `Users(order: {displayName: ASC}) { name displayName }` returns Ada then Grace with matching `displayName` values; `Users(filter: {displayName: {_eq: "Grace"}})` returns only Grace. A numeric function field can also be aggregated: with `score: Int @function(transform: "<set-default-7-lens>")`, `SUM(Users: {field: score})` returns 14 for two documents. The normal Lens sandbox limits apply, and the computed values are not written back to storage: a save writes only stored fields, even of a document read with computed values. A transform output that does not fit the field's declared type is a query error, `function field <field> returned <value>, which does not fit its declared type <Type>` (a string for `score: Int` fails the query), never a coerced or null value; a transform that omits a nillable field answers null, and one that omits a non-null field (`score: Int!`) fails the same way, since `null` does not fit its kind. A read at a document CID computes after its permission check, on the documents the caller may read: a document a collection policy denies is not returned at all, and for an admitted document on a policy-gated collection the type error omits the returned value, `function field <field> returned a value that does not fit its declared type <Type>`, so an error cannot disclose a protected stored value. On a collection with no policy the CID read's error names the value as any read's does. A read computes only the function fields its request references (`defra.query.function.referenced`), and a transform's input is the document's stored fields alone: computing a document that already carries a value derives from the same inputs, so a transform that increments its own field answers the same value every time. A create's, an update's and an upsert's response compute the field from the document written (renaming Ada to Grace answers `displayName: "Grace"`, and `add_Users(input: {name: "Ada"}) { name displayName }` answers `"Ada"` twice), an update in an explicit transaction too, and fill every alias that names it; a later mutation in the same request filters on a function field computed from the document an earlier mutation staged; a read of only some of a document's fields (an update's projected read) runs no transform unless it names a function field, as an update filtered on `displayName` does, which then reads the whole document so the filter sees the computed value; a read at a document CID computes the field from the document at that CID, a relation selected from a parent version with a recorded cutoff computes the related document's fields at that cutoff; if no cutoff was recorded, it reads and computes the current related document after admission, and a materialized view caches the computed value when it refreshes, every row read in one snapshot. On a policy-gated collection a kind mismatch omits the output too, `function field <field> returned a value that does not fit its declared type <Type>`, for a scan reads a document before the permission filter drops it; a document the policy hides is not returned, and a reader who may see it gets the computed value. On a collection gated by a policy, a document the caller may not read is never transformed: the field is computed above the permission filter, from the stored inputs the scan carried, so a transform that would fail on a hidden document's value cannot fail the request and a condition on the field decides on the readable documents alone. Every read path computes at that one point — a scan, an index scan, a `docID` lookup, a filtered mutation that resolves to document IDs, and a write's own response, which computes after the write was authorized — and a filter on a function field is decided whole above the permission filter, an `_or` included. On such a collection a transform that fails reports the field and not the error's text or its output, so nothing a hidden document holds can reach the caller.

# `defra.query.function.referenced`: Only the function fields a request references are computed

- **Parents:** ["defra.query.simple"]
- **Scenarios:** ["issues::t_3516::a_failing_transform_fails_only_requests_that_reference_its_field", "issues::t_3516::a_later_mutation_filters_on_a_staged_function_field", "issues::t_3516::a_view_computes_the_function_fields_its_query_references", "issues::t_3516::a_join_on_a_function_field_matches_the_computed_value", "issues::t_3516::a_function_field_is_computed_only_for_documents_the_caller_may_read", "issues::t_3516::relation::a_relation_filter_decides_on_a_policy_collections_computed_value", "issues::t_3516::relation::a_relation_aggregate_decides_on_a_policy_collections_computed_value", "issues::t_3516::relation::mutation_explain_counts_the_computed_filter_match"]

A request references a function field when it selects it under any alias, filters, orders or groups on it, or aggregates it, in the collection it reads or in a relation, or when a view it reads names the field in its query. A filter literal is a value, not a field reference: a view filtering `name` by the literal `"score"` does not compute a function field named `score`. A `_join`'s `on` pairs are references, the parent's field and the target's field, so `Book { author: _join(collection: "Users", on: {authorName: "displayName"}) { name } }` matches on the computed `displayName`. A filter on a relation nothing selects, at any depth, and a relation aggregate's filter decide on the computed value too, under a `@policy` for the related documents the caller may read: with `Author @policy`, `Book(filter: {author: {displayName: {_eq: "Ada"}}}) { title }` returns Ada's books. A later mutation in one request references a function field when its filter names one and computes it from the document an earlier mutation staged. An execute explain references the same function fields as the request it runs: the outer select reports one match for Ada's book. With a name index, filtering on computed `displayName` for Grace and ordering by name with `limit: 1` returns Grace even when Ada sorts first. A relation `AVG` skips null computed values before applying limit and offset: with scores null, 10 and 10 in name order, limit 1 and offset 1 with limit 1 each return 10. A related author's failing transform cannot affect a reader denied that author, even for an aggregate. A reader admitted to that author gets `function field displayName failed to compute`. A request that references no function field of a collection runs none of that collection's transforms, and a transform runs only for the fields a request references. So a failing transform fails only the requests that reference its field: with `score: Int @function(transform: "<copy-lens>")` copying a string `name`, `Users { name age }`, an update that answers `{ name age }` and a read at a document CID that selects `name` all succeed, while `Users { points: score }`, `Users(filter: {score: {_eq: 1}})`, `Users(order: {score: ASC})`, `Users(groupBy: [score])`, `SUM(Users: {field: score})`, and an update that answers `score` fail with `function field score returned "Ada", which does not fit its declared type Int`. An update whose response fails that way writes nothing. A materialized view's refresh computes the function fields its query names. A field of another collection read by the same request that carries the same name counts as a reference. An execute explain filtering on `score` instead returns an `explain` result with `executionSuccess: false` and that mismatch in `executionErrors`, not a top-level GraphQL error.

# `defra.query.function.write`: Function fields need a registered transform and are read-only

- **Parents:** ["defra.query.simple"]
- **Scenarios:** ["issues::t_3516::function_fields_require_registered_transforms_and_are_read_only", "issues::t_3516::function_fields_cannot_be_indexed", "issues::t_3516::an_explicit_transaction_add_checks_the_function_transform"]

Adding a collection whose function field names a Lens transform this node has not stored fails with `lens CID not found: <cid>`. Once the transform is registered, adding or updating a document with a function field in its input fails with `cannot write function field. Name: <field>`. Function fields are omitted from generated create and update inputs, but remain selectable in the object type. A function field stores nothing, so no index may name it: a type-level `@index` that includes one, or a field-level `@index` whose `includes` names one, fails with `@function cannot be combined with storage directives. Field: <Type>.<field>`, and creating an ordinary, unique, vector, full-text or encrypted index on one fails with `cannot index function field. Name: <field>`. An `@embedding(fields: [...])` that names a function field as a source fails with `embedding fields cannot refer to a function field. Field: <field>`.

# `defra.query.function.policy-aggregate`: A top-level aggregate on a `@policy` collection computes function fields of the documents the caller may read

- **Parents:** ["defra.query.simple"]
- **Scenarios:** ["issues::t_3516::a_policy_aggregate_computes_the_documents_the_caller_may_read", "issues::t_3516::a_hidden_document_is_never_transformed"]

A top-level `SUM`, `AVG`, `MIN` or `MAX` of a function field, and a `COUNT` whose filter names one, on a `@policy` collection compute the field for every document the caller may read, and for no other. With `score: Int @function(transform: "<copy age to score>")`, Ada (`age: 41`) and Grace (`age: 7`) added by identity 1, and identity 2 given the `reader` relation on Ada alone: identity 1 gets `SUM` 48, `AVG` 24, `MIN` 7, `MAX` 41 and `COUNT(Users: {filter: {score: {_gt: 5}}})` 2; identity 2 gets 41, 41, 41, 41 and 1; an identity with no relation gets `SUM` 0, `AVG` 0, `MIN` null, `MAX` null and `COUNT` 0. The transform of a document the caller may not read never runs, so a document whose transform fails (Bob, with no `age`) does not fail identity 2's `SUM`, which answers 41.
# `defra.query.aggregate.relation-join`: An aggregate over a relation reads that relation's documents

- **Parents:** ["go.query.one_to_many"]
- **Scenarios:** ["query::one_to_many::with_aggregate_relation_match::an_aggregate_reads_its_own_relation_of_two_to_one_collection", "query::one_to_many::with_aggregate_relation_match::an_aggregate_over_a_relation_answers_after_its_collection_is_patched"]

`Author { COUNT(edited: {}) }` calculates over the documents `Author { edited { title } }` returns, as in Go. That holds when another relation, such as `wrote`, links the same two collections, and after either collection is patched.

# `defra.query.variables.allowed-position`: Variable declarations fit every use

- **Parents:** ["go.query.simple.filter"]
- **Scenarios:** ["query.variable_positions.mistyped_variables_are_rejected", "query.variable_positions.doc_id_spellings_are_checked_as_doc_id", "query.variable_positions.compatible_variable_wrappers_are_accepted", "query.variable_positions.explicit_transaction_rejects_mistyped_query_variables", "query.variable_positions.explicit_transaction_rejects_mistyped_mutation_variables", "query.variable_positions.syntax_errors_keep_the_graphql_prefix", "query.variable_positions.directives_and_skipped_selections_are_checked"]

Reported in [#3259](https://github.com/sourcenetwork/defradb.rs/issues/3259).

A GraphQL variable's declared type must be compatible with every argument or
nested input position where it is used, in queries, mutations, subscriptions,
fragments and directives, even when its value is null or the selection is
skipped. Validation finishes before any mutation root runs. A scalar
declaration is not promoted to a list at a variable use. The `docIDs` and
`_docIDs` spellings Rust accepts for `docID` are checked as `docID`, so
`query($id: ID) { User(docIDs: $id) { name } }` fails the same way.
For `subscription($id: ID) { User(docID: $id) { name age } }`, validation fails
with `Variable "$id" of type "ID" used in position expecting type "[ID!]".`.
Other mismatches use the same message with the variable name, declared type
and expected type substituted, including list element nullability. A non-null
variable may fill a nullable position. The variable-position rule permits a
nullable variable with a default, including a null default, to fill its
corresponding non-null position, as Go does. This does not bypass validation
or coercion of the value itself.

This also applies inside explicit transactions. Malformed GraphQL still reports
`Syntax Error GraphQL` when the request contains variables. Rust reports the
first variable-position mismatch; Go may report several. The Go baseline
does not recognize the executable `@skip` directive.

# `defra.query.aggregate.sum.signed_boundary`: Top-level sums keep the signed boundary

- **Parents:** ["go.query.simple.aggregate"]
- **Scenarios:** ["query::float_json_boundary::top_level_sum_signed_boundary", "query::float_json_boundary::top_level_sum_signed_boundary_volcano"]

A top-level `SUM` over a Float value of `2^63` returns that finite value rather than `i64::MAX`. An Int sum of `i64::MAX` remains that exact integer. Whole Float totals inside the signed range and empty Float sums retain integer JSON spelling.

# `defra.query.simple.similarity.stored_values`: `SIMILARITY` scores the 32-bit values a `[Float32!]` field stores

- **Parents:** ["go.query.simple.similarity"]
- **Scenarios:** ["query::simple::with_similarity_stored_values::a_filtered_score_is_the_stored_value", "query::simple::with_similarity_stored_values::selecting_the_vector_does_not_change_the_score", "query::simple::with_similarity_stored_values::a_search_the_index_answers_scores_the_stored_value", "query::simple::with_similarity_stored_values::a_filter_on_the_vector_matches_its_decimal_values"]

`SIMILARITY` over a `[Float32!]` field reads each element as the 32-bit value the field stores, as Go does (`float64` of the `float32`), not as the shortest decimal that value renders as. A `[0.1, 0, 0]` embedding scored against `[1, 0, 0]` under `DOT` is `0.10000000149011612`, not `0.1`. The score is the same whether the query filters (so the scan scores it), is answered by the vector index, or also selects the vector, which still renders as `[0.1, 0, 0]`; a filter on the vector's elements still compares them as the decimals they render as (`embedding: {_any: {_eq: 0.3}}` matches a stored `0.3`). The same holds for a chunked embedding, for the article ranked by its chunks and for each passage (`defra.chunk.rank.stored_values`).
