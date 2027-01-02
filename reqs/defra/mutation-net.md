# `go.mutation.add.basic`: Adding documents returns them and makes them queryable

- **Parents:** ["go.mutation.add"]
- **Scenarios:** ["mutation.add.basic", "mutation.add.mutation-add-given-empty-input", "mutation.add.mutation-add-many", "mutation.add.returns-version-cid", "mutation.add.with10-collections"]

A created document (single or a JSON array of several) is returned by a later `Users { _docID name age }` query with its generated `_docID`. `add_Users(input: {})` creates a document and returns a valid `_docID`; in a schema with ten collections `add_Foo1` returns the given fields; selecting `_version { cid }` on `add_Users` returns one valid CID.

# `go.mutation.add.null_input`: Null and omitted add arguments

- **Parents:** ["go.mutation.add"]
- **Scenarios:** ["mutation.add.with-null-encrypt-fields-succeeds", "mutation.add.with-null-encrypt-succeeds", "mutation.add.with-null-input-entry-returns-error", "mutation.add.with-null-input-succeeds", "mutation.add.with-omitted-value-and-explicit-null-value"]

`add_Users(encrypt: null, ...)` and `add_Users(encryptFields: null, ...)` behave as if the argument were absent; `add_Users(input: null)` returns an empty list; `add_Users(input: [null])` fails with `Expected "UsersMutationInputArg!", found null.`. Adding `{"name": "John"}` and then `{"name": "John", "age": null}` creates two distinct documents, both with `age` null.

# `go.mutation.add.default_values`: `@default` field values on create

- **Parents:** ["go.mutation.add"]
- **Scenarios:** ["mutation.add.with-default-jsonbool-value-should-be-set", "mutation.add.with-default-jsondeep-object-value-should-be-set", "mutation.add.with-default-jsonfloat-value-should-be-set", "mutation.add.with-default-jsonint-value-should-be-set", "mutation.add.with-default-jsonnull-value-return-error", "mutation.add.with-default-jsonobject-values-should-be-set", "mutation.add.with-default-value-no-value-provided-added-twice-unique-index-returns-error", "mutation.add.with-default-values-nil-values-provided-sets-nil-value", "mutation.add.with-default-values-no-values-provided-sets-default-value", "mutation.add.with-default-values-values-provided-sets-value"]

Omitted fields take their `@default(value: ...)` for Boolean, DateTime, String, Int, Float, Float32, Float64, JSON and Blob; explicit nulls store null and provided values win. A Blob default is the base64 of its bytes (`defra.blob.write`), and it is applied to every document that omits the field; a Blob default that names bytes the node does not hold fails collection creation with `default field value is invalid. Collection: <name>, Inner: Field '<field>' default holds no bytes`. JSON defaults may be int, float, bool, an object or a nested object (returned as canonical sorted-key JSON text); `@default(value: null)` on a JSON field fails schema creation with `default value is invalid`. A defaulted value still counts for a unique index: a second doc defaulting to the same `name` fails with `can not index a doc's field(s) that violates unique index`.

# `go.mutation.duplicate`: Identical content yields the same docID and is rejected

- **Parents:** ["go.mutation"]
- **Scenarios:** ["mutation.add.field_kinds.test-mutation-add-with-duplicate-jsonfield-returns-error", "mutation.add.given-duplicate-errors", "mutation.add.with-default-value-no-value-provided-added-twice-returns-error"]

Creating a document whose content matches an existing one (including two all-default documents, or JSON objects whose keys differ only in order) fails with `a document with the given ID already exists`, because the docID is derived deterministically from content.

# `go.mutation.unknown_field`: Writing a field the collection does not have

- **Parents:** ["go.mutation"]
- **Scenarios:** ["mutation.add.field_kinds.one_to_many.aliased-relation-name-non-existing-relation-single-side-no-idfield-error", "mutation.add.field_kinds.one_to_many.aliased-relation-name-with-invalid-field-error", "mutation.add.field_kinds.one_to_many.non-existing-relation-single-side-no-idfield-error", "mutation.add.field_kinds.one_to_many.with-invalid-field-error", "mutation.add.field_kinds.one_to_one.use-alias-with-invalid-field-error", "mutation.add.field_kinds.one_to_one.with-invalid-field-error", "mutation.add.given-non-existant-field-errors", "mutation.update.field_kinds.one_to_many.alias-relation-name-to-link-from-many-side-with-wrong-field-error", "mutation.update.field_kinds.one_to_many.relation-idto-link-from-many-side-with-wrong-field-error"]

Creating or updating a document with an unknown field fails with `the given field does not exist. Name: <field>` (e.g. `fieldDoesNotExist`, `notName`) and writes nothing. Setting a relation from the one side of a one-to-many (`published` or `_publishedID` on `Author`) fails the same way, naming that field.

# `go.mutation.null_args`: Null filter or docID on update and delete

- **Parents:** ["go.mutation"]
- **Scenarios:** ["mutation.delete.with-null-doc-id-succeeds", "mutation.delete.with-null-doc-ids-succeeds", "mutation.delete.with-null-filter-succeeds", "mutation.update.with-null-doc-id-succeeds", "mutation.update.with-null-doc-ids-succeeds", "mutation.update.with-null-filter-succeeds"]
- **Go-Bug-Suspect:** "'docID: null' is treated as no restriction, so the update or delete hits every document in the collection; truncate rejects the same null ('truncate docID cannot be null'). The NullDocIDs tests are copies of the NullDocID tests (both pass 'docID: null')."

`update_Users(filter: null, ...)` / `update_Users(docID: null, ...)` update every document, and `delete_Users(filter: null)` / `delete_Users(docID: null)` delete every document, returning them.

# `go.mutation.constraints`: `@constraints(size:)` on array fields

- **Parents:** ["go.mutation"]
- **Scenarios:** ["mutation.add.constraints.with-size-constrain-mismatch-should-error", "mutation.add.constraints.with-size-constrain-should-succeed", "mutation.update.constraints.test-mutation-update-with-size-constrain-mismatch-should-error", "mutation.update.constraints.test-mutation-update-with-size-constrain-should-succeed"]

For `numbers: [Int!] @constraints(size: 2)`, creating or updating with a two-element array succeeds and is returned; any other length fails with `array size mismatch`.

# `go.mutation.utc_now`: The `UTC_NOW` DateTime literal

- **Parents:** ["go.mutation"]
- **Scenarios:** ["mutation.add.field_kinds.test-mutation-add-with-date-time-sets-two-equal-utcnow-values", "mutation.add.field_kinds.with-date-time-with-utcnow", "mutation.add.mutation-add-with-default-values-no-values-provided-sets-utcnow-default-value", "mutation.add.with-default-values-no-values-provided-sets-two-equal-utcnow-default-value", "mutation.update.field_kinds.with-date-time-field-with-utcnow", "mutation.update.field_kinds.with-date-time-field-with-utcnow-should-be-equal", "mutation.upsert.mutation-upsert-with-date-time-field-with-utcnow-should-be-equal"]

`UTC_NOW` as an add, update or upsert input value, or as `@default(value: UTC_NOW)`, stores the current UTC timestamp. Every `UTC_NOW` within one request resolves to the same timestamp, so two aliased mutations in one request return equal `created` values.

# `defra.mutation.counter_result`: An update returns the new counter total

- **Parents:** ["go.mutation.crdt", "go.mutation.update"]
- **Scenarios:** ["mutation::update::crdt::counter_return::a_filtered_counter_update_returns_the_new_total"]

When a filtered update adds to or subtracts from an integer PN counter, the
returned row has the matching document's ID and its new total, not the amount
added or subtracted. A separate read gives the same total and shows that the
other documents kept their values.

# `go.mutation.field_kinds.other_scalars`: Boolean, String, Blob and DateTime scalars round-trip

- **Parents:** ["go.mutation.field_kinds"]
- **Scenarios:** ["mutation.add.field_kinds.with-blob", "mutation.add.field_kinds.with-bool", "mutation.add.field_kinds.with-date-time", "mutation.add.field_kinds.with-date-times-nano-seconds-appart", "mutation.add.field_kinds.with-non-nillable-blob", "mutation.add.field_kinds.with-non-nillable-bool", "mutation.add.field_kinds.with-non-nillable-date-time", "mutation.add.field_kinds.with-non-nillable-string", "mutation.add.field_kinds.with-string"]

Boolean, String, Blob (hex string `"00FF"` returned unchanged) and DateTime (RFC 3339 string or time value) fields, nillable or `!`, return the stored value. DateTime keeps nanosecond precision: values 1 ns apart are stored as three distinct documents with distinct times.

# `go.mutation.field_kinds.null_scalars`: Nillable scalars accept null

- **Parents:** ["go.mutation.field_kinds"]
- **Scenarios:** ["mutation.add.field_kinds.with-nillable-blob-nil", "mutation.add.field_kinds.with-nillable-bool-nil", "mutation.add.field_kinds.with-nillable-date-time-nil", "mutation.add.field_kinds.with-nillable-float32-nil", "mutation.add.field_kinds.with-nillable-float64-nil", "mutation.add.field_kinds.with-nillable-int-nil", "mutation.add.field_kinds.with-nillable-string-nil"]

Creating a document with null for a nillable Int, Float32, Float64, Boolean, String, Blob or DateTime field returns null for that field.

# `go.mutation.field_kinds.json`: JSON fields hold any JSON value

- **Parents:** ["go.mutation.field_kinds"]
- **Scenarios:** ["mutation.add.field_kinds.test-mutation-add-with-jsonfield-given-boolean-value-succeeds", "mutation.add.field_kinds.test-mutation-add-with-jsonfield-given-int-value-succeeds", "mutation.add.field_kinds.test-mutation-add-with-jsonfield-given-list-of-objects-value-succeeds", "mutation.add.field_kinds.test-mutation-add-with-jsonfield-given-list-of-scalars-value-succeeds", "mutation.add.field_kinds.test-mutation-add-with-jsonfield-given-null-value-succeeds", "mutation.add.field_kinds.test-mutation-add-with-jsonfield-given-object-value-succeeds", "mutation.add.field_kinds.test-mutation-add-with-jsonfield-given-string-value-succeeds"]

A `JSON` field stores and returns an object, a list of scalars, a list of objects, a number (returned as float64, e.g. 250), a string, a boolean or null.

# `go.mutation.relation.one_to_one_unique`: A one-to-one primary can link only one document

- **Parents:** ["go.mutation.relation"]
- **Scenarios:** ["mutation.add.field_kinds.one_to_one.errors-given-relation-already-established-via-primary", "mutation.update.field_kinds.one_to_one.alias-relation-name-to-link-from-primary-side", "mutation.update.field_kinds.one_to_one.relation-idto-link-from-primary-side"]

Creating or updating a second `Author` whose `_publishedID`/`published` points at a book another author already links fails with `can not index a doc's field(s) that violates unique index`.

# `go.mutation.relation.dangling`: Links to non-existent documents are accepted

- **Parents:** ["go.mutation.relation"]
- **Scenarios:** ["mutation.add.field_kinds.one_to_many.aliased-relation-name-non-existing-relation-many-side-added-doc", "mutation.add.field_kinds.one_to_many.non-existing-relation-many-side-added-doc", "mutation.add.field_kinds.one_to_one.no-child", "mutation.add.field_kinds.one_to_one.use-alias-with-non-existing-relation-primary-side-added-doc", "mutation.update.field_kinds.one_to_one.no-child"]
- **Go-Bug-Suspect:** "each test carries the comment 'This test should probably not pass, as it contains a reference to a document that doesnt exist'"

Creating or updating a document whose relation ID (`_publishedID`, `published`, `_authorID`, `author`) is a well-formed docID that does not exist succeeds, and the document is returned by a query.

# `go.mutation.update.by_id`: Update by docID

- **Parents:** ["go.mutation.update"]
- **Scenarios:** ["mutation.update.with-id", "mutation.update.with-id-and-version-return-results", "mutation.update.with-ids", "mutation.update.with-non-existant-id"]

`update_Users(docID: "<id>", input: {points: 59})` updates and returns only that document; a list of docIDs updates exactly those documents; an unknown docID (`bae-does-not-exist`) returns an empty list without error. Selecting `_version { cid }` returns two entries, the update commit then the create commit.

# `go.mutation.update.collection_filter`: Collection API update-with-filter

- **Parents:** ["go.mutation.update"]
- **Scenarios:** ["mutation.update.update-with-filter-succeeds", "mutation.update.update-with-map-filter-large-integer-straddling2-to53-updates-only-exact-match", "mutation.update.update-with-map-filter-succeeds", "mutation.update.update-with-none-option-filter-updates-all-documents", "mutation.update.update-with-some-option-filter-succeeds"]

The collection's update-with-filter accepts a filter as GraphQL text, a map, or an optional filter, plus a JSON updater (`{"name": "Eric"}`), and updates matching documents; no filter updates every document. An int filter `_eq: 9007199254740993` updates only that document, not its neighbour 9007199254740992.

# `defra.mutation.update.required_timestamp`: A refused null update keeps the stored timestamp

- **Parents:** ["go.mutation.update"]
- **Scenarios:** ["mutation::update::field_kinds::date_time_required::rejected_null_update_preserves_required_timestamp_and_prior_edit"]

An update can omit a `DateTime!` field and change another field. Setting the required timestamp to null fails with `null value provided for non-nillable field. Name: <field>`. The rejected update changes no fields, even when it also supplies a valid value for another field. The document keeps its ID, timestamp and prior edit.

# `go.mutation.update.set_null`: Setting a scalar to null

- **Parents:** ["go.mutation.update"]
- **Scenarios:** ["mutation.update.field_kinds.if-blob-field-set-to-null-should-be-nil", "mutation.update.field_kinds.if-bool-field-set-to-null-should-be-nil", "mutation.update.field_kinds.if-date-time-field-set-to-null-should-be-nil", "mutation.update.field_kinds.if-float-field-set-to-null-should-be-nil", "mutation.update.field_kinds.if-int-field-set-to-null-should-be-nil", "mutation.update.field_kinds.if-jsonfield-set-to-null-should-be-nil", "mutation.update.field_kinds.if-string-field-set-to-null-should-be-nil"]

Updating a nillable Blob, Boolean, DateTime, Float, Int, JSON or String field to `null` makes a later query return null for it.

# `go.mutation.update.array_clear`: Updating an array to null or empty

- **Parents:** ["go.mutation.update"]
- **Scenarios:** ["mutation.update.field_kinds.with-array-of-booleans-to-empty", "mutation.update.field_kinds.with-array-of-booleans-to-nil", "mutation.update.field_kinds.with-array-of-floats-to-empty", "mutation.update.field_kinds.with-array-of-floats-to-nil", "mutation.update.field_kinds.with-array-of-ints-to-empty", "mutation.update.field_kinds.with-array-of-ints-to-nil", "mutation.update.field_kinds.with-array-of-strings-to-empty", "mutation.update.field_kinds.with-array-of-strings-to-nil"]

Updating a `[Boolean!]`, `[Float!]`, `[Int!]` or `[String!]` field to `null` returns null, and to `[]` returns an empty list (distinct from null).

# `go.mutation.update.array_replace`: Updating an array replaces it whole

- **Parents:** ["go.mutation.update"]
- **Scenarios:** ["mutation.update.field_kinds.with-array-of-booleans-to-larger-size", "mutation.update.field_kinds.with-array-of-booleans-to-same-size", "mutation.update.field_kinds.with-array-of-booleans-to-smaller-size", "mutation.update.field_kinds.with-array-of-floats-to-larger-size", "mutation.update.field_kinds.with-array-of-floats-to-same-size", "mutation.update.field_kinds.with-array-of-floats-to-smaller-size", "mutation.update.field_kinds.with-array-of-ints-to-larger-size-positive-values", "mutation.update.field_kinds.with-array-of-ints-to-same-size-mixed-values", "mutation.update.field_kinds.with-array-of-ints-to-same-size-positive-values", "mutation.update.field_kinds.with-array-of-ints-to-smaller-size-positive-values", "mutation.update.field_kinds.with-array-of-strings-to-larger-size", "mutation.update.field_kinds.with-array-of-strings-to-same-size", "mutation.update.field_kinds.with-array-of-strings-to-smaller-size"]

Updating `[Boolean!]`, `[Float!]`, `[Int!]` or `[String!]` with a same-size, shorter or longer list returns exactly the new list (e.g. `[1, 2, 3, 5, 8]` to `[1, 2, 3]` returns `[1, 2, 3]`; negative ints kept), with no leftover elements.

# `go.mutation.update.nillable_arrays`: Updating arrays with null elements

- **Parents:** ["go.mutation.update"]
- **Scenarios:** ["mutation.update.field_kinds.with-array-of-nillable-booleans", "mutation.update.field_kinds.with-array-of-nillable-floats", "mutation.update.field_kinds.with-array-of-nillable-ints", "mutation.update.field_kinds.with-array-of-strings-ints", "mutation::update::field_kinds::array_nillable_clear::clear_boolean_list", "mutation::update::field_kinds::array_nillable_clear::clear_float_list", "mutation::update::field_kinds::array_nillable_clear::clear_int_list", "mutation::update::field_kinds::array_nillable_clear::clear_string_list"]

Updating a `[Boolean]`, `[Float]`, `[Int]` or `[String]` field from e.g. `[1, null, 3]` to `[null, 2, 3, null, 8]` returns the new list with nulls in their positions.
A query by document ID returns `null`, `[]` or `[null]` according to which value was last written. Setting the whole field to `null` returns `null` even when its previous value was `[null]`.

# `go.mutation.upsert.apply`: Upsert adds on no match and updates on one match

- **Parents:** ["go.mutation.upsert"]
- **Scenarios:** ["mutation.upsert.mutation-upsert-simple-with-filter-match-and-version-updates-doc", "mutation.upsert.mutation-upsert-simple-with-filter-match-on-same-field-updates-doc", "mutation.upsert.mutation-upsert-simple-with-filter-match-updates-doc", "mutation.upsert.mutation-upsert-simple-with-no-filter-match-adds-new-doc"]

With no document matching `filter`, `upsert_Users` creates one from `add` and returns it; with exactly one match it applies `update` to that document (including changing the filtered field, `name` "Bob" to "John") and returns the updated document.

# `defra.mutation.upsert.deleted`: A filtered upsert ignores a deleted match

- **Parents:** ["go.mutation.upsert"]
- **Scenarios:** ["mutation::upsert::after_soft_delete::a_filtered_upsert_creates_beside_a_tombstone_then_updates_only_the_live_row"]

A deleted row does not count as a live match. If `add` would recreate its
identity, the upsert refuses with `a document with the given ID has been
deleted` and names that ID. No live row appears. Different content creates
a new row under a different ID. A later upsert updates that live row and
leaves the original tombstone and its values unchanged.

# `go.mutation.upsert.errors`: Upsert rejects ambiguous or missing arguments

- **Parents:** ["go.mutation.upsert"]
- **Scenarios:** ["mutation.upsert.mutation-upsert-simple-with-filter-match-multiple-returns-error", "mutation.upsert.mutation-upsert-simple-with-null-add-input-returns-error", "mutation.upsert.mutation-upsert-simple-with-null-filter-input-returns-error", "mutation.upsert.mutation-upsert-simple-with-null-update-input-returns-error", "mutation.upsert.mutation-upsert-simple-with-unique-composite-index-and-duplicate-update-returns-error"]

A filter matching several documents fails with `cannot upsert multiple matching documents`; `add: null`, `update: null` or `filter: null` fail with `Argument "add" has invalid value <nil>` (resp. `"update"`, `"filter"`); an update that collides on a unique composite index fails with `can not index a doc's field(s) that violates unique index`.

# `go.mutation.delete.by_id`: Delete by docID

- **Parents:** ["go.mutation.delete"]
- **Scenarios:** ["mutation.delete.with-deleted-field", "mutation.delete.with-empty-ids", "mutation.delete.with-idand-alias", "mutation.delete.with-ids", "mutation.delete.with-ids-and-empty-filter", "mutation.delete.with-ids-and-select-alias", "mutation.delete.with-ids-known-and-unknown", "mutation.delete.with-ids-multiple-unknown-id", "mutation.delete.with-ids-single-unknown-id", "mutation.delete.with-idunknown-value", "mutation.delete.with-idunknown-value-and-unrelated-record-in-collection", "mutation.delete.with-update-and-ids-and-select-alias"]

`delete_User(docID: ...)` with one ID or a list deletes and returns those documents (`_deleted` is true in the response; `_docID` can be aliased, also after an update); unknown IDs are skipped and return nothing, without error; `docID: []` deletes nothing; an empty `filter: {}` alongside docIDs does not widen the deletion.

# `go.mutation.delete.by_filter`: Delete by GraphQL filter

- **Parents:** ["go.mutation.delete"]
- **Scenarios:** ["mutation.delete.with-empty-filter", "mutation.delete.with-filter", "mutation.delete.with-filter-matching-multiple-docs", "mutation.delete.with-filter-no-match", "mutation.delete.with-filter-on-empty-collection"]

`delete_User(filter: {name: {_eq: "Shahzad"}})` deletes and returns every matching document; `filter: {}` deletes all; a filter with no match, or on an empty collection, returns an empty list.

# `go.mutation.delete.collection_filter`: Collection API delete-with-filter

- **Parents:** ["go.mutation.delete"]
- **Scenarios:** ["mutation.delete.delete-with-filter-succeeds", "mutation.delete.delete-with-filter-with-multiple-matching-docs-deletes-all", "mutation.delete.delete-with-map-filter-large-integer-straddling2-to53-deletes-only-exact-match", "mutation.delete.delete-with-map-filter-succeeds", "mutation.delete.delete-with-none-option-filter-deletes-all-documents", "mutation.delete.delete-with-some-option-filter-succeeds"]

The collection's delete-with-filter accepts GraphQL filter text, a map or an optional filter and deletes every matching document; no filter deletes all documents. An int filter `_eq: 9007199254740993` deletes only that document, not 9007199254740992.

# `go.mutation.delete.relation`: Deleting related documents

- **Parents:** ["go.mutation.delete"]
- **Scenarios:** ["mutation.delete.field_kinds.one_to_many.test-deletion-of-adocument-using-single-doc-idwith-show-deleted-document-query", "mutation.delete.field_kinds.one_to_one_to_one.test-relational-deletion-of-adocument-using-single-key-success", "mutation.delete.field_kinds.one_to_one_to_one.test-relational-deletion-of-adocument-using-single-key-with-alias-success", "mutation.delete.field_kinds.one_to_one_to_one.test-relational-deletion-of-adocument-using-single-key-with-multi-documents-with-alias-success", "mutation.delete.field_kinds.one_to_one_to_one.txn-deletion-of-related-doc-from-non-primary-side-backward-direction", "mutation.delete.field_kinds.one_to_one_to_one.txn-deletion-of-related-doc-from-non-primary-side-forward-direction", "mutation.delete.field_kinds.one_to_one_to_one.txn-deletion-of-related-doc-from-primary-side-backward-direction", "mutation.delete.field_kinds.one_to_one_to_one.txn-deletion-of-related-doc-from-primary-side-forward-direction"]

Deleting a document that takes part in relations (Book/Author/Publisher one-to-one-to-one) returns its docID. After a committed delete of a linked book, `Publisher { published }` is null and `Book` is empty; after deleting the publisher, `Book { publisher }` is null. `Author(showDeleted: true) { published { _deleted } }` lists the deleted book with `_deleted: true` next to live ones.

# `go.mutation.txn.isolation`: Uncommitted writes are visible only inside their transaction

- **Parents:** ["go.mutation.txn"]
- **Scenarios:** ["mutation.delete.field_kinds.one_to_one_to_one.atxn-can-read-arecord-that-is-deleted-in-anon-commited-txn-backward-direction", "mutation.delete.field_kinds.one_to_one_to_one.atxn-can-read-arecord-that-is-deleted-in-anon-commited-txn-forward-direction", "mutation.delete.mutation-deletion-with-idand-txn", "mutation.delete.mutation-deletion-with-ids-and-txn", "mutation.mix.mutation-with-txn-deletes-user-given-same-transaction", "mutation.mix.mutation-with-txn-does-not-deletes-user-given-different-transactions", "mutation.mix.mutation-with-txn-does-not-update-user-given-different-transactions", "mutation.mix.mutation-with-txn-does-update-user-given-same-transactions"]

A transaction sees its own adds, updates and deletes (a doc deleted in txn 0 is absent from txn 0's queries). Another open transaction does not: it cannot delete a doc added in an uncommitted txn (`delete_User` returns empty), sees the pre-update value, and still reads a doc (and its relation, both directions) deleted in an uncommitted txn until that txn commits.

# `go.mutation.txn.atomic`: Discarded and concurrently used transactions stay atomic

- **Parents:** ["go.mutation.txn"]
- **Scenarios:** ["mutation.add.mutation-add-add-after-discard", "mutation.update.concurrent-commit", "mutation.update.concurrent-discard", "mutation.update.concurrent-write"]

A write to a discarded transaction fails with `transaction not found` and nothing is stored. Two concurrent updates in one transaction leave either one update or the other, never a mix of their fields; an update racing a commit leaves either the old or the new values whole; an add racing a discard leaves the collection empty.

# `go.mutation.ordering`: Mutation fields run in request order

- **Parents:** ["go.mutation"]
- **Scenarios:** ["mutation.mix.test-mutation-multiple-operations-execute-in-request-order", "mutation.mix.test-mutation-multiple-operations-via-fragment-spread-execute-in-request-order"]

Several aliased `add_User` fields in one mutation execute serially in the order they appear, so an unordered `User` query returns them in that insertion order; a fragment spread executes where it is spread, not where the fragment is defined.

# `defra.mutation.delete_update_order`: An update after a delete sees no live row

- **Parents:** ["go.mutation"]
- **Scenarios:** ["mutation::mix::delete_update::a_delete_leaves_no_row_for_the_next_update", "mutation::mix::delete_update::an_update_before_the_delete_is_in_the_history", "mutation::mix::delete_update::a_later_request_cannot_update_a_deleted_row", "mutation::mix::delete_update::a_filtered_update_skips_a_pending_delete"]

Deleting Ada by ID and updating the same ID to Bea in the next root of one
mutation returns the deleted ID and an empty update list. Ada stays deleted
with just the create and delete commits. Go v1.2.0 instead reports `document
not found or not authorized to access` and rolls back both roots. In the
reverse order both roots return the ID, and the deleted row is Bea with
three commits. A separate update after deletion returns no rows and adds no
commit.

In an explicit transaction, an update filtered by Ada's name skips the
pending deletion. An ordinary query sees no row inside the transaction and
still sees Ada outside it. After commit the ordinary query returns no row,
and the deleted document still has only the create and delete commits.

# `go.mutation.request_validation`: Malformed mutation requests

- **Parents:** ["go.mutation"]
- **Scenarios:** ["mutation.delete.without-sub-selection", "mutation.delete.without-sub-selection-fields", "mutation.special.test-mutation-invalid-mutation"]

An unknown mutation field fails with `Cannot query field "dostuff_User" on type "Mutation".`; `delete_User` without a selection set fails with `Field "delete_User" of type "[User]" must have a sub selection.`; an empty selection set fails with a `Syntax Error GraphQL` error.

# `defra.mutation.relation.update_alias`: A malformed author ID leaves the book linked to its author

- **Parents:** ["go.mutation.relation"]
- **Scenarios:** ["mutation::update::field_kinds::one_to_many::graphql_alias::an_invalid_graphql_author_update_preserves_the_existing_relation"]

A GraphQL `update_Book` that supplies a malformed document ID in `input.author`
returns the invalid-ID error. Both `_authorID` and `author` still point to the
original author. Supplying a valid ID through the same field changes both on
the same book.

# `go.mutation.relation.one_to_many_link`: Linking a one-to-many from the many side

- **Parents:** ["go.mutation.relation"]
- **Scenarios:** ["mutation.add.field_kinds.one_to_many.alias-relation-name-and-internal-id-both-produce-same-doc-id", "mutation.add.field_kinds.one_to_many.aliased-relation-name-to-link-from-many-side", "mutation.add.field_kinds.one_to_many.relation-idto-link-from-many-side", "mutation.update.field_kinds.one_to_many.alias-relation-name-to-link-from-many-side", "mutation.update.field_kinds.one_to_many.relation-idto-link-from-many-side"]
- **Scope:** "the same-docID test is excluded from the signed-docs multiplier (it asserts a hard-coded docID)"

Setting `_authorID` or `author` on a `Book` links it, visible as `Author { published { name } }` and `Book { author { name } }`; re-pointing it to another author moves the book (the old author's `published` becomes empty). The alias and `_authorID` forms produce the same book docID (`bae-6dfd1924-d27b-55d0-9eaf-152b5d873fc1`).

# `go.net.peers.disconnect`: Disconnecting peers

- **Parents:** ["go.net.peers"]
- **Scenarios:** ["net.info.net-info-disconnect-empty-list", "net.info.net-info-disconnect-multiple-peers", "net.info.net-info-disconnect-single-peer"]

Disconnecting from one or several connected peers leaves the active peer list empty; disconnecting an empty list fails with `addresses cannot be empty`.

# `go.net.subscribe.collection_list`: Listing collection subscriptions

- **Parents:** ["go.net.subscribe"]
- **Scenarios:** ["net.simple.peer.subscribe.collection.p2-pcollection-add-get-multiple", "net.simple.peer.subscribe.collection.p2-pcollection-add-get-single", "net.simple.peer.subscribe.collection.p2-pcollection-add-remove-get-multiple", "net.simple.peer.subscribe.collection.p2-pcollection-add-remove-get-single", "net.simple.peer.subscribe.collection.p2-pcollection-get-all"]

Listing P2P collections returns nothing until some are added, then exactly the added collection IDs; removing one leaves only the rest.

# `defra.net.peers.sticky_disconnect`: Explicit disconnect blocks background reconnect

- **Parents:** ["go.net.peers.disconnect"]
- **Scenarios:** ["net::info::disconnect_reconnect::a_replicator_retry_does_not_redial_a_disconnected_peer"]

After an explicit disconnect, background retries and incoming connections do not reconnect that peer until an explicit local dial clears the disconnect marker.
A refused connection that was never announced does not emit a peer-disconnected event.

# `defra.net.peers.sticky_disconnect.pinc_both_sides`: Over pinc, neither side dials back

- **Parents:** ["defra.net.peers.sticky_disconnect"]
- **Scenarios:** ["net::pinc_sticky_disconnect::a_disconnected_peer_is_not_dialed_back_from_either_side"]

Over pinc, after node A runs `DisconnectPeers` for node B, neither node dials the other again through peer exchange: when a third node hands A a peer list naming B, or B a list naming A, the two stay disconnected. A dial decided before the disconnect that lands after it does not reconnect them either. Each node keeps at most 4096 peers it disconnected and 4096 peers that disconnected it; past that the oldest leaves its set, is dialed and admitted again, and the node's sync status counts it.

# `defra.net.pinc.hubless`: Directly connected pinc peers exchange topic messages

- **Parents:** ["defra.net"]
- **Scenarios:** ["net::hubless::a_collection_subscription_delivers_a_peer_write_without_a_hub", "net::hubless::a_direct_peer_gets_an_encrypted_documents_key_without_a_hub", "net::hubless::an_unsubscribed_collection_is_not_delivered_without_a_hub"]

Two pinc nodes that name no hub and hold a direct session carry their topic messages over that session. A publish goes to every connected peer and the receiver applies its subscription filter. Sending to connected peers that did not subscribe is accepted for this version. A collection subscription receives the other node's writes, and the KMS request and response deliver the key for an encrypted document. A connected peer that did not subscribe to the topic receives neither the topic's head hints nor its raw messages in its engine.

A hubless node paired with a hub-backed node is unsupported: requests can reach the hub-backed side directly, but its replies leave through its hub rather than the direct session.

The hubless topic peer list contains connected peers, not confirmed subscribers. A KMS request can therefore start before its key holder subscribes. It republishes during its five-second response window; if the key holder joins after that window, the attempt can return `KeyUnavailable`.

# `defra.net.peers.sticky_disconnect.pinc_inbound_refused`: Over pinc, the disconnected peer cannot connect back

- **Parents:** ["defra.net.peers.sticky_disconnect"]
- **Scenarios:** ["net::pinc_sticky_disconnect::a_disconnected_peer_cannot_connect_back", "net::pinc_sticky_disconnect::a_peer_that_dialed_in_cannot_connect_back_after_being_disconnected"]
- **Scope:** "The admission-response-before-close window is forced by the crate regression a_close_while_the_connected_event_waits_does_not_fail_the_admitted_dial. Testo cannot hold the endpoint's event queue full to force that window. The adapter returns early if it sees a connected peer, but a link can appear between that check and the dial. The crate tests a_refused_probe_on_a_held_link_closes_it and a_failed_probe_on_a_held_link_keeps_it cover that re-probe."

Over pinc, after node A runs `DisconnectPeers` for node B, A refuses every connection from B, B's `ConnectPeers` to A included, until A itself lifts the disconnect or, past 4096 later disconnects, B leaves A's set. A failed `ConnectPeers` reports `failed to connect:` followed by its actual cause. A known remote `DENIED` close is an authorization error naming `dial: peer refused the connection`; a transport that reports only a handshake close keeps that cause rather than inventing a denial reason. A's active peers do not list B meanwhile. An explicit new dial is reported connected only after the remote application answers; elapsed time without a refusal is not admission.

Once the remote application has answered with a valid admission response, a later close is a disconnect, not a failed `ConnectPeers`. Waiting for room to deliver the connected event does not change the admitted dial's result.

When an explicit dial reaches pinc and finds an existing link, it probes that link again. A remote `DENIED` close ends the link and fails the dial with the same authorization error. Any other probe failure reports its cause and leaves the link up, unless the peer closed it. A peer leaves the active peer list only when its last link ends.

# `defra.net.peers.sticky_disconnect.pinc_lift`: Over pinc, an explicit connect or a replicator lifts the disconnect

- **Parents:** ["defra.net.peers.sticky_disconnect"]
- **Scenarios:** ["net::pinc_sticky_disconnect::an_explicit_connect_lifts_a_disconnect", "net::pinc_sticky_disconnect::a_replicator_lifts_a_disconnect"]

Over pinc, after node A runs `DisconnectPeers` for node B, A's `ConnectPeers` to B, or A's `AddReplicator` naming B, connects the two again and lifts the disconnect on both sides: each lists the other as an active peer, and a document A creates afterwards reaches B through the replicator. The end of the link A hung up on, seen by B only after A connected again, does not keep A away from B. A replicator retry, a management request and peer exchange do not lift it.

# `defra.net.peers.sticky_disconnect.pinc_drop_quiets_nothing`: Over pinc, a dropped link is dialed again

- **Parents:** ["defra.net.peers.sticky_disconnect"]
- **Scenarios:** ["net::pinc_sticky_disconnect::a_restarted_peer_is_dialed_back"]

Over pinc, only `DisconnectPeers` keeps a peer away. When a link ends any other way (the peer restarts, stops or times out), peer exchange dials the peer again as soon as a list names it. A restart forgets every disconnect the restarted node ran.

# `defra.net.peers.sticky_disconnect.operator_revocation`: Disconnects do not grant revoke authority

- **Parents:** ["defra.net.peers.sticky_disconnect"]
- **Scenarios:** ["net::pinc_revocation::a_connect_after_disconnect_then_deny_keeps_the_denial", "net::pinc_revocation::a_connect_after_deny_then_disconnect_keeps_the_denial"]
- **Scope:** "In-process: the allow and deny operations are embedder APIs"

A disconnect does not revoke the peer. Disconnecting before or after an operator denial, explicitly reconnecting, and evicting an old disconnect do not lift that denial. An explicit connect to the locally denied peer fails with `the peer is revoked`; an authorized allow lets it connect again. Disconnect entries do not consume space in the separate operator revocation table.

# `defra.net.peers.pinc_hybrid_identity`: Pinc peer authentication is hybrid

- **Parents:** ["go.net.peers"]
- **Scenarios:** ["net::pinc_hybrid_identity::two_hybrid_identity_peers_replicate", "net::pinc_hybrid_identity::a_hybrid_peer_with_one_invalid_signature_half_is_refused", "net::pinc_hybrid_identity::a_restart_keeps_the_hybrid_peer_id", "seed::tests::a_legacy_ed25519_file_gets_one_independent_ml_dsa_seed", "seed::tests::racing_starts_all_return_the_pair_the_file_keeps", "seed::tests::a_legacy_file_behind_a_symbolic_link_is_upgraded_in_place", "peer_key::tests::a_hybrid_key_file_is_imported_with_both_halves", "peer_key::tests::a_legacy_ed25519_peerstore_key_gets_one_stable_ml_dsa_seed", "peer_key::keyring_tests::a_keyring_with_only_an_ed25519_key_gets_one_stable_ml_dsa_seed", "peer_key::keyring_tests::a_recorded_identity_refuses_a_missing_or_replaced_ml_dsa_seed", "peer_key::keyring_tests::a_recorded_ed25519_identity_is_upgraded_once", "peer_key::keyring_tests::a_start_key_is_64_ed25519_bytes_or_96_hybrid_bytes"]
- **Scope:** "The upgrade of an Ed25519-only store, the keyring checks and the start-key forms are crate tests: no testo client can seed an older key file, peerstore or application keyring"

A node's pinc identity is Ed25519 plus ML-DSA-65, built from two independently generated 32-byte seeds. The ML-DSA-65 seed is never derived from the Ed25519 seed, so stealing the stored Ed25519 seed does not yield the ML-DSA-65 half. Neither half alone authenticates the identity: a peer signature whose Ed25519 or ML-DSA-65 half does not verify is refused through DefraDB's signed-sender verification. Its peer ID is pinc's tagged hybrid node ID, `04.` followed by 64 lowercase hex digits. Two hybrid-identity nodes connect and replicate a document. Every storage mode persists and reloads both seeds: the keyring keeps the Ed25519 key under `peer-key` and the ML-DSA-65 seed under `peer-key-ml-dsa`; the peerstore keeps `/p2p/local-peer-key` and `/p2p/local-peer-ml-dsa-seed`; and the hub key file holds the Ed25519 seed followed by the ML-DSA-65 seed in 64 bytes. A store that has only an Ed25519 seed generates one independent ML-DSA-65 seed once and persists it. Starts racing on one key file all use the pair the file ends up holding, and a key file named through a symbolic link is upgraded where the link points. A node that keeps its key in its store imports a 32-byte or 64-byte key file once, with both halves when it holds both. A node started with an application keyring records its peer ID: a later start whose keyring lost either half fails with `peer key is missing from the configured keyring; restore the original keyring`, and one whose keyring holds another half fails with `keyring peer identity does not match this database`; a store that recorded only the Ed25519 public key records the peer ID once its ML-DSA-65 seed exists. Replacing the CLI keyring's peer key (`keyring new --force`, the wizard) removes the old ML-DSA-65 seed too. A start key (`p2p_private_key`) is a 64-byte Ed25519 key, or 96 bytes: that key followed by a 32-byte ML-DSA-65 seed. The 96-byte form gives the same peer ID on every start; the 64-byte form gets a fresh ML-DSA-65 seed for each start, so its peer ID changes every time, unlike Go's `P2PPrivateKey`. Restarting from the same store keeps the same `04.` peer ID; two stores with the same Ed25519 seed and different ML-DSA-65 seeds have different peer IDs. The first start on this release changes the node's peer ID from the legacy 64-hex Ed25519 ID to the `04.` hybrid ID, so peer IDs stored in replica configuration, allowlists and hub tickets must be updated once. A node already started on a build that derived its ML-DSA-65 half from the Ed25519 seed changes from that `04.` ID to a new one the same way. A hybrid node accepts an older node's Ed25519 origins and signed senders that still identify themselves by the legacy key; an older node cannot verify a hybrid node's tagged signatures or origins, so mixed-version connectivity is one-way during the upgrade. A relayed hybrid origin must carry `SourcePublicKey`, because the tagged node ID is a digest rather than the public key.

# `defra.net.peers.pinc_no_early_data`: No application data before a pinc peer answers

- **Parents:** ["go.net.peers"]
- **Scenarios:** ["defra_pinc::tests::redial::a_resumed_connection_does_not_write_application_data_before_the_peer_answers"]

A DefraDB node sends no application stream or datagram on a pinc connection until the peer has answered the handshake, including a resumed connection whose prior access and ticket pinc still holds. Opening a stream to a peer that stopped therefore fails before any request is written, and the peer is not counted as connected.

# `defra.net.peers.pinc_address`: Peer addresses are pinc addresses, not multiaddrs

- **Parents:** ["go.net.peers"]
- **Scenarios:** ["net::info::pinc_address::peer_info_and_active_peers_list_pinc_addresses"]

A node's peer info lists its addresses as pinc writes them, `<peer id>@<ip>:<port>`, one per address it can be reached at, where a hybrid peer ID is `04.` followed by 64 lowercase hex digits and `<ip>:<port>` is one socket address (an IPv6 address in brackets, `[::1]:9171`). Its active peers list each connected peer the same way, at the address it was dialed at or the one it connected from (the bare peer ID when neither is known). None of them is a libp2p multiaddr (`/ip4/<ip>/tcp/<port>/p2p/<peer id>`), which a Go node lists. A Go node speaks libp2p and a Rust node speaks pinc, so the two cannot connect and documents do not replicate between them.

# `defra.replicator_filter`: A replicator that pushes only matching documents

- **Parents:** ["defra"]

`AddReplicator` takes, per collection, query-filter conditions (`Filters` over HTTP, `--filter` on the CLI) that a document must match to be pushed. The sender evaluates them, so a document that does not match is never sent.

# `defra.replicator_filter.push`: Only matching documents are pushed

- **Parents:** ["defra.replicator_filter"]
- **Scenarios:** ["net::simple::replicator::with_filter::an_in_filter_pushes_only_the_listed_values", "net::simple::replicator::with_filter::a_filter_on_two_fields_pushes_documents_matching_both", "net::simple::replicator::with_filter::an_and_of_filters_pushes_documents_matching_every_one", "net::simple::replicator::with_filter::a_relay_filters_a_document_it_received_from_a_peer"]

With `{agent_did: {_in: ["did:a", "did:b"]}}`, documents for `did:a` and `did:b` reach the target and one for `did:c`, written before them, does not. With `{agent_did: {_eq: "did:a"}, kind: {_eq: "x"}}`, only the document matching both fields reaches it; `(did:a, y)` and `(did:b, x)` do not. `{_and: [{agent_did: {_eq: "did:a"}}, {kind: {_eq: "x"}}]}` composes filters the same way. A relay with a filtered replicator applies that filter to a document it received from an unfiltered replicator just as it does to its own write: in a `db0 -> db1 -> db2` chain where `db1 -> db2` matches `agent_did: did:a`, the matching documents written on `db0` and `db1` both reach `db2`, while a non-matching document written on `db0` stops at `db1`. When `db0` later deletes its matching document, the delete reaches `db2` and removes it there too.

# `defra.replicator_filter.validation`: A filter the schema cannot satisfy is refused

- **Parents:** ["defra.replicator_filter"]
- **Scenarios:** ["net::simple::replicator::with_filter::a_filter_the_schema_cannot_satisfy_is_refused"]

Adding the replicator fails, and nothing is pushed, when the filter names a field the collection lacks (`... not found ...`), gives an `_in` value of the wrong type (`["did:a", 42]` on a String: `... does not match the field type`), or reaches a field that is not `@immutable`, even inside an `_or` (`... must be marked @immutable`).

# `defra.crdt.lww_projection`: Last-write-wins register values

- **Parents:** ["go.net.crdt"]

# `defra.crdt.lww_projection.datetime`: Equal-priority DateTimes converge

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["net::simple::peer::crdt::lww_convergence::concurrent_datetime_updates_converge_after_reconnect"]

After two disconnected writers set the same `DateTime` to `2024-01-15T10:30:00.5Z` and `2024-01-15T10:30:00.75Z`, both read `2024-01-15T10:30:00.75Z` after exchanging updates.

# `defra.crdt.lww_projection.blob`: A replicated byte array competes as a Blob

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::blob_array_ties_match_local_bytes"]

At equal priority two writers keep the same Blob, whichever of them receives the other's value as an array of bytes: of Blob `01` and Blob `02` both keep `02`. The order is that of the hashes and says nothing about the bytes.

# `defra.crdt.lww_projection.index`: Unique indexes compare stored Float32 values

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::unique_float_index_uses_the_stored_value"]

After the native API stores integer `16777217` in a unique Float32 field, inserting `16777216.0` fails with `can not index a doc's field(s) that violates unique index. DocID: <new document's DocID>, x: Float32(16777216.0)`. Deleting the original document frees the rounded value. Retrying the same write returns the DocID named in the error.

# `defra.crdt.lww_projection.identity`: Rejected creates leave the document ID available

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::rejected_register_does_not_reserve_identity"]

Retrying a rejected create with an infinite `[Float32]` element reports `invalid LWW state` rather than a duplicate document, even after committing another create in the batch.

# `defra.crdt.lww_projection.nan`: NaN payloads do not change the register

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_native::nan_payloads_do_not_create_a_commit"]

Writing a second NaN to a native floating-point field creates no commit even if the payload bits change.

# `defra.crdt.lww_projection.immutable_datetime`: Replaying an immutable timestamp preserves its stored value

- **Parents:** ["defra.crdt.lww_projection"]
- **Scope:** "The tagged scenario checks projection equality only. The merge tests `a_replicated_immutable_datetime_accepts_the_same_timestamp` and `immutable_datetime_rejects_changed_or_invalid_replay` inject field blocks directly to exercise the immutable guard. Clients cannot choose the raw replicated bytes."
- **Scenarios:** ["mutation::update::field_kinds::register_values::immutable_datetime_compares_stored_text_with_the_wire_timestamp"]

An immutable DateTime stored as `2024-01-01T00:00:00.5Z` accepts the same timestamp sent as `2024-01-01T00:00:00.500+00:00`. A different offset or instant changes the stored value. Repeating invalid timestamp text does not turn it into a valid DateTime vote.

# `defra.crdt.lww_projection.float32`: Float32 writes compare and return the rounded value

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_native::float32_votes_follow_the_stored_precision"]

A native update setting a Float32 to integer `16777217` returns the stored value `16777216.0`. Repeating that integer creates no commit. An immutable field holding that value accepts the repeat but rejects `16777218` with `immutable field 'fixed' cannot be changed`.

# `defra.crdt.lww_projection.float64`: Float64 writes compare and return the stored value

- **Parents:** ["defra.crdt.lww_projection"]
- **Scope:** "The tagged native mutation scenario covers local updates. The merge test `a_replicated_immutable_float64_accepts_the_same_integer` installs the stored float and replays an integer field block against that immutable baseline. Clients cannot choose the raw block bytes or bypass the local no-op filter."
- **Scenarios:** ["mutation::update::field_kinds::register_native::float64_votes_follow_the_stored_precision"]

Setting a Float64 to integer `9007199254740993` returns `9007199254740992.0`, the value read back. Repeating the integer creates no commit. An immutable Float64 `fixed` holding `7.0` accepts integer `7` and rejects `8` with `immutable field 'fixed' cannot be changed`.

# `defra.crdt.lww_projection.float_arrays`: Float array updates return the stored values

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_native::float_array_updates_return_the_stored_values"]

Updating a Float32 or Float64 array with integers returns the stored values at the declared precision without changing the document ID. Repeating the same input creates no commit. Zero signs, null elements and empty arrays survive the update.

# `defra.crdt.lww_projection.json_range`: JSON blocks reject integers below the signed minimum

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::json_block_rejects_integers_below_the_signed_minimum"]

A replicated JSON array `[-9223372036854775809]` for `meta` fails with `cannot decode the data of field meta: invalid LWW state`. The array `[-9223372036854775808]` retains its exact value.

# `defra.crdt.lww_projection.unsigned`: JSON preconditions compare exact unsigned integers

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_native::adjacent_unsigned_json_votes_conflict"]

If a JSON field holds `9223372036854775808`, expecting `9223372036854775809` causes a transaction conflict on both a whole-document and a field-specific conditional update.

# `defra.crdt.lww_projection.immutable_json`: Immutable JSON compares exact integers

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::immutable_json_distinguishes_adjacent_integers"]

Replacing `{"x":9007199254740992}` with `{"x":9007199254740993}` on `meta: JSON @immutable` fails with `immutable field 'meta' cannot be changed` and leaves the original intact. Repeating the same value succeeds, including a JSON number written as `1.0` and read back as `1`.

Scope: `json_document_seeds_keep_exact_integers` checks that JSON objects and mixed, nested arrays retain exact signed integers when repairing a stale register. The native fixture supplies the older register bytes that clients cannot submit.

# `defra.crdt.lww_projection.json_repeat`: Equivalent JSON numbers preserve commits

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::repeating_integral_json_keeps_original_commits", "mutation::update::field_kinds::register_native::integral_json_satisfies_the_precondition"]

Repeating an equivalent JSON number on a mutable field creates no commit and satisfies an unchanged-value precondition.

# `defra.crdt.lww_projection.immutable_zero`: Immutable registers reject a change of zero sign

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::immutable_registers_reject_zero_sign_changes"]

Changing the sign of zero in an immutable float or JSON value, including a JSON array of floats, fails with `immutable field '<field>' cannot be changed`. Only scalar fields accept `@immutable`, so a typed float array cannot carry the directive.

# `defra.crdt.lww_projection.mutable_zero`: Mutable registers store the new zero sign

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::mutable_registers_store_zero_sign_changes", "mutation::update::field_kinds::register_native::opposite_zero_sign_is_stale"]

Changing the sign of zero in a mutable float, float array or JSON value writes the new sign and invalidates an old-value precondition.

# `defra.crdt.lww_projection.offset`: DateTime arrays keep replacement offsets

- **Parents:** ["defra.crdt.lww_projection"]
- **Scenarios:** ["mutation::update::field_kinds::register_values::datetime_arrays_keep_replacement_offsets", "mutation::update::field_kinds::register_native::whole_document_save_retains_new_offsets"]

Replacing a `[DateTime!]` or `[DateTime]` element with the same instant at a different offset stores the new offset, including on a whole-document save.

Scope: `whole_document_put_preserves_only_untouched_legacy_registers` seeds a legacy document directly and checks that saving an unrelated field preserves untouched register bytes and priorities.

# `defra.crdt.edit_after_restart`: Text and JSON edits survive a restart and can continue

- **Parents:** ["defra"]
- **Scenarios:** ["mutation::update::crdt::restart::text_and_json_remain_editable_after_restart"]

After a node restarts, the same document keeps its edited text and JSON.
Deleting part of that text and changing a different JSON member preserves
the remaining text and the first member’s value, even after another restart.

# `defra.crdt.text_convergence`: Concurrent text edits converge with both kept

- **Parents:** ["defra"]
- **Scenarios:** ["net::simple::replicator::crdt::text::peers_editing_one_text_apart_converge_with_both_edits"]

Two peers holding `"hello world"` in a `@crdt(type: text)` field edit it apart, one to `"hello brave world"` and one to `"hello world!"`. Once they replicate to each other, both read `"hello brave world!"`.

# `defra.crdt.text_replay_bounds`: Text replay uses only representable character counts

- **Parents:** ["defra"]
- **Scope:** "The Testo convergence scenario covers ordinary edits, not these bounds. Ordinary clients generate counts from real text, and production critical bases come from checked versions. Focused crate tests check these representation guards directly, without replaying over-limit history through the network."

A Text block records the number of characters, not bytes, in the version its edits leave; a null write counts as zero. When a merge produces the incoming block's own version, the recorded count must match. At that check, refuse a count above the signed 64-bit maximum (`i64::MAX`) with the version error `a block of field value contradicts its own version: <count> characters cannot fit in a text value`.

Decoding edits for either concurrent merge or historical replay does not validate their unused recorded counts. A previously merged block does not become unreadable just because its recorded count is outside the range. If a critical block's count does not fit the host's unsigned size (`usize`) or signed span width (`isize`), replay the full field history instead of using that count as a span. A successful shortcut yields the same text as full replay.

# `defra.crdt.text_upsert`: An upsert edits an existing text

- **Parents:** ["defra"]
- **Scenarios:** ["mutation::upsert::text::an_upsert_edits_an_existing_text"]

An upsert on a `@crdt(type: text)` field that finds no document adds it with the `add` body (`"hello"`); once the document exists, each upsert sets the body to its `update` value, as an update does: `"hello world"`, then `"help world!"`.

# `defra.net.sync.lens_is_kept`: A lens P2P sync fetches is kept like a local one

- **Parents:** ["go.net.sync.collection_version_view"]
- **Scenarios:** ["net::sync::collection_version::view_over_synced_lens::a_view_names_a_lens_p2p_sync_fetched_before_and_after_a_restart"]

When `SyncCollectionVersions` fetches a view version whose query source names a lens, the receiving node commits that lens's config as if it had added the lens itself, then registers it. A view on the receiving node can then name the lens with `AddView(transform_cid)`, before and after the node restarts; it never fails with `lens CID not found`.

# `defra.net.sync.view_storage`: A synced view is stored as the receiving node stores it

- **Parents:** ["go.net.sync.collection_version_view"]
- **Scenarios:** ["net::sync::collection_version::view_materialization::a_views_first_synced_version_is_on_demand", "net::sync::collection_version::view_materialization::a_synced_patched_view_keeps_the_active_versions_storage"]

A collection definition block carries a view's query, not how its origin node stores the view. Every view version received over P2P, a patch included, arrives inactive, with this node's own settings (`defra.view.settings.local`): those of the version active here, or, for a view's first version, `ViewStorage` `OnDemand`, so activating it runs its queries live and stores nothing. Patching it to `Dagless` or `Materialized` stores it. Activating a stored version builds its output from the sources this node holds, and a node that lacks any of their collections takes the output of a `Materialized` one from its peers (`defra.view.sync.view_only`). As in Go, a view's first received version is not materialized, and refreshing it is a no-op until a local patch stores it.

# `defra.net.migrated_counter_merge`: An old-version counter update merges through a lens once

- **Parents:** ["defra"]
- **Scenarios:** ["issues::t_2916::an_old_version_counter_update_merges_through_a_lens_once", "issues::t_2916::an_old_version_counter_update_merges_through_a_forward_only_lens", "issues::t_2916::an_old_version_counter_update_adds_to_a_counter_a_forward_only_lens_wrote", "issues::t_2916::an_old_version_counter_update_keeps_the_fields_the_lens_wrote", "issues::t_2916::an_old_version_counter_update_lands_on_a_document_stored_at_the_source_version"]

When a peer still at a collection's source version increments a counter and the receiving node has migrated that counter with a lens, the receiving node applies the increment to the source-version projection, then migrates the result once. Later increments from the peer remain visible. With an increment-by-one lens, a source value of one reads as two after migration and three and four after the peer's next two increments; the peer reads two and three.

A lens with no `inverse` export cannot give the source-version projection back. The receiving node then adds the increment to the migrated counter as it is, and the block still merges: with a lens that only copies `name` to `note`, the counter reads one, two and three; with a lens that adds one and then copies, it reads two, three and four.

That answer is exact only for a forward-only lens that leaves the counter alone or shifts it by a constant. A forward-only lens that sets or scales the counter, such as a `set_default` on it or a doubling lens, reads `T(source) + 1` on a node storing the active version and `T(source + 1)` on a node still storing the source version, so the two disagree; such a lens needs an `inverse` export for every node to read the same counter.

The increment changes the counter alone. A field the lens wrote, such as a default `note`, reads the same before and after each increment.

A receiving node that still stores the document at the source version, as it does while the collection has no index, has nothing to translate: it adds the increment to the stored value, and each read migrates the whole document, the counter and the fields the lens writes alike.

# `defra.net.sync.collection_version_field_kind`: A synced patch keeps an unnumbered self-reference's shape

- **Parents:** ["go.net.sync"]
- **Scenarios:** ["net::sync::collection_version::field_mutation::a_synced_patch_keeps_an_unnumbered_self_references_shape"]

When a synced patch numbers a field the previous version held with no ID — a primary self-reference whose shape no definition block states — the receiving node merges the patch's block onto the same-name unnumbered field, keeping the field's kind, CRDT type, relation name and primary flag; the patched version's field is the source's.

# `defra.net.sync.migration_transform_is_kept`: A synced migration transform stays attached

- **Parents:** ["go.net.sync"]
- **Scenarios:** ["net::sync::collection_version::migration_transform::a_synced_migration_transform_stays_attached_to_its_definition"]

A migration transform registered on one node stays attached to the definition a second node syncs, so a document at the source version read through that synced definition has the destination version's transformed fields.

# `defra.net.sync.branchable_definition`: A synced definition keeps `@branchable`

- **Parents:** ["go.net.sync.collection_version"]
- **Scenarios:** ["net::sync::collection_version::branchable_definition::a_peer_that_only_syncs_a_branchable_definition_holds_it_branchable"]

A node that declares no SDL for a `@branchable` collection learns it from the definition block alone (`SyncCollectionVersions`), and holds it branchable once the version is activated: its collection description reads `IsBranchable: true`, and the definition block it received carries the flag whether or not the schema has a governance root. Holding it so lets the node sync that collection's history: `SyncBranchableCollection` succeeds and its collection-level `_commits` list the source's blocks, not blocks of its own.

A definition block records the flag in its identity, so a `@branchable` schema's collection and version IDs differ from those of the same schema without the directive, and from the IDs this node gave that schema before it recorded the flag. Go's definition block carries no such entry at all, so its collection IDs for a `@branchable` schema differ from these; this node records the flag because a peer holding only the block cannot otherwise tell a branchable collection from a flat one.

# `defra.net.sync.exact_fetch`: A DAG fetch is sent only what the receiver lacks

- **Parents:** ["defra"]
- **Scope:** "The provider-rotation shed path and the 10,000-block reply cap are covered by crate tests in `crates/database/p2p/tests/unit/dag_fetch_haves.rs`: `a_busy_first_provider_leaves_the_root_named_for_the_alternate`, `a_partial_rooted_response_moves_later_requests_to_the_frontier`, `a_doc_sync_fetch_past_the_reply_cap_advances_to_the_frontier`, and `a_deferred_root_named_window_leaves_the_flag_clear`. Testo cannot force overlapping CAR serves to shed a request deterministically (whether a serve waits depends on request overlap), and the reply cap needs a history of over 4,000 updates (over 10,000 blocks) whose merge through a testo scenario is impractical; the crate tests drive the production fetch path directly on such a DAG."

A node fetching a document's DAG from a defradb.rs peer names the composite heads it holds, and a few of their ancestors. The peer leaves out every block those heads reach, so the fetch carries the blocks the node is missing and not the history both already hold. A Go peer, or an older defradb.rs one, keeps today's messages and today's answers.

# `defra.net.sync.exact_fetch.steady_state`: A new head over held history is served alone

- **Parents:** ["defra.net.sync.exact_fetch"]
- **Scenarios:** ["net::sync::exact_fetch::each_new_head_over_held_history_is_served_alone"]

After each of 30 updates, the node that holds the document's history and is told of the new head is served at most the update's own blocks: a composite and its field blocks, three at most. The provider's `car_served_cids` stays at or below three per update, and the receiver's `car_received_already_held` stays at zero: it counts the blocks a response re-sends that the receiver holds, other than the head the fetch asked for by name.

# `defra.net.sync.exact_fetch.concurrent_branch`: A deep concurrent branch is served without shared history

- **Parents:** ["defra.net.sync.exact_fetch"]
- **Scenarios:** ["net::sync::exact_fetch::a_deep_concurrent_branch_is_served_without_shared_history"]

Two nodes share 20 updates of a document, then lose touch. One makes 40 more updates and the other one of its own. Back in touch, the first node's next update reaches the second, which converges on it while being served the 41 missing updates and none of the 21 shared ones: `car_served_cids` grows by at most three per missing update, and the receiver is sent no block it holds besides the head it asked for (`car_received_already_held` zero on both nodes). The other way, the first node fetching the second node's update is served that update alone (three blocks at most), though none of its own recent heads are on the second node: it names the fetched head's parents, which it holds.

# `defra.net.sync.exact_fetch.empty_receiver`: A receiver holding nothing gets the whole document

- **Parents:** ["defra.net.sync.exact_fetch"]
- **Scenarios:** ["net::sync::exact_fetch::a_receiver_holding_nothing_still_gets_the_whole_document"]

A node that holds none of a document with 31 updates, told of its next head, fetches the whole DAG and converges on it. It is sent no block it holds besides the head it asked for (`car_received_already_held` zero), however many of the writer's heads gossip delivered before the fetch.

# `defra.net.sync.exact_fetch.burst`: A burst of heads for one document is fetched without overlap

- **Parents:** ["defra.net.sync.exact_fetch"]
- **Scenarios:** ["net::sync::exact_fetch::a_burst_of_heads_for_one_document_is_fetched_without_overlap"]

A node holding none of a document with 31 updates hears of five new heads of it back to back, while its first fetch is still bringing the history. It fetches them one at a time, each fetch naming the heads the fetch before it completed, and names blocks it holds without their history as present, so it is sent no block it already holds (`car_received_already_held` zero).

# `defra.net.sync.documents_complete`: A document sync returns once every asked document merged

- **Parents:** ["go.net.sync.documents"]
- **Scenarios:** ["net::sync::documents_complete::a_document_sync_returns_once_every_asked_document_merged", "net::sync::documents_complete::a_partial_document_sync_reports_the_missing_ids", "net::sync::documents_complete::a_rate_limited_sync_reports_the_requested_document_missing"]

`SyncDocuments` on a node, asking one peer over pinc for six documents the node lacks, returns only after all six have merged: a query on the node right after the call returns all six. A merge reported more than once does not stand in for another document, and once every asked document has merged the call does not wait for more reports. A composite terminally refused without being applied is not reported as merged, so it cannot complete the sync early.

The wait is per document, not per head. Go's `SyncDocuments` merges every head every peer advertises before it returns. This sync can return after the first head of each requested document merges. At timeout, `DocSyncOutcome::missing` lists each requested ID without a merge report once, in request order, including when a peer refused the request. Reports queued when the subscription closes count. If the subscription dropped reports and any requested ID remains unconfirmed, the sync fails with `merge reports dropped while syncing documents` rather than guessing which IDs are missing. The HTTP, CLI and C APIs keep their existing reply shapes.

# `defra.net.sync.documents_remerge_collection`: A DocSync re-merge names the stable collection

- **Parents:** ["defra.net.sync.documents_complete"]
- **Scenarios:** ["net::sync::remerge_collection::schema_patch_remerge_with_complete_dags", "net::sync::remerge_collection::schema_patch_remerge_with_incomplete_dags"]

When a DocSync reply names a head the node already holds but has not merged, the re-merge carries the stable collection ID, not the schema version ID stored in the block. Heads produced before and after a schema patch of the same collection both re-merge under that one stable ID, while a head of another collection keeps its own ID. This holds whether the DAG is complete locally or missing blocks must first be fetched. A version-lookup storage error holds back that head, which is retried rather than dropped, and does not prevent fetching unrelated heads or requesting the next page. Empty versions and placeholder definitions do not supply a stable identity; a cached real definition needs no storage lookup.

# `defra.net.sync.documents_already_held`: A document already held does not hold up a sync

- **Parents:** ["defra.net.sync.documents_complete"]
- **Scenarios:** ["net::sync::documents_complete::a_document_already_held_does_not_hold_up_the_sync"]

A sync that asks one peer over pinc for six documents, one of which the node already holds and has merged at the head the peer advertises, returns as soon as the other five merge, well before the sync's 3 second idle timeout: a peer's answer whose every head of a document is already merged on the node and belongs to that document counts as that document merged. A head paired with another document's ID does not count, so a peer cannot complete one document with another's head. Go answers the held case at once too, since its merge of a head it holds returns right away.

# `defra.net.sync.branchable_answered`: A branchable collection sync succeeds only when a peer answered

- **Parents:** ["go.net.sync.branchable_copy"]

`SyncBranchableCollection` asks every connected peer for its heads of the collection and waits for each request to end. It returns `Ok` when at least one peer answered with its heads, none included. When some peer sent heads it then waits for the merges they start, as before, but only while they keep completing: the wait ends 3 seconds after the last matching merge completed (or after it began, if none has), and after 30 seconds in all, so the sync can return while a merge it started is still running and a read right after it can miss that merge's documents. A peer that answers with an error instead of its heads (a rate-limited request, for one) has not answered the sync. When no peer answered the sync fails with the first of these that applies: no peer is connected, `timeout while syncing branchable collection: no peer is connected`; the request could not be sent to any connected peer, `timeout while syncing branchable collection: the request could not be sent to any of the 2 connected peers`; some peer that answered refused, `branchable collection sync refused by every peer that answered: rate limited: too many requests, retry later`, naming the first refusal's reason; otherwise `timeout while syncing branchable collection: no peer answered (1 did not reply, 1 could not be asked)`. When the sync succeeds while some peer refused, did not reply or could not be asked, the node logs how many peers answered each way at info.

Go returns `timeout while syncing branchable collection` when no peer is connected and when its wait ends before any peer sent heads, and a peer's error as it is; the texts here start with Go's and name the case. Go's sync also succeeds once every peer answered, with heads or without. Where one peer answered with no heads and another never answered, Go waits out its deadline and then fails, while this sync succeeds.

# `defra.net.sync.branchable_answered.no_peer`: A branchable sync with no connected peer fails

- **Parents:** ["defra.net.sync.branchable_answered"]
- **Scenarios:** ["net::sync::branchable_answered::a_branchable_sync_with_no_connected_peer_fails"]

A node with no connected peer that syncs an `@branchable` collection fails with `timeout while syncing branchable collection: no peer is connected`.

# `defra.net.sync.branchable_answered.up_to_date`: A peer that answers with nothing new completes the sync

- **Parents:** ["defra.net.sync.branchable_answered"]
- **Scenarios:** ["net::sync::branchable_answered::a_branchable_sync_a_peer_answered_with_nothing_new_succeeds"]

A node that synced a peer's one document syncs the collection again: the peer answers with the head the node already holds, the sync returns `Ok`, and a query returns the one document.

# `defra.net.sync.branchable_answered.no_heads`: A peer that answers with no heads completes the sync

- **Parents:** ["defra.net.sync.branchable_answered"]
- **Scenarios:** ["net::sync::branchable_answered::a_branchable_sync_a_peer_answered_with_no_heads_succeeds"]

A node whose only connected peer holds the collection but no document of it syncs the collection: the peer answers with an empty list of heads, the sync returns `Ok`, and a query returns no document.

# `defra.net.sync.branchable_answered.not_sent`: A sync whose request reached no peer says so

- **Parents:** ["defra.net.sync.branchable_answered"]
- **Scenarios:** ["pinc::branchable_sync::tests::a_sync_no_request_reached_says_none_was_sent"]

When the request could not be sent to any of the connected peers (2 here), the sync fails with `timeout while syncing branchable collection: the request could not be sent to any of the 2 connected peers`. In-process nodes cannot be made to fail every send to a connected peer, so the decision is checked on the answers the sync gathered.

# `defra.net.sync.branchable_answered.no_reply`: A sync no peer answered counts who did not

- **Parents:** ["defra.net.sync.branchable_answered"]
- **Scenarios:** ["pinc::branchable_sync::tests::a_sync_no_peer_answered_counts_who_did_not"]

When no connected peer answered, one taking the request and never replying and one that could not be asked, the sync fails with `timeout while syncing branchable collection: no peer answered (1 did not reply, 1 could not be asked)`. A connected peer that never answers cannot be made in in-process testo, so the decision is checked on the answers the sync gathered.

# `defra.net.sync.branchable_answered.refused`: A sync every answering peer refused fails

- **Parents:** ["defra.net.sync.branchable_answered"]
- **Scenarios:** ["net::sync::branchable_answered::a_branchable_sync_every_peer_refused_fails"]

A node whose only connected peer admits no request (its rate bucket is empty and does not refill) syncs an `@branchable` collection; the peer answers with its rate-limit error and the sync fails with `branchable collection sync refused by every peer that answered: rate limited: too many requests, retry later`.

# `defra.net.replicator.collection_scope`: The receiving node scopes the ordinary replicator exception by collection

- **Parents:** ["go.net.replicator.push"]
- **Scenarios:** ["net::simple::replicator::collection_scope::a_registered_sender_delivers_a_protected_document_after_a_schema_patch", "p2p::sync::coordinator::access_tests::two_stream_registration_applies_only_to_the_registered_collection"]

For a new root received over a two-stream push, the receiver checks whether the sender is a registered replicator for the named collection. When the block's schema version is active in the receiver's cache, the receiver resolves the stable collection ID from that version. With document ACP and strict replicated-document access (remote DAC), the ordinary replicator exception for composite and encrypted-link checks on a policy collection requires a registered scope matching the resolved collection. A missing or different scope does not confer the exception; ordinary access checks still apply. A new schema version does not change the stable collection ID. The rules for separate explicit replay authorization do not change.

The public scenario covers delivery within the same registered scope after a schema patch. `two_stream_registration_applies_only_to_the_registered_collection` checks the receiving node's registration on a new push. The supplemental merge predicate test `a_grant_does_not_cross_collections` checks matching, different, and absent scopes directly. The P2P tests for blank reply and collection-ID recovery check metadata propagation, not the access decision.

# `defra.net.replicator.list_shape`: Replicator list response shape

- **Parents:** ["defra.net"]
- **Scenarios:** ["net::simple::replicator::list_shape::a_replicator_list_reports_go_shape"]

Listing replicators returns each entry as `{ID, Addresses, CollectionIDs, Status, LastStatusChange}`, with `Addresses` as an array and `Status` as Go's numeric status.
Adding a new replicator records the current time as `LastStatusChange`; updating its collections retains its existing status and timestamp.

# `defra.net.replicator.remove_add_race`: Concurrent replicator changes agree with the stored record

- **Parents:** ["defra.net"]

For one peer, concurrent adds and removals settle on one state: the live replicator and the record restored after a restart name the same collections, whichever order their live updates ran in. A later change is never undone by an earlier one, and a delayed change cannot restore a peer it no longer replicates to. Each behaviour below is its own leaf, with the tests that check it.

# `defra.net.replicator.remove_add_race.add_after_removal`: An add that commits after a removal stays

- **Parents:** ["defra.net.replicator.remove_add_race"]
- **Scenarios:** ["net::simple::replicator::remove_race::an_add_committed_after_a_removal_stays_live_and_stored"]

An add that commits after a removal keeps its collections, live and stored, even when the removal's live update runs last.

# `defra.net.replicator.remove_add_race.removal_after_add`: A removal that commits after an add wins

- **Parents:** ["defra.net.replicator.remove_add_race"]
- **Scenarios:** ["net::simple::replicator::remove_race::a_removal_committed_after_an_add_leaves_no_replicator", "net::simple::replicator::remove_race::a_partial_removal_preserves_the_other_collections_of_a_pending_add"]

A removal that commits after an add removes its requested collections and their paired chunk collections while preserving the peer's other collections, even when the add's live update runs last. Removing the last collection removes the peer everywhere.

# `defra.net.replicator.remove_add_race.abandoned_caller`: A committed removal applies live without its caller

- **Parents:** ["defra.net.replicator.remove_add_race"]
- **Scenarios:** ["net::simple::replicator::remove_race::a_removal_whose_caller_stops_waiting_still_applies_live", "pinc_peer::a_removal_applies_live_after_its_caller_stops_waiting"]
- **Scope:** "In-process: the scenario drops the embedded node's adapter call directly between its durable write and its live apply"

A removal whose caller stops waiting once its durable write committed still applies live and publishes its successful `ReplicatorCompleted` event exactly once: the live replicator then names the same collections as the record restored after a restart.

# `defra.net.replicator.remove_add_race.deny`: A deny during a removal leaves no replicator

- **Parents:** ["defra.net.replicator.remove_add_race"]
- **Scenarios:** ["net::simple::replicator::remove_race::a_deny_during_a_partial_removal_leaves_no_replicator", "pinc_peer::deny_removes_a_replicator_after_an_unreadable_stored_row", "pinc_peer::a_full_removal_unsubscribes_an_unreadable_stored_row"]
- **Scope:** "In-process: denying a stream peer is an embedder operation with no HTTP or CLI surface. The unreadable stored row is a `defra-p2p-adapter` crate test: no client can write a replicator row that does not decode"

Denying a peer while a removal of another of its collections waits removes it from both the live and the restored state, and a delayed older change cannot restore it. A stored row that cannot be read no longer keeps the live entry alive through the deny, and a deny or a full removal of that peer still unsubscribes the collections its live replicator named.

# `defra.net.replicator.remove_add_race.stale_cleanup`: A stale removal still cleans up its subscriptions

- **Parents:** ["defra.net.replicator.remove_add_race"]
- **Scenarios:** ["net::simple::replicator::remove_race::a_stale_partial_removal_still_cleans_up_its_orphaned_subscription", "net::simple::replicator::remove_race::a_stale_full_removal_still_cleans_up_its_orphaned_subscriptions", "net::simple::replicator::remove_race::a_full_removal_cleans_up_the_live_collections_a_pending_add_replaced"]

A removal that commits before a newer one, and applies after it, still unsubscribes the collections its own durable transaction removed: for a partial removal the collections it requested, for a full removal every collection that transaction deleted. A removal that displaces the live replicator also unsubscribes every collection that record named, so a full removal that deleted the row of an add not yet applied, which names only the add's collections, leaves none of the replaced collections subscribed. A collection a newer change has registered again keeps the subscription it had, and loses it again when that replicator is removed before the cleanup finishes; one that was not subscribed stays unsubscribed.

# `defra.net.replicator.remove_add_race.chunk_pairing`: A removal leaves no unfiltered chunk collection

- **Parents:** ["defra.net.replicator.remove_add_race"]
- **Scenarios:** ["net::simple::replicator::remove_race::removing_a_parent_removes_its_chunk_collections", "pinc_peer::remove_replicator_pairs_an_old_chunk_record_before_live_apply"]
- **Scope:** "The live scenario removes a parent and its generated chunk collections. Only the crate test can install a legacy stored record without chunk pairs or an unresolvable chunk mapping; public clients cannot write those records"

Removing a parent removes its paired `@chunk` collections, and a record written before chunk pairs existed is paired again before its removal is applied, so a chunk of a parent the peer no longer replicates cannot reach it. When the chunk collections of a parent cannot be resolved, the removal fails before it commits rather than leave them unfiltered.

# `defra.net.replicator.remove_add_race.capabilities`: Replay capabilities follow the surviving collections

- **Parents:** ["defra.net.replicator.remove_add_race"]
- **Scenarios:** ["net::simple::replicator::remove_race_capability::an_encrypted_push_keeps_its_capability_after_a_partial_removal"]
- **Scope:** "Rust HTTP supplies the signed replay capabilities; the native and CLI clients have no option for them, and Go does not speak pinc"

A removal clears the replay capabilities of the collections it removed and keeps those of the collections it retained, whichever of the two live updates runs last. When an add of `Users` and `Notes` waits after committing and a partial removal leaves only `Notes`, the add's later live apply keeps the creator's signed capability for `Notes`. An encrypted `Notes` document written afterward reaches the receiving node, which can fetch its encryption key on the creator's delegated authority even though that node has no read grant of its own. The retained capability is observed through this delivery, not through a cache-inspection endpoint.

# `defra.net.push.replay_overlap_ack`: A write overlapping initial replay is acknowledged promptly

- **Parents:** ["defra.net"]
- **Scenarios:** ["db::merge::push_docs_replay::a_live_write_overlapping_initial_replay_is_not_deferred_after_ack", "net::replay_overlap::a_live_write_to_an_unreplayed_document_is_delivered_before_retry"]

When a replicator is added for a collection that already has documents and a new write to one of those documents overlaps the initial history replay, the write is delivered through either the replay or its live push before the default retry interval. Once the live push has acknowledged the current heads, the replay finishing with the older heads leaves no retry marker behind and keeps the replicator active. If the current heads were not delivered, the replay still leaves a durable retry marker under the configured schedule.

# `defra.net.merge.dependency_commit`: Deferred peer changes are retried after their dependency commits

- **Parents:** ["defra.net"]
- **Scenarios:** ["db::merge::merge_handler::dispatch::retry_tests::a_single_retry_discards_uncommitted_wakes", "db::merge::merge_handler::batch::retry_tests::a_batch_retry_discards_uncommitted_wakes", "db::merge::merge_handler::collection::history_control_tests::a_batch_commit_releases_an_immutable_field_waiter", "db::merge::merge_handler::collection::history_control_tests::a_batch_commit_releases_a_waiter_registered_after_its_grant", "db::merge::merge_handler::collection::history_control_tests::a_discarded_batch_keeps_an_immutable_field_waiter_deferred", "db::merge::chunk_embedding_switch::late_old_gen_chunk_waits_for_unmerged_source_cid_and_redrives_after_batch_commit"]

An incoming merge batch that commits makes waiting changes eligible for retry when it satisfies their dependencies, including an immutable field value or a linked source block. This includes a waiter recorded later in the same batch than its dependency. A batch that is discarded leaves a dependent waiting for a dependency it did not commit. Testo's public document sync cannot select one shared merge attempt or exclude resending chunks with the parent, so visibility after sync does not isolate this handoff. The focused DB regressions use a single shared attempt and distinguish a commit-triggered retry from a sweep or a second read of the dependency.

# `defra.net.sync.fetch_slots`: A node's P2P status reports what holds its fetch slots

- **Parents:** ["defra"]

A defradb.rs node's `p2p status` carries `pending_dag_fetch_slots`: the slot `limit` (`--p2p-max-concurrent-dag-fetches`, 4 by default), the number `held`, how many are `scheduled`, `claimed`, `running` and `merging`, and a `roots` list holding, for each held slot, the root CID, the state holding it, and the `peer` whose root it serves. The `peer` is the pushing peer's ID in the same form as `pending_dag_peer_occupancy[].peer`; a slot for a root no caller named a source for carries no `peer`. A Go node has no such status.

# `defra.net.sync.fetch_slots.owner`: A held slot names the peer whose root it serves

- **Parents:** ["defra.net.sync.fetch_slots"]
- **Scenarios:** ["net::sync::fetch_slots::a_held_slot_names_the_peer_whose_root_it_serves"]

A node fetching a document's DAG from the peer that pushed it has, while the fetch runs, `pending_dag_fetch_slots` slots whose `roots[]` entries name that pushing peer as `peer`, and none names any other peer.

# `defra.net.sync.fetch_slots.released`: Fetch slots are free once a fetched DAG merges

- **Parents:** ["defra.net.sync.fetch_slots"]
- **Scenarios:** ["net::sync::fetch_slots::fetch_slots_are_free_once_a_fetched_dag_merges"]

A node holding none of a document with 11 updates, told of its next head, fetches the whole DAG from its peer (the peer's `car_served_cids` is at least one) and converges on it. Its `pending_dag_fetch_slots.limit` is then 4, and `pending_dag_fetch_slots.held` comes back to zero.

# `defra.net.sync.quarantine`: Retained P2P merge rejection evidence

- **Parents:** ["defra.net"]

# `defra.net.sync.quarantine.status`: Rejected roots move from live work to quarantine

- **Parents:** ["defra.net.sync.quarantine"]
- **Scenarios:** ["quarantine::a_quarantined_root_still_uses_its_peers_share", "p2p::sync::coordinator::access_tests::sync_status_surfaces_quarantine_counters", "p2p::sync::pending_store::tests::quarantined_root_is_absent_from_live_load_all", "p2p::sync::manager::process::pending_dag::tests::quarantine_pending_dag_moves_live_record_and_clears_in_memory_entry", "p2p::sync::manager::process::pending_dag::tests::quarantine_pending_dag_dedupes_gauge_on_repeat_rejection", "p2p::sync::manager::process::pending_dag::tests::quarantine_pending_dag_synthesizes_record_when_no_durable_record_exists", "p2p::sync::manager::process::pending_dag::tests::dropping_undecodable_evidence_preserves_other_root_count", "p2p::sync::replication::tests::test_rejected_merge_quarantines_and_leaves_block_unmerged", "p2p::sync::replication::tests::terminal_merge_error_quarantines_and_releases_pending_slot", "p2p::sync::replication::tests::batched_terminal_merge_error_quarantines_and_releases_pending_slot", "p2p::sync::replication::tests::continuation_tests::rejected_continuation_releases_slot_and_quarantines_without_marking", "p2p::sync::replication::tests::peer_details_follows_a_pending_root_into_quarantine"]

When a merge is rejected for good, the root stops counting as live work in `p2p status`. `quarantined_pending_dags` counts distinct roots with retained evidence, not the number of rejections.

# `defra.net.sync.quarantine.admission`: Quarantine keeps the root's admission

- **Parents:** ["defra.net.sync.quarantine"]
- **Scenarios:** ["quarantine::a_quarantined_root_still_uses_its_peers_share", "quarantine::retained_evidence_returns_the_capacity_reply", "p2p::sync::pending_store::tests::quarantine_moves_the_root_and_counts_it_once", "p2p::sync::pending_store::tests::quarantine_removal_returns_capacity_once", "p2p::sync::pending_store::tests::repeat_quarantine_of_unreadable_paid_evidence_returns_capacity", "p2p::sync::pending_store::tests::repeat_quarantine_preserves_durable_slot"]

Retaining evidence for a pushed root admitted for recovery keeps its slot and one place in the pushing peer's share, even after repeated rejection. If that is the peer's last place, a push of another root needing recovery is refused with `at capacity: receiver is saturated, back off`, even with no live pending roots. Removing the last claim returns the admission once.

# `defra.net.sync.quarantine.bounds`: Limits on retained evidence

- **Parents:** ["defra.net.sync.quarantine"]

# `defra.net.sync.quarantine.bounds.count`: Quarantine holds at most 1,024 records

- **Parents:** ["defra.net.sync.quarantine.bounds"]
- **Scenarios:** ["quarantine::installation_keeps_the_newest_evidence_within_both_bounds", "quarantine::writes_evict_oldest_eligible_evidence_and_protect_replacements", "p2p::sync::pending_store::tests::quarantine_is_bounded_and_drops_the_oldest", "p2p::sync::pending_store::tests::legacy_eviction_keeps_newest_by_stamp_then_key", "p2p::sync::manager::process::pending_dag::tests::install_bounds_legacy_quarantine"]

The receiver retains at most 1,024 quarantine records after a write, startup or resync, even when more would fit in the byte budget.

# `defra.net.sync.quarantine.bounds.bytes`: Stored keys and values share a 4 MiB budget

- **Parents:** ["defra.net.sync.quarantine.bounds"]
- **Scenarios:** ["quarantine::installation_keeps_the_newest_evidence_within_both_bounds", "quarantine::writes_evict_oldest_eligible_evidence_and_protect_replacements", "quarantine::incoming_key_decides_eviction_at_the_byte_limit", "quarantine::stamping_a_slot_decides_eviction_at_the_byte_limit", "p2p::sync::pending_store::tests::quarantine_is_bounded_and_drops_the_oldest", "p2p::sync::pending_store::tests::incoming_key_counts_toward_the_write_budget", "p2p::sync::pending_store::tests::a_replacement_evicts_another_record_not_itself", "p2p::sync::pending_store::tests::slot_stamp_preserves_quarantine_byte_budget", "p2p::sync::manager::process::pending_dag::tests::install_trims_fresh_quarantine_by_bytes_alone"]

The stored keys and values of all retained evidence together occupy at most 4 MiB after a write, startup or resync. A write counts the incoming key as well as the value, including any space needed to record a slot. An exact fit needs no eviction for space.

# `defra.net.sync.quarantine.bounds.eviction`: The oldest eligible evidence goes first

- **Parents:** ["defra.net.sync.quarantine.bounds"]
- **Scenarios:** ["quarantine::installation_keeps_the_newest_evidence_within_both_bounds", "quarantine::writes_evict_oldest_eligible_evidence_and_protect_replacements", "quarantine::writes_evict_unreadable_evidence_before_epoch_evidence", "p2p::sync::pending_store::tests::eviction_drops_unreadable_evidence_before_epoch_evidence", "p2p::sync::pending_store::tests::quarantine_is_bounded_and_drops_the_oldest", "p2p::sync::pending_store::tests::legacy_eviction_keeps_newest_by_stamp_then_key", "p2p::sync::pending_store::tests::parent_stamp_eviction_preserves_child_capacity", "p2p::sync::manager::process::pending_dag::tests::resync_does_not_restore_evicted_quarantine_leftover", "p2p::sync::manager::process::pending_dag::tests::install_bounds_legacy_quarantine", "p2p::sync::manager::process::pending_dag::tests::install_trims_fresh_quarantine_by_bytes_alone"]

When either limit is exceeded, the receiver discards eligible evidence oldest first until the remainder fits. Evidence with an unreadable timestamp goes before any readable timestamp, including zero. For equal quarantine times the lower stored key goes first.

# `defra.net.sync.quarantine.bounds.replacement`: A replacement cannot evict itself

- **Parents:** ["defra.net.sync.quarantine.bounds"]
- **Scenarios:** ["quarantine::writes_evict_oldest_eligible_evidence_and_protect_replacements", "p2p::sync::pending_store::tests::a_replacement_evicts_another_record_not_itself", "p2p::sync::pending_store::tests::legacy_eviction_keeps_newest_by_stamp_then_key"]

When replacing evidence that fits by itself, the receiver excludes that root from eviction, even if it is the oldest.

# `defra.net.sync.quarantine.bounds.oversized`: Oversized writes spare other evidence

- **Parents:** ["defra.net.sync.quarantine.bounds"]
- **Scenarios:** ["quarantine::oversized_rejection_preserves_other_evidence", "quarantine::oversized_repush_keeps_the_retained_evidence_charge", "p2p::sync::pending_store::tests::oversized_legacy_stamp_preserves_other_evidence"]

If a record's key and value cannot fit by themselves, even after just adding a slot to existing evidence, the receiver discards the oversized record. Other roots keep their evidence and admissions. The affected root keeps its admission only while a live record or retained evidence still claims it.

# `defra.net.sync.quarantine.bounds.legacy`: Stored oversized evidence is excluded before pruning

- **Parents:** ["defra.net.sync.quarantine.bounds"]
- **Scenarios:** ["quarantine::installation_discards_oversized_legacy_evidence_between_eligible_rows", "p2p::sync::pending_store::tests::retention_discards_oversized_middle_row_without_evicting_valid_evidence", "p2p::sync::manager::process::pending_dag::tests::install_bounds_raw_quarantine_bytes"]

On startup and resync the receiver discards any stored record that exceeds the byte budget by itself before counting or sizing the remaining records. Evidence that fits together survives regardless of where the oversized record falls in age order.

# `defra.net.sync.quarantine.expiry`: Outdated evidence is removed on start and resync

- **Parents:** ["defra.net.sync.quarantine"]
- **Scenarios:** ["quarantine::expiry_preserves_recent_evidence_and_returns_the_expired_admission", "quarantine::steady_state_resync_expires_evidence_aged_after_installation", "p2p::sync::pending_store::tests::expired_quarantine_returns_capacity", "p2p::sync::pending_store::tests::a_zero_cutoff_keeps_epoch_evidence_but_not_an_unreadable_time", "p2p::sync::pending_store::tests::expiry_preserves_unreadable_live_capacity", "p2p::sync::pending_store::tests::slotless_repush_returns_its_slot_after_evidence_expires", "p2p::sync::pending_store::tests::legacy_slotless_evidence_keeps_live_slot_until_expiry", "p2p::sync::pending_store::tests::expiry_preserves_admitted_repush", "p2p::sync::pending_store::tests::retention_keeps_same_second_refresh", "p2p::sync::pending_store::tests::rewrites::retention_keeps_identical_rewrites", "p2p::sync::pending_store::tests::repush_survives_unreadable_evidence_expiry", "p2p::sync::pending_store::tests::unreadable_paid_evidence_returns_its_original_capacity", "p2p::sync::manager::process::pending_dag::tests::resync_expires_quarantined_leftover_without_redriving"]

At startup and during resync the receiver discards evidence older than seven days or with an unreadable quarantine time. A retention pass cannot remove evidence refreshed after it selected the old record, even if the same rejection recurs in the same second. Expiry returns the admission only if the expired evidence was the root's last claim.

# `defra.net.sync.quarantine.repush`: Re-pushing a quarantined root

- **Parents:** ["defra.net.sync.quarantine"]

# `defra.net.sync.quarantine.repush.admission`: A re-push requires a paid admission

- **Parents:** ["defra.net.sync.quarantine.repush"]
- **Scenarios:** ["quarantine::a_repush_holds_its_admission_until_both_claims_are_removed", "quarantine::gossip_drops_an_unpaid_repush_without_covering_the_root", "quarantine::an_unpaid_slot_cannot_admit_a_repush", "quarantine::an_unpaid_slot_returns_the_capacity_reply_on_repush", "quarantine::a_live_child_needs_a_fresh_charge_for_an_unpaid_parent", "p2p::sync::pending_store::tests::an_unpaid_parent_requires_fresh_capacity_for_its_child", "p2p::sync::pending_store::tests::quarantine_repush_reuses_its_charge", "p2p::sync::pending_store::tests::slotless_leftover_repush_requires_capacity", "p2p::sync::pending_store::tests::evidence_with_a_slot_but_no_payer_cannot_admit_a_repush", "p2p::sync::pending_store::tests::a_slotless_parent_cannot_pay_for_its_child", "p2p::sync::pending_store::tests::slotless_leftover_inherits_paid_parent", "p2p::sync::pending_store::tests::unreadable_paid_evidence_returns_its_original_capacity", "p2p::sync::pending_store::tests::gossip::slotless_evidence_cannot_defer_an_unpaid_repush", "p2p::sync::pending_store::tests::gossip::gossip_reuses_a_paid_admission_without_releasing_it", "p2p::sync::pending_store::tests::gossip::a_slotless_repush_mark_cannot_cover_a_root"]

A re-push can reuse the root's paid admission. Otherwise it must acquire a slot and a place in a peer's share, including by inheriting an eligible parent's admission, or receive `at capacity: receiver is saturated, back off`. Neither retained evidence alone nor a gossip deferral paid for only in bytes qualifies as an admitted re-push.
A slot with no readable payer is not a paid admission. The receiver refuses to reuse it rather than registering an uncharged live root.
A live child cannot inherit an unpaid parent's admission. It must acquire fresh capacity. If that fails, the parent remains registered.

# `defra.net.sync.quarantine.repush.recovery`: Resync restores admitted re-pushes

- **Parents:** ["defra.net.sync.quarantine.repush"]
- **Scenarios:** ["quarantine::a_repush_holds_its_admission_until_both_claims_are_removed", "p2p::sync::pending_store::tests::a_sweep_retires_legacy_leftovers", "p2p::sync::manager::process::pending_dag::tests::resync_deletes_live_leftover_of_quarantined_root_without_redriving", "p2p::sync::manager::process::pending_dag::tests::resync_does_not_restore_evicted_quarantine_leftover", "p2p::sync::manager::process::pending_dag::tests::resync_keeps_admitted_repush_of_quarantined_root", "p2p::sync::manager::process::pending_dag::tests::resync_cleanup_preserves_concurrent_repush", "p2p::sync::manager::process::pending_dag::tests::pushlog_repush_of_legacy_leftover_remains_recoverable", "p2p::sync::manager::process::pending_dag::tests::resync_priority_upgrade_does_not_revive_quarantined_root"]

Resync keeps an admitted re-push recoverable, including one admitted while resync is in progress. It does not retry a rejected merge just because an earlier version left a live record beside the evidence.

# `defra.net.sync.quarantine.repush.removal`: The last claim releases the admission

- **Parents:** ["defra.net.sync.quarantine.repush"]
- **Scenarios:** ["quarantine::a_repush_holds_its_admission_until_both_claims_are_removed", "p2p::sync::pending_store::tests::quarantine_repush_reuses_its_charge", "p2p::sync::pending_store::tests::slotless_repush_returns_its_slot_after_evidence_expires", "p2p::sync::pending_store::tests::expiry_preserves_admitted_repush", "p2p::sync::pending_store::tests::repush_survives_unreadable_evidence_expiry", "p2p::sync::pending_store::tests::removing_repush_before_unreadable_evidence_expiry_returns_share_once", "p2p::sync::pending_store::tests::removing_repush_before_undecodable_slotless_evidence_returns_share_once", "p2p::sync::pending_store::tests::unreadable_paid_evidence_returns_its_original_capacity", "p2p::sync::pending_store::tests::parent_stamp_eviction_preserves_child_capacity", "p2p::sync::pending_store::tests::a_noninheriting_supersession_retires_the_parent_row"]

Removing either retained evidence or an acknowledged re-push does not return capacity while the other still holds it. The receiver returns the slot and peer charge exactly once when the last claim is removed.

# `defra.net.sync.quarantine.repush.ownership`: A new recovery provider does not change who paid

- **Parents:** ["defra.net.sync.quarantine.repush"]
- **Scenarios:** ["quarantine::another_provider_reuses_the_paid_slot_without_spending_its_own_share", "quarantine::resync_counts_readable_payers_without_charging_corrupt_rows", "p2p::sync::manager::process::pending_dag::tests::durable_share::a_peer_at_share_can_repush_another_peers_paid_root", "p2p::sync::manager::process::pending_dag::tests::durable_share::a_repush_keeps_the_original_payer_across_a_sweep", "p2p::sync::pending_store::tests::repush_restores_a_missing_evidence_slot_marker", "p2p::sync::pending_store::tests::a_bad_charge_does_not_hide_other_payers_during_a_sweep", "p2p::sync::pending_store::tests::repush_does_not_restore_the_marker_of_an_unused_slot", "p2p::sync::pending_store::tests::repush_refuses_evidence_naming_another_roots_slot"]

The receiver's admission checks and durable store count a re-pushed root against its original payer, even after resync. Another peer can re-push the root and become its recovery provider even at its own durable share. If each peer has one place, the provider can send one fresh root either before or after the re-push. Neither peer can then send another fresh root.
An unreadable charge does not hide other payers during resync and does not count as an anonymous payer.

The store rechecks ownership and capacity during registration. It can restore a missing ownership marker only for a slot the root actually reuses. If the evidence names a slot now owned by another root, registration fails without changing either root's records, slot or peer charge. Local storage fixtures cover these cases because ordinary replication, resync and restart do not create missing or conflicting ownership markers.

# `defra.net.sync.missing_link_walks`: A node's P2P status reports its local DAG walks

- **Parents:** ["defra"]

To learn which blocks of a DAG it still misses, a defradb.rs node walks the blocks it already holds. Its `p2p status` carries `missing_link_walks`: `completed` walks, walks `preempted` because a retry-clock fetch passed its time slice, walks that failed on a local read (`errors`), the blocks looked at summed over walks (`blocks`) and in the longest one (`blocks_max`), the `pages` after which a walk let other work on its core run, and the time spent walking in microseconds, summed (`micros`) and for the longest walk (`micros_max`). A Go node has no such status.

# `defra.net.sync.missing_link_walks.counted`: A fetched DAG's walks are counted

- **Parents:** ["defra.net.sync.missing_link_walks"]
- **Scenarios:** ["net::sync::missing_link_walks::a_fetched_dag_reports_its_missing_link_walks"]

A node holding none of a document with 11 updates, told of its next head, fetches the whole DAG from its peer and converges on it. Its `missing_link_walks.completed`, `missing_link_walks.blocks` and `missing_link_walks.blocks_max` are then at least one, and `missing_link_walks.preempted` and `missing_link_walks.errors` are zero.

# `defra.net.sync.pending_frontier`: Wide document heads catch up through bounded pending windows

- **Parents:** ["defra"]
- **Scenarios:** ["pending_frontier::ordinary_document_heads_refill_their_own_pending_windows"]

A Rust receiver accepts document heads even when their valid DAGs name more absent links than `SyncConfig::max_pending_frontier_per_root`. Each pending root has its own limit. A successful full walk rebuilds the window with the lowest missing CIDs. Between rebuilds, an arrival removes its own CID from the window, keeps the other resident links, and fills free places in discovery order. If some dependencies could not be listed, the receiver remembers to check the stored DAG for them: a correctly identified block outside the window can still enter while the pending-root registry is full. The receiver does not hand off a head to merge until it knows the entire DAG is available.

A shared field can arrive under another document of the same collection, even when a parent arrived during publication of a complete window. At capacity, one 500 ms budget covers checking all candidate roots and rechecking changed windows. An unfinished lookup defers the offer for retry rather than declaring it unrelated.

A local read that cannot establish the missing links leaves recovery unresolved; it does not prove either readiness or that a particular block is absent. The retry fetch can use live provider evidence for an absent link outside the resident window. A clock dispatch returns its source peer's reservation before waiting for the document's local heads, then uses one opening DAG walk for both provider discovery and the first fetch request. This does not limit later walks needed to verify blocks after fetching.

For an older pending record without a source peer, each selective request uses at most 2,048 missing links. After a partial response the receiver checks the stored DAG, keeps the head pending and requests another batch on a later retry. A completed request alone does not prove that the head is ready.

The native scenario fills one and then two root slots using ordinary documents through local stores. It checks admission, refill and merge handoff at both capacities, and checks isolation between the two roots. Storage uncertainty, provider choice and permit timing require deterministic crate-level fixtures; the receiver-pull proof registry names those tests.

# `defra.net.replicator.list`: A replicator with no collections is listed

- **Parents:** ["go.net.replicator"]
- **Scenarios:** ["net::simple::replicator::with_no_collections::a_replicator_with_no_collections_is_listed_after_a_restart"]

`AddReplicator` naming no collections, on a node that has none, succeeds, and `ListReplicators` then returns the target's peer ID, right after the add and again after the node closes keeping its data and starts. Go stores such a replicator with an empty collection list and restores it on start. It is pushed no documents until it has a collection (`go.net.replicator.push`).

# `defra.net.push.parked_offline`: A push to a stopped peer is parked and delivered on its return

- **Parents:** ["defra"]
- **Scenarios:** ["net::simple::replicator::with_offline_push::a_push_to_a_stopped_peer_is_parked_until_it_restarts"]

A replicator pushes a document to a stopped target without treating the offline target as a failed job: before the target starts again, the source's `push_backlog.failed_total` is no more than zero and `push_backlog.parked_total` is at least one. When the target restarts with its data, it receives the document.

# `defra.net.governed`: A node with a merge validator judges every collection that declares a governance root

- **Parents:** ["defra"]

A collection whose definition carries `@governed(root: "<identifier>")` is judged by the merge validator of every node that embeds one: a document replicated into it there merges only once the validator has accepted it. The node names no collection for this, so a collection defined after the node started is judged from its first document. A node with no merge validator handles such a collection exactly as before: it merges replicated documents into it unless it named the collection, in which case it merges none of them. A collection that declares no governance root replicates as it always did, and a node's own writes are not judged here. A collection whose local definition also carries `@policy` is left to access control: its declared root does not make it judged, and a node judges it only if it named the collection. A version that holds only the policy's CID, not the policy itself, is not policied and stays judged by the validator until a local definition holds the policy, because access control does nothing without it. Because a policy belongs to a collection version and not to the collection ID, validating nodes are guaranteed to agree only when their definitions agree on `@policy`; differing policy versions can take different merge paths.

# `defra.net.governed.no_validator`: A node with no merge validator replicates a governed collection as before

- **Parents:** ["defra.net.governed"]
- **Scenarios:** ["net::governed::a_node_with_no_merge_validator_merges_a_governed_collection_as_before"]

Two nodes with no merge validator hold `type Ledger @governed(root: "root-a") { entry: String }`, and the first replicates it to the second. A `Ledger` document written on the first appears in `query { Ledger { entry } }` on the second.

# `defra.net.governed.judged`: A merge validator judges a governed collection it was never told of

- **Parents:** ["defra.net.governed"]
- **Scenarios:** ["net::governed::a_merge_validator_judges_a_governed_collection_defined_after_it_started"]

A node that embeds a merge validator and claims no collection by name is given `type Ledger @governed(root: "root-a") { entry: String }` after it started. Of the `Ledger` documents replicated to it, one the validator rejects is never merged, even once its blocks are held there, and one it accepts is.

# `defra.net.governed.agreement`: Validating nodes that agree on a governed definition take the same path

- **Parents:** ["defra.net.governed"]
- **Scenarios:** ["net::governed::validating_nodes_agree_when_one_claims_a_governed_collection_and_the_other_does_not"]

Two validating nodes hold the same `type Ledger @governed(root: "root-a") { entry: String }` definition. One claims `Ledger` by name and the other claims nothing. A rejected document is held by neither node, and an accepted document appears on both.

# `defra.net.governed.policy_left_to_acp`: A rooted collection that carries `@policy` is left to access control unless claimed

- **Parents:** ["defra.net.governed"]
- **Scenarios:** ["db::merge::governance::rooted::a_rooted_collection_with_a_policy_is_not_judged_unless_claimed", "db::merge::governance::rooted::a_claimed_collection_with_a_policy_is_judged_as_before"]

A validating node that claims no collection by name is given `type Ledger @governed(root: "root-a") @policy(id: "policy-1", resource: "ledger") { entry: String }`. A replicated `Ledger` document merges without asking the validator. When the node claims `Ledger` by name, its validator judges the document instead.

# `defra.net.governed.policy_cid_judged`: A rooted collection that holds only its policy CID stays judged

- **Parents:** ["defra.net.governed"]
- **Scenarios:** ["db::merge::governance::rooted::a_rooted_collection_with_only_a_policy_cid_is_judged", "db::merge::governance::rooted::a_local_policy_cid_patch_keeps_a_rooted_collection_judged", "db::merge::governance::rooted::a_peer_policy_cid_patch_keeps_a_rooted_collection_judged"]

A validating node that claims no collection by name holds a rooted `Ledger` version whose definition carries a policy CID but no held policy, whether from a local definition patch or a peer's definition patch. A replicated `Ledger` document is then asked of the validator and held when it is rejected, rather than merging as an access-controlled collection.

# `defra.net.upsert_counter_merge`: A peer receives the sums of upserted counters

- **Parents:** ["defra"]
- **Scenarios:** ["mutation::upsert::counter_replication::a_peer_converges_on_an_upserted_counter_sum"]

The first upsert of a score creates one document using the add input, setting its positive counter and positive-negative counter to five. A second upsert matching the same score adds ten to the positive counter and subtracts three from the positive-negative counter. The writing node and its replica both read the same document with totals fifteen and two.

# `defra.net.branchable_aliased_create`: A collection subscriber receives every aliased create

- **Parents:** ["defra"]
- **Scenarios:** ["mutation::branchable_batch::a_subscriber_receives_every_aliased_create"]

With a peer subscribed to a branchable collection, a GraphQL mutation with three aliased creates returns the three named results. The writer and subscriber both read all three documents once, with the same document IDs.

# `defra.net.branchable_aliased_create_atomic`: An aliased create that fails publishes none of the request's creates

- **Parents:** ["defra"]
- **Scenarios:** ["mutation::branchable_batch::a_failed_alias_publishes_none_of_the_creates"]

With a peer subscribed to a branchable collection, a GraphQL mutation whose second aliased create repeats the first document fails with `a document with the given ID already exists`. The writer keeps neither create, and after a later create of another document both the writer and the subscriber read only that later document.

# `defra.net.replicator.symmetric_restart`: A restarted target keeps accepting a symmetric peer's updates

- **Parents:** ["defra"]
- **Scenarios:** ["net::simple::replicator::with_symmetric_restart::a_restarted_replicator_target_keeps_accepting_its_peers_updates"]

Two nodes that each list the other as a replicator for a collection continue to converge after one of them, as the other's target, restarts. The restart does not add the replicated collection to the target's P2P collection subscriptions. A document pushed before the restart is present on both. After the restarted target returns and reconnects, an update made on the node that did not restart reaches the restarted node.

# `defra.net.local_only`: Local-only collections never cross P2P replication

- **Parents:** ["defra.collection_version.local_only"]
- **Scenarios:** ["view::push_gate::local_view_status_and_send_gate_agree", "views::eligibility::local_views_and_local_sources_refuse_sync", "collection_version::local_directive::explicit_local_sync_is_rejected_on_every_rust_client", "collection_version::local_directive::inbound_push_to_local_collection_stores_nothing", "collection_version::local_directive::local_blocks_do_not_leave_the_source", "collection_version::local_blocks::serving::local_auxiliary_blocks_are_not_served_in_open_mode", "collection_version::local_blocks::serving::shared_auxiliary_blocks_remain_readable_in_controlled_mode", "collection_version::local_blocks::serving::a_deactivated_local_collection_answers_a_peer_with_no_heads", "collection_version::local_blocks::serving::doc_sync_hides_local_chunks_and_uncached_heads", "collection_version::local_blocks::recovery::an_unlinked_local_car_member_does_not_stop_shared_recovery", "collection_version::local_blocks::lifecycle::filtered_truncate_keeps_local_auxiliary_blocks_private", "collection_version::local_blocks::lifecycle::branchable_purge_keeps_local_auxiliary_blocks_private", "collection_version::local_blocks::lifecycle::local_delete_refuses_documents_and_recreation_has_no_dead_heads", "collection_version::local_blocks::lifecycle::local_batch_delete_removes_history_and_recreation_has_no_dead_heads", "collection_version::local_blocks::lifecycle::merged_collection_signatures_remain_readable_without_a_document_id", "collection_version::local_blocks::lifecycle::a_truncated_signature_marker_never_grants_replayed_bytes", "collection_version::local_blocks::lifecycle::foreign_owner_rows_cannot_change_a_collection_signatures_policy_scope", "p2p::sync::coordinator::access_tests::arrival_refusal::an_undecided_gate_answers_both_push_streams", "p2p::sync::coordinator::access_tests::branchable_sync_reports_a_catalog_failure", "p2p::sync::coordinator::access_tests::branchable_sync_replies_when_heads_are_unavailable", "p2p::sync::coordinator::event_handler::tests::a_catalog_failure_parks_both_overflow_paths", "view::sync::eligibility::local_views_and_views_of_local_sources_refuse_replication", "p2p::sync::coordinator::event_handler::gossip::a_catalog_read_failure_keeps_the_parked_hint_retryable"]
- **Scope:** "Rust-only; Go at the compatibility pin does not parse `@local`"

Gossip, replicator pushes, document sync, branchable sync, push retries, and CAR serving never send blocks from a collection whose definition says `IsLocal: true`, nor name its documents, chunks or heads to a peer. Deactivating the collection changes none of this. A catalog read failure during replay preserves a parked hint for retry, and BranchableSync answers with an error when the catalog cannot be read. An inbound PushLog head, CAR block or head, or block-sync block for such a collection is rejected before storage or merge, and the refusal is counted in `p2p status`. A receive gate that cannot decide answers the push with a retryable document failure instead of leaving the sender without a reply; in-process testo cannot make the gate's catalog read fail, so that answer is checked by a unit test. Adding a replicator or a P2P collection subscription that explicitly names a local-only collection, or asking document sync or branchable sync for one, fails with `collection is local-only. Name: <name>`; a replicator whose collection list is empty means all replicable collections and therefore skips local-only collections. ACP registration through an external document ACP provider is outside this P2P boundary. A view over a local source gives the same refusal naming the first local source reached. For a view, SyncDocuments rejects a nonempty docID list before checking locality.
A local-only view and any view that reads a local-only source cannot exchange materialized output with peers.
A local write records the document ownership of detached signature and encryption blocks as well as its composite and field blocks. A collection block's detached signature records its collection version, including on a replica whose merge has no document ID; this attribution grants no document access. Truncate and purge remove a removed document from detached signatures without deleting signatures still linked by retained blocks or owned by another document. A concurrent adoption validated before cleanup commits preserves both the block and its owner. Local block CIDs remain permanently denied after their owners disappear. A deleted local signature leaves only a permanent deny-only CID marker, no signature bytes or grants. CAR serving checks those denials before either access mode. An unrelated local-only block included in a shared root's CAR is omitted from storage without refusing or discharging that root; a local-only block reachable from the requested root refuses the root before import. Every local collection deletion path refuses existing documents with `cannot delete a collection that has documents, first delete the documents and then delete the version`. After purge and deletion, the collection heads are cleared so re-creation cannot link removed history.

# `defra.net.local_only.lifecycle`: Cleanup never publishes local history

- **Parents:** ["defra.net.local_only"]
- **Scenarios:** ["collection_version::local_blocks::lifecycle::filtered_truncate_keeps_local_auxiliary_blocks_private", "collection_version::local_blocks::lifecycle::branchable_purge_keeps_local_auxiliary_blocks_private", "collection_version::local_blocks::lifecycle::local_delete_refuses_documents_and_recreation_has_no_dead_heads", "collection_version::local_blocks::lifecycle::local_batch_delete_removes_history_and_recreation_has_no_dead_heads", "collection_version::local_blocks::lifecycle::merged_collection_signatures_remain_readable_without_a_document_id", "collection_version::local_blocks::lifecycle::a_truncated_signature_marker_never_grants_replayed_bytes", "collection_version::local_blocks::lifecycle::foreign_owner_rows_cannot_change_a_collection_signatures_policy_scope"]
- **Scope:** "Rust-only; the scenarios drive a real PincPeer because no client action requests a named auxiliary CID"

Foreign owner rows never change the policy scope recorded for a collection signature. Inconsistent ownership is refused in controlled mode rather than borrowing another collection's policy.

Cleanup establishes permanent local CID denials before dropping document ownership, including stores written without denial markers. Shared cleanup adds no permanent denial.

An unavailable in-memory collection catalog cannot make owned auxiliary bytes public in open mode. Serving refuses unresolved ownership until its catalog can be loaded.

The signed and encrypted local branchable lifecycle stays private in open mode after filtered truncate, branchable purge, and empty collection deletion. Signatures linked by retained blocks remain stored. Empty-ID collection merges retain collection attribution in controlled mode without an invented document owner. Replaying a removed signature cannot turn its deny-only marker into a grant.

# `defra.mutation.add.create_alias_key`: A `create_` mutation answers under the name it was asked by

- **Parents:** ["go.mutation.add.basic"]
- **Scenarios:** ["mutation::add::simple::a_create_mutation_answers_under_its_own_name"]

`create_Users(input: {name: "John"}) { name }` returns `{"create_Users": [{"name": "John"}]}`, while the same mutation written `add_Users` answers under `add_Users`, and an alias answers under the alias.

# `defra.mutation.field_kinds.float32_range`: Float32 inputs must stay finite

- **Parents:** ["go.mutation.field_kinds.numeric"]
- **Scenarios:** ["mutation::float32_overflow::overflowing_float32_inputs_leave_no_writes"]

Adding or updating a `Float32`, `[Float32!]` or `[Float32]` with `1e39` or `-1e39` fails before writing any field. For `score: 1e39` the error is `In field "score": Expected type "Float32", found 1e39.` A list also names the zero-based element: `required: [1, 1e39]` gives `In field "required": In element #1: Expected type "Float32", found 1e39.` and `optional: [null, -1e39]` gives `In field "optional": In element #1: Expected type "Float32", found -1e39.` A real null in a nullable list remains null. Both finite `Float32` extrema and either sign of `1e39` in `Float64` are accepted.

# `defra.mutation.field_kinds.float32_stored_narrow`: A generated embedding is stored as float32

- **Parents:** ["go.mutation.field_kinds.numeric"]
- **Scenarios:** ["collection_version::vector_embedding::a_generated_embedding_is_stored_as_float32"]

A vector the node's embedder returns for a `[Float32!]` field is narrowed to float32 before it is stored, as a client-written `Float32` value is, so the field's commit holds float32 values and its CID is the one those float32 values give. Reads return the float32 values.

# `defra.mutation.json_depth`: JSON CRDT nesting counts active containers

- **Parents:** ["go.mutation.field_kinds"]
- **Scenarios:** ["mutation::json_depth::nested_json_round_trips_and_accepts_a_local_patch", "mutation::json_depth::a_refused_json_replacement_keeps_the_previous_value", "db::read::versioned::replay_tests::a_published_legacy_json_set_replays_through_a_later_delete", "db::definition::document_parts::a_legacy_noop_json_delete_keeps_the_collection_readable_and_writable", "db::definition::document_parts::a_legacy_deep_json_value_is_isolated_and_can_be_replaced", "db::definition::document_parts::a_legacy_indexed_json_document_can_be_deleted_after_reopen", "db::index::legacy_json::replacing_opaque_json_moves_only_its_unique_entries", "db::index::legacy_json::an_unrelated_update_carries_opaque_index_leaves_until_delete", "db::index::legacy_json::replica::a_valid_patch_retries_after_replacing_an_opaque_indexed_field", "db::index::legacy_json::replica::purge_releases_only_the_legacy_documents_keys", "db::index::legacy_json::replica::replicated_delete_releases_only_the_legacy_documents_keys", "db::index::deferred::record::tests::a_legacy_record_keeps_only_its_own_descending_keys", "db::index::deferred::drain::tests::moving_and_rebuilding_preserve_foreign_recorded_keys", "db::index::deferred::whole_key_records::records_of_whole_keys_still_move_their_entries", "db::index::deferred::whole_key_records::deleting_a_legacy_record_preserves_live_foreign_keys", "db::merge::json_merge::a_create_cannot_substitute_a_prepared_json_operand", "db::merge::json_merge::a_flat_json_delete_merges_and_keeps_the_visible_value", "db::merge::json_merge::overdeep_json_field_block_is_terminal_and_leaves_document_unchanged"]
- **Scope:** "Testo checks round-trip, patch and delete on every client. Go v1.2.0 has no JSON CRDT type, so under go-http the round-trip scenario is a recorded divergence (`.github/testo/divergences.txt`). The native document API reaches the depth boundary independently of the transport. Database tests reopen stores written before admission checks."

The JSON CRDT admits up to 128 objects or lists along the deepest branch, including the root container and an empty container at the end. Scalars add no depth, and siblings do not add to one another's depth. For a set, count one per path segment plus the replacement value's depth, or one extra for a map edit. A delete creates no containers, regardless of its path length. Ordinary LWW JSON fields do not inherit this limit.

Ordinary nested values round-trip, and a named `set` on a JSON CRDT object leaves keys outside the patch unchanged. The depth check reports `JSON value nests {depth} containers; maximum is 128`, with `{depth}` replaced by the measured depth (a GraphQL named `set` prefixes the field name, e.g. `` `meta`: ``). A refused write leaves the previously stored value unchanged. This is an internal admission ceiling, not a transport guarantee: the GraphQL parser and a JSON transport's decoder can reject inputs sooner. For example, the HTTP POST JSON decoder allows at most 127 nested containers, leaving at most 125 for a value itself after counting the request and `variables` objects. A client using that decoder also counts its response envelope.

An older delete through a missing path neither changes the visible value nor blocks later writes. It can be replayed and merged from an older peer. A historical read can also replay a previously published set or map beyond today's limit. Merely caching such a block does not grant that exception to a new delivery.

A native create, including one prepared for client signing, cannot substitute a prepared update operand for the initial value. It reports ``cannot create field `{field}` from a prepared operand``.

If an older JSON value itself exceeds the limit, the stored edits remain intact. A query can still read the document's other fields. A plain scan can filter out the document before rendering the value, but a plan that materializes the field first (for example, an ordered scan) can fail even if the final result would exclude that document. Asking for that value, filtering on it or patching it reports `stored JSON exceeds 128 containers; replace the whole field`, never a fabricated null or a partial value. An unrelated update preserves it. An explicit whole-field assignment, unlike a named `set` patch, can replace it with a value within the limit.

An unrelated local or replicated update keeps the field's existing index entries, moving them under the new values of any other fields in a composite index. An older index record naming entries outside that document and index does not hide, move or remove those entries. A local or replicated delete, or a purge, releases the document's own entries, including unique entries.

An indexed field can reuse its old entries only while its stored edits are unchanged. If a peer's valid patch changes them but leaves the field too deep to index, neither the document nor its index changes. The same patch can be retried after a whole-field replacement, whether the index is unique or deferred. A block whose own edits exceed the limit is rejected permanently.

# `defra.net.head_hint.parked_until_routable`: A relayed head hint waits until its origin connects

- **Parents:** ["go.net.peer.collection_topic"]
- **Scenarios:** ["net::parked_head_hint::a_hint_from_an_unroutable_origin_is_replayed_when_it_connects"]

A collection-topic head hint relayed from a signed origin that has no direct or relayed CAR route yet is kept bounded and advisory: it creates no durable fetch obligation while the origin stays disconnected. A parked hint ages out after its TTL without a full table: an expired hint is dropped, counted as an eviction in sync status and never replayed. When the origin connects, each parked hint for it that is still retained and unexpired is replayed through the ordinary gossip path and the receiver fetches and merges the head. A full parked table evicts its oldest hint first and counts the eviction in sync status.

# `defra.net.management_channel`: Who manages a node over P2P

- **Parents:** ["defra.net"]

A node that exposes only its P2P port is managed through another node: `defradb client p2p manage`, or `POST /api/v0/p2p/manage` and `/p2p/manage/query` on that other node, whether `defradb start` runs it or an application embeds it, relay an operation to it with a token its actor signed for the managed node's peer ID. The operations add, remove and list its replicators, P2P collections and P2P documents, and connect and disconnect its peers. A token proves only which DID signed it, and anyone can make a DID, so the managed node decides by its node ACP.

# `defra.net.management_channel.nac_off`: A node without node ACP is not managed over P2P

- **Parents:** ["defra.net.management_channel"]
- **Scenarios:** ["net::manage_channel::a_node_that_never_set_up_access_control_refuses_every_actor", "net::manage_channel::disabling_access_control_closes_the_channel_to_its_owner_too"]

While its node ACP was never set up or is disabled, a node outside development mode refuses every operation asked over the management channel, from every actor, the node ACP owner and the node's own identity included, with `P2P management refused: the managed node must have node access control enabled, or run in development mode`; the relaying node's HTTP API answers 403 with that text. Nothing changes on it. Its own HTTP, CLI and embedded clients are served as before. Disabling node ACP while an operation is being decided never lets it through.

# `defra.net.management_channel.nac_on`: Node ACP decides who manages a node over P2P

- **Parents:** ["defra.net.management_channel"]
- **Scenarios:** ["net::manage_channel::access_control_decides_who_manages_the_node"]

With node ACP enabled, an operation asked over the management channel runs only for an actor that holds the operation's node permission, as it would for that identity on the node's own API; the node's own identity holds them all. Anyone else is refused with `unauthorized`, and nothing changes.

# `defra.net.management_channel.development`: A development node is managed by any actor

- **Parents:** ["defra.net.management_channel"]
- **Scenarios:** ["net::manage_channel::a_development_node_without_access_control_serves_any_actor"]

A node in development mode with node ACP off serves the management channel to any actor, as its other operations are open to everyone.
