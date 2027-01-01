# `go.collection_version.define.basic_types`: SDL types become queryable GraphQL types

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version.col-version-simple-adds-col-given-empty-type", "collection_version.inline-array-adds-collection-given-second-type", "collection_version.inline-array-adds-collection-given-single-type", "collection_version.simple-adds-collection-given-leading-comment", "collection_version.simple-adds-collection-given-leading-comment-with-multi-byte-char", "collection_version.simple-adds-collection-given-new-types", "collection_version.simple-adds-collection-given-type-with-string-field", "collection_version.simple-adds-collection-with-default-fields-given-empty-type"]

Adding an SDL type (empty, with scalar fields, with inline arrays, several types in one SDL, or preceded by `#` comments including multi-byte characters) produces a GraphQL object type whose fields are the default system fields (`_docID`, `_version`, `_deleted`, aggregates, `GROUP`) plus the declared fields, as seen through `__type(name: ...)` introspection.

# `go.collection_version.define.default_values`: `@default` field values

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version.collection-version-with-default-field-values", "collection_version.with-default-field-value-no-arg-returns-error", "collection_version.with-default-field-value-on-list-returns-error", "collection_version.with-default-field-value-on-relation-returns-error", "collection_version.with-incorrect-default-field-value-type-returns-error", "collection_version.with-invalid-default-field-value-type-returns-error", "collection_version.with-unknown-default-field-arg-returns-error"]

`@default(<kind>: value)` on a scalar field records the default in the collection definition. A value of the wrong kind fails with `default value is invalid. Field: active, Expected: Boolean, Actual: Int, Value: 10`; no argument fails with `default value must specify one argument. Field: name`; an unknown argument fails with `Unknown argument "bool" on directive "@default"`; a default on a relation or list fails with `default value is not allowed for this field type. Name: friend, Type: User` / `Type: List`.

# `go.collection_version.define.crdt_types`: `@crdt` counter types in SDL

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version.collection-add-contains-pcounter-type-with-float-kind-no-error", "collection_version.collection-add-contains-pcounter-type-with-float32-kind-no-error", "collection_version.collection-add-contains-pcounter-type-with-float64-kind-no-error", "collection_version.collection-add-contains-pcounter-type-with-int-kind-no-error", "collection_version.collection-add-contains-pncounter-type-with-float-kind-no-error", "collection_version.collection-add-contains-pncounter-type-with-int-kind-no-error", "collection_version.test-collection-add-contains-pcounter-type-with-wrong-kind-error", "collection_version.test-collection-add-contains-pncounter-type-with-wrong-kind-error", "collection_version.test-collection-add-contains-pncounter-with-invalid-type-error"]

`@crdt(type: pncounter)` and `@crdt(type: pcounter)` are accepted on `Int` and float fields (`Float`, `Float32`, `Float64`); on a `String` field they fail with `CRDT type pncounter can't be assigned to field kind String` (resp. `pcounter`); an unknown type fails with `Argument "type" has invalid value "invalid"`.

# `defra.collection_version.define.crdt_byte`: A numeric JSON CRDT type fits one byte

- **Parents:** ["go.collection_version.patch.add_field.crdt"]
- **Scenarios:** ["collection_version::crdt_byte::a_patch_cannot_wrap_a_crdt_code", "ctype::tests::numeric_codes_keep_every_byte_including_unknown_types", "ctype::tests::a_crdt_code_cannot_wrap_into_a_different_field_type", "ctype::tests::a_custom_type_carries_its_name_beside_code_eight"]
- **Scope:** "Testo checks the patch refusal. Native schema tests observe the raw byte and custom name before collection validation."

In JSON a numeric `CType`, including a field's `Typ`, is a byte from 0 to 255. Unknown bytes retain their number for validation. Values from 256 through `18446744073709551615` fail with `CType must fit in one byte`. A patch with `Typ: 257` must not add a field of type 1. A number that cannot be read as an unsigned 64-bit integer, such as `18446744073709551616`, fails with `CType must be a positive integer`. The number `8` alone remains unknown; a named custom type has the form `{"custom":"maxreg"}`.

# `go.collection_version.define.branchable`: `@branchable` directive

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version.col-version-branchable-argument-if-false-should-be-false", "collection_version.col-version-branchable-argument-if-true-should-be-true", "collection_version.col-version-branchable-no-arguments-default-true"]

`@branchable` with no argument or `if: true` sets `IsBranchable: true` on the collection; `@branchable(if: false)` leaves it false.

# `go.collection_version.relations.self_ref_ids`: Collection IDs of self-referencing collection sets

- **Parents:** ["go.collection_version.relations"]
- **Scenarios:** ["collection_version.collection-version-self-reference-simple-has-simple-collection-id", "collection_version.collection-version-self-reference-two-pairs-of-two-types-have-different-complex-collection-id", "collection_version.collection-version-self-reference-two-pairs-of-two-types-joined-by-third-circle-across-all-all-have-same-base-collection-id", "collection_version.collection-version-self-reference-two-pairs-of-two-types-joined-by-third-circle-all-have-same-base-collection-id", "collection_version.collection-version-self-reference-two-types-has-complex-collection-id", "collection_version.collection-version-self-reference-two-types-has-complex-collection-id-single-sided-relations", "collection_version.collection-version-with-one-one-one-many-self-ref"]

A collection with a relation to itself gets a plain self kind with no base ID; collections joined in a relation cycle share one base collection ID with distinct index suffixes, separate cycles get different base IDs, and cycles joined by a third cycle all share one base ID. Mixed one-one and one-many self relations produce correct definitions from `GetCollections`.

# `go.collection_version.version_branches`: Branching collection version history

- **Parents:** ["go.collection_version"]
- **Scenarios:** ["collection_version.updates.collection-version-updates-with-branching-collection", "collection_version.updates.collection-version-updates-with-branching-collection-and-get-collection-at-version", "collection_version.updates.collection-version-updates-with-branching-collection-and-set-active-collection-to-other-branch", "collection_version.updates.collection-version-updates-with-branching-collection-and-set-active-collection-to-other-branch-then-patch", "collection_version.updates.collection-version-updates-with-patch-on-branched-collection"]

Patching an older (non-active) version creates a sibling branch of versions: each branch keeps its own fields (`Cannot query field "phone" on type "Users".` on the other branch), either branch can be activated and patched further, and `GetCollections` returns every version in the tree.

# `defra.collection_version.patch.inactive_branch`: An inactive derivative does not displace the selected version

- **Parents:** ["go.collection_version.version_branches"]
- **Scenarios:** ["collection_version::updates::inactive_branch::patching_an_inactive_version_without_is_active_keeps_the_selected_version_active", "collection_version::updates::inactive_branch::patching_an_inactive_version_with_explicit_inactivity_keeps_the_selected_version_active", "collection_version::updates::inactive_branch::copying_is_active_onto_an_inactive_version_stores_the_validated_activity"]

When a patch derives from an inactive version, the new version stays inactive when the patch omits `IsActive` or sets `IsActive: false`. The version selected by the collection name remains the only active version; deriving from an inactive branch never activates a second version alongside it.

# `go.collection_version.patch.add_field.basic`: Added fields become queryable

- **Parents:** ["go.collection_version.patch.add_field"]
- **Scenarios:** ["collection_version.updates.add.field.collection-version-updates-add-field-does-not-affect-existing-relation", "collection_version.updates.add.field.collection-version-updates-add-field-introspection", "collection_version.updates.add.field.collection-version-updates-add-field-multiple-in-patch", "collection_version.updates.add.field.collection-version-updates-add-field-multiple-patches", "collection_version.updates.add.field.collection-version-updates-add-field-simple", "collection_version.updates.add.field.collection-version-updates-add-field-simple-do-not-set-default-version-is-queryable", "collection_version.updates.add.field.collection-version-updates-add-field-simple-inactive-false-errors", "collection_version.updates.add.field.collection-version-updates-add-field-simple-with-filter", "collection_version.updates.add.field.collection-version-updates-add-field-simple-with-filter-on-populated-database", "collection_version.updates.add.field.constraint.collection-version-updates-add-field-size-contraint-should-succeed", "collection_version::updates::add::field::stored_relation::adding_and_setting_rating_preserves_both_directions"]

After adding one or several fields (in one or successive patches) the new version is active and the fields can be queried, filtered and introspected, existing relations are unaffected, and `@constraints(size: 2)` on an added array field is enforced (`array size mismatch. Actual: 3, Expected: 2`). With `SetAsActiveVersion` false the new field is not queryable (`Cannot query field "email" on type "Users".`) but the version is still returned by `GetCollections`.

# `go.collection_version.patch.add_field.atomicity`: A failing patch changes nothing

- **Parents:** ["go.collection_version.patch.add_field"]
- **Scenarios:** ["collection_version.updates.add.field.collection-version-updates-add-field-introspection-does-not-amend-gql-types-given-bad-patch", "collection_version.updates.add.field.collection-version-updates-add-field-multiple-in-patch-partial-success", "txn::patch_collection::txn_failed_patch_rolls_back_only_its_own_changes"]

When one operation in a patch fails (`no type found for given name. Type: 111`), none of its operations apply: the valid field is not queryable, the original definition remains and the GraphQL types are not amended.

# `go.collection_version.patch.add_field.validation`: Added field validation

- **Parents:** ["go.collection_version.patch.add_field"]
- **Scenarios:** ["collection_version.updates.add.field.collection-version-updates-add-field-simple-duplicate-field", "collection_version.updates.add.field.collection-version-updates-add-field-simple-duplicate-of-existing-field", "collection_version.updates.add.field.collection-version-updates-add-field-simple-duplicate-of-existing-field-multiple", "collection_version.updates.add.field.collection-version-updates-add-field-simple-without-name", "collection_version.names.collection-version-patch-add-field-name-is-not-a-graphql-name", "collection_version.names.collection-version-patch-view-source-query-name-is-not-a-graphql-name"]

Collection and field names are GraphQL names, `/^[_a-zA-Z][_a-zA-Z0-9]*$/`, however a definition arrives: by a patch, by adding a collection, from a peer or by a backup import. An added field without a name, or with any other name, fails with `Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "<name>" does not.` and the patch applies none of its operations. A peer's definition with such a name is rejected as an invalid definition is, and a backup import stops with that reason. The names a view's source query holds (its selected fields, aliases, relation fields and their nested selections, aggregate targets, grouping and ordering fields) are GraphQL names too, in a view's definition, a patch that replaces its query and a peer's definition (the empty host and child of a field aggregate and the empty field of a scalar order, which the query makes itself, are not names it holds): the first refused name is reported as above, and a view whose stored query holds another is not filled from it. A definition is checked where it is stored (only the placeholder a migration makes, with no name and inactive, has no name to check), and a peer's definition that inherits a name that is not a GraphQL name from the version it extends is rejected too, so every path that stores one is held to this, including a patch that updates a version in place or adds a version of a collection, and setting a version active. A patch refused for a name is a 422 over HTTP whichever name it is, as an added field without a name always was. A store that already holds such a name opens, and a REST read that would write such a name into its query (the collection's name, or the name of a scalar field the read selects) is refused with the same message, a 400 in a transaction as outside one: a read is not a definition that was submitted, so the two statuses are not one. A collection that holds such a name refuses every patch whose resulting version still holds the name (so a patch that renames or removes the field is the way out), and a patch that rewrites another collection holding one is refused as any patch of a bad name is, with a 422. A name that duplicates an existing or another added field fails with `duplicate field. Name: name`.

# `go.collection_version.patch.add_field.non_nillable`: Non-nillable fields cannot be added

- **Parents:** ["go.collection_version.patch.add_field"]
- **Scenarios:** ["collection_version.updates.test.collection-version-updates-add-non-nillable-blob-field-error", "collection_version.updates.test.collection-version-updates-add-non-nillable-bool-field-error", "collection_version.updates.test.collection-version-updates-add-non-nillable-date-time-field-error", "collection_version.updates.test.collection-version-updates-add-non-nillable-float32-field-error", "collection_version.updates.test.collection-version-updates-add-non-nillable-float64-field-error", "collection_version.updates.test.collection-version-updates-add-non-nillable-int-field-error", "collection_version.updates.test.collection-version-updates-add-non-nillable-json-field-error", "collection_version.updates.test.collection-version-updates-add-non-nillable-string-field-error"]

Adding a non-nillable field (Boolean, Int, Float64, Float32, String, DateTime, Blob or JSON) to an existing collection fails with `adding a non-nillable field to an existing collection is not supported`.

# `go.collection_version.patch.add_field.existing_docs`: Documents across a field addition

- **Parents:** ["go.collection_version.patch.add_field"]
- **Scenarios:** ["collection_version.updates.add.field.collection-version-updates-add-field-with-add", "collection_version.updates.add.field.collection-version-updates-add-field-with-add-after-collection-update", "collection_version.updates.add.field.collection-version-updates-add-field-with-add-with-update-after-collection-update-and-commit-query", "collection_version.updates.add.field.collection-version-updates-add-field-with-add-with-update-after-collection-update-and-version-join", "collection_version.updates.add.field.collection-version-updates-add-field-with-existing-secondary-one-to-one-relationship", "collection_version::updates::add::field::stored_relation::adding_and_setting_rating_preserves_both_directions"]

Documents created before a field is added return `null` for it; documents created afterwards, updates after the patch, version joins and `_commits` queries all work across the version change, including with an existing secondary one-to-one relation.

# `go.collection_version.patch.add_field.by_name_path`: Adding a field addressed by name

- **Parents:** ["go.collection_version.patch.add_field"]
- **Scenarios:** ["collection_version.updates.add.field.collection-version-updates-add-field-simple-field-indexed-by-name", "collection_version.updates.add.field.collection-version-updates-add-field-simple-field-indexed-by-name-multiple-times", "collection_version.updates.add.field.collection-version-updates-add-field-simple-field-indexed-by-name-with-different-name-defined-in-value", "collection_version.updates.add.field.collection-version-updates-add-field-simple-field-indexed-by-name-with-same-name-defined-in-value"]

A field added at `/Users/Fields/email` takes its name from the path (a matching `Name` in the value is fine, a different one fails with `the index used does not match the given name`), and later operations in the same patch can address it by that name.

# `go.collection_version.patch.add_field.branchable`: Adding fields to a branchable collection

- **Parents:** ["go.collection_version.patch.add_field"]
- **Scenarios:** ["collection_version.updates.add.branchable-collection-add-new-field-should-update-collection-definition", "collection_version.updates.add.branchable-collection-add-new-field-with-multiple-docs-should-add-field"]

Adding a field to a `@branchable` collection updates its definition and documents can then be created and updated with the new field.

# `go.collection_version.patch.add_field.crdt.valid`: Supported CRDT types

- **Parents:** ["go.collection_version.patch.add_field.crdt"]
- **Scenarios:** ["collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-default", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-none", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-typ-as-string-no-error", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdtlww", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdtp-counter-no-error", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdtpn-counter-no-error"]

An added field with no `Typ`, `Typ` 0 (none), LWW, `pcounter` or `pncounter` on a numeric kind is accepted and queryable; `Typ` may also be given as its string name (e.g. `"lww"`).

# `go.collection_version.patch.add_field.crdt.invalid`: Rejected CRDT types

- **Parents:** ["go.collection_version.patch.add_field.crdt"]
- **Scenarios:** ["collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-composite-errors", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-composite-errors-multiple", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-invalid-errors", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-invalid-errors-multiple", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-object-with-bool-field-errors", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-object-with-bool-field-errors-multiple", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdt-typ-as-unknown-string-error", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdtp-counter-with-mismatch-kind-error", "collection_version.updates.add.field.crdt.collection-version-updates-add-field-crdtpn-counter-with-mismatch-kind-error"]

Composite, object or unknown numeric `Typ` values fail with `CRDT type not supported. Name: foo, CRDTType: composite` (`object`, `unknown`), one line per bad field; a counter on a Boolean fails with `CRDT type pcounter can't be assigned to field kind Boolean` (resp. `pncounter`); an unknown string name fails with `unknown crdt string representation`.

# `go.collection_version.patch.add_field.kind.numeric`: Numeric kinds

- **Parents:** ["go.collection_version.patch.add_field.kind"]
- **Scenarios:** ["collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-float", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-float-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-float-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-float32", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-float32-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-float32-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-int", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-int-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-int-with-add"]

Adding an `Int`, `Float` (Float64) or `Float32` field by kind ID or by name makes it queryable, and documents created afterwards store and return values of that kind.

# `go.collection_version.patch.add_field.kind.other_scalars`: Boolean, String, DateTime and DocID kinds

- **Parents:** ["go.collection_version.patch.add_field.kind"]
- **Scenarios:** ["collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-bool", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-bool-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-bool-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-date-time", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-date-time-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-date-time-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-doc-id", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-doc-id-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-doc-id-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-string", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-string-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-string-with-add"]

Adding a `Boolean`, `String`, `DateTime` or `ID` (DocID) field by kind ID or by name makes it queryable, and documents created afterwards store and return values of that kind.

# `go.collection_version.patch.add_field.kind.blob_json`: Blob and JSON kinds

- **Parents:** ["go.collection_version.patch.add_field.kind"]
- **Scenarios:** ["collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-blob", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-blob-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-blob-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-json", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-json-substitution-with-add", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-json-with-add"]

Adding a `JSON` field by kind ID or by name makes it queryable, and documents created afterwards store and return JSON values. A patch adding a `Blob` field without piece settings is refused: every `Blob` field states how it is cut (`defra.blob.pieces.enforced`), so a patch naming one with no `Pieces` fails with `@pieces is required on a Blob field` and nothing is stored.

# `go.collection_version.patch.add_field.kind.invalid`: Invalid kinds

- **Parents:** ["go.collection_version.patch.add_field.kind"]
- **Scenarios:** ["collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-invalid", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind-none", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind198", "collection_version.updates.add.field.kind.collection-version-updates-add-field-kind32"]

An added field with kind 0, an unassigned kind ID (32, 198) or an unknown kind name fails with `no type found for given name. Type: 32` / `Field: foo, Kind: InvalidKind`.

# `go.collection_version.patch.add_collection`: Collections cannot be added by patch

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version.updates.add.col-version-update-add-collections-errors", "collection_version.updates.add.col-version-update-add-collections-with-empty-id-errors", "collection_version.updates.add.col-version-update-add-collections-with-no-index-errors", "collection_version.updates.add.col-version-update-add-collections-with-undefined-id-errors", "collection_version.updates.add.collection-version-updates-add-simple-errors-adding-collection", "collection_version.updates.copy.collection-version-updates-copy-collection-with-remove-id-and-replace-name", "collection_version.updates.replace.collection-version-updates-replace-collection-errors"]

A patch that would create a collection (add at an unknown top-level path, `/-`, a copy of a collection under a new name, or a replace of a collection with another) fails with `adding collections via patch is not supported`, naming the new collection (e.g. `. Name: Book`).

# `go.collection_version.patch.invalid_paths`: Patches to unknown paths or properties

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version.updates.add.collection-version-updates-add-simple-errors-adding-collection-prop", "collection_version.updates.add.collection-version-updates-add-simple-errors-adding-unsupported-collection-prop", "collection_version.updates.add.collection-version-updates-add-simple-errors-adding-unsupported-collection-prop-at-root", "collection_version.updates.add.field.collection-version-updates-add-field-simple-errors-adding-to-unknown-collection"]

Adding an unknown property to a collection fails with `json: unknown field "-"`; adding under a path that does not exist (unknown collection, unsupported property, at the root) fails with `add operation does not apply: doc is missing path`.

# `go.collection_version.patch.field_reorder`: Fields cannot be moved

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version.updates.copy.field.collection-version-updates-copy-field-errors", "collection_version.updates.copy.field.collection-version-updates-copy-field-errors-multiple", "collection_version.updates.move.field.collection-version-updates-move-field-errors", "collection_version.updates.move.field.collection-version-updates-move-field-errors-multiple"]

Copying or moving a field onto another position fails with `moving fields is not currently supported. Name: name, ProposedIndex: 1, ExistingIndex: 2`, one line per moved field.

# `go.collection_version.patch.copy_field`: Copying a field as a new field

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version.updates.copy.field.collection-version-updates-copy-field-and-replace-name-and-invalid-kind-substitution", "collection_version.updates.copy.field.collection-version-updates-copy-field-introspection-with-remove-id-and-replace-name", "collection_version.updates.copy.field.collection-version-updates-copy-field-with-and-replace-name", "collection_version.updates.copy.field.collection-version-updates-copy-field-with-replace-name-and-kind-substitution", "collection_version::updates::copy::field::existing::copying_a_field_does_not_copy_existing_values", "collection_version::updates::copy::field::existing::a_copy_with_the_original_id_gets_independent_storage"]

Copying a field to the end of the field list and renaming it (optionally replacing its kind by name) adds a new queryable field with no values for existing documents. Writing the copy leaves the original field's value intact. Where the original field was never written, both fields read as `null` until written. An invalid substituted kind fails with `no type found for given name. Field: Age, Kind: NotAValidKind`.

When the patch leaves the original `FieldID` on the renamed copy, Rust assigns the copy a distinct, non-empty `FieldID` and keeps the source ID unchanged. Go refuses this patch as a mutation of an existing field.

# `go.collection_version.patch.immutable_identity`: IDs and sources are immutable

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version.updates.remove.collection-version-updates-remove-version-id-errors", "collection_version.updates.replace.col-version-update-replace-collection-id-errors", "collection_version.updates.replace.col-version-update-replace-collection-source-source-collection-id-errors", "collection_version.updates.replace.col-version-update-replace-id-with-empty-errors", "collection_version.updates.replace.col-version-update-replace-id-with-existing-different-root-errors", "collection_version.updates.replace.col-version-update-replace-id-with-existing-errors", "collection_version.updates.replace.col-version-update-replace-id-with-existing-same-root-errors", "collection_version.updates.replace.col-version-update-replace-id-with-new-errors", "collection_version.updates.replace.col-version-update-replace-sources-errors", "collection_version.updates.replace.col-version-update-replace-sources-with-query-source-errors"]

Patching identity properties fails: empty `CollectionID` with `collection ID cannot be empty`, changing it with `collection ID cannot be mutated.`, an invalid version ID with `invalid cid: selected encoding not supported. VersionID: invalid cid`, removing it with `invalid cid: cid too short. VersionID:`, an unknown CID with `unknown CID, collection ids cannot be manually defined`, adding or removing sources with `collection sources cannot be added or removed.`, a source from another collection with `collection source must belong to host collection.`, and a changed source collection ID with `collection source ID cannot be mutated.`.

# `go.collection_version.patch.remove_field`: Removing and replacing fields

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version.updates.remove.fields.collection-version-updates-remove-all-fields", "collection_version.updates.remove.fields.collection-version-updates-remove-field", "collection_version.updates.replace.field.collection-version-updates-replace-field"]

Removing a field (or all fields) or replacing it by a different field creates a version in which the old field is no longer queryable (`Cannot query field "name" on type "Users".`) while other fields still are.

# `go.collection_version.patch.field_mutation_errors`: Unsupported field property changes are refused

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version.updates.remove.col-version-update-field-field-size-contraint-should-error", "collection_version.updates.remove.fields.collection-version-updates-remove-field-kind-errors", "collection_version.updates.remove.fields.collection-version-updates-remove-field-name-errors", "collection_version.updates.remove.fields.collection-version-updates-remove-field-typ-errors", "collection_version.updates.replace.col-version-update-replace-default-value-errors", "collection_version.updates.replace.col-version-update-replace-field-size-contraint-should-error", "collection_version.updates.replace.col-version-update-replace-fields-errors"]

Removing the required name, kind or CRDT type of an existing field, changing its default value or size constraint, or changing relation metadata fails with `mutating an existing field is not supported. ProposedName: ...`; replacing the whole fields list with an invalid entry fails with `no type found for given name. Type: 0`.

# `defra.collection_version.patch.field_migration`: Existing field name, kind and CRDT changes use a lens migration

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version::updates::replace::field::mutation::collection_version_update_rename_field_with_lens", "collection_version::updates::replace::field::mutation::collection_version_update_crdt_with_an_empty_lens", "collection_version::updates::replace::field::mutation::collection_version_update_kind_with_an_empty_lens_is_refused", "collection_version::updates::replace::field::mutation::collection_version_update_making_a_field_non_nillable_is_refused", "collection_version::updates::replace::field::mutation::collection_version_update_renaming_an_indexed_field_carries_the_index", "collection_version::updates::replace::field::mutation::collection_version_update_rename_with_an_empty_lens_registered_later_is_refused", "collection_version::updates::replace::field::mutation::collection_version_update_existing_field_change_requires_lens", "collection_version::updates::replace::field::mutation::collection_version_update_rename_with_an_empty_lens_is_refused", "collection_version::updates::replace::field::mutation::collection_version_update_kind_with_a_preregistered_empty_lens_is_refused", "collection_version::updates::replace::field::mutation::collection_version_update_kind_with_an_empty_lens_registered_in_the_txn_is_refused", "collection_version::updates::replace::field::mutation::collection_version_update_making_list_elements_non_nillable_is_refused", "collection_version::updates::replace::field::mutation::collection_version_update_added_version_cannot_rename_a_field", "net::sync::collection_version::field_mutation::a_synced_renamed_field_replaces_the_old_field_definition"]

Changing an existing non-relation field's name, kind or CRDT type creates a new collection version and requires a lens migration from the old version; stored documents are read through that migration with the new field definition. A change with no lens on its version edge fails with `existing field changes require a lens migration. Field: <name>`. An empty lens carries a CRDT change, but neither a kind change, which needs a lens that converts the values, nor a rename, which needs a lens that moves them to the new name: a kind change with an empty lens fails with `changing an existing field's kind requires a lens that converts its values; this lens is empty. Field: <name>`, and a rename with one fails with `renaming an existing field requires a lens that moves its values to the new name; this lens is empty. Field: <name>`. The lens is the one the patch carries, else one registered for the new version beforehand (`SetMigration`), in an earlier transaction or in the one that patches, and an empty one is refused either way. A registered lens that cannot be read back fails the patch with `existing field changes require a lens migration; the lens registered for this version was not found. Lens: <id>`. A nillable field cannot become non-nillable (`Int` to `Int!`), nor a list of nillable elements one of non-nillable elements (`[Int]` to `[Int!]`), since documents that never set it would read null from it, as a field added to an existing collection must be nillable: that fails with `making an existing nillable field non-nillable is not supported, since documents without a value would read null from it. Field: <name>`. Renaming an indexed field fails with the index check's `index '<index>' references field '<old name>' which does not exist in schema`; an index does not follow a rename. A version a patch adds under a new version ID carries no lens, so any change to an existing field there is refused with `mutating an existing field is not supported. ProposedName: <name>`. The field keeps its stable `FieldID`, and the new field definition block names the field's original definition block, the one its `FieldID` names, as its head, so replicas replace the same field by identity. A synced field block that omits the field's name, kind or CRDT type keeps the value the replaced field holds, so only a block that states a member changes it; a synced new field whose name the version already has is dropped. A later migration registered over such an edge is held to the same rule as the patch that made it: it replaces the edge's lens, so an empty lens there fails with the kind or rename refusal above, whichever the edge's field change is.

# `defra.collection_version.patch.migration_every_collection`: A patch's lens migrates every collection it versions

- **Parents:** ["defra.collection_version.patch.field_migration"]
- **Scenarios:** ["collection_version::migrations::query::with_several_collections::a_patch_lens_migrates_every_collection_it_versions"]

A patch that gives several collections new versions and carries a lens attaches that lens to each new version's edge from its previous version, so documents of every one of those collections read through it. A version the patch only deactivates gets none.

# `defra.collection_version.patch.field_rename.indexes`: An index follows a renamed field

- **Parents:** ["defra.collection_version.patch.field_migration"]
- **Scenarios:** ["collection_version::updates::replace::field::mutation::collection_version_update_renaming_an_indexed_field_carries_the_index"]

A lensed rename of an existing field carries every index that names the field to its new name, in the new version: a secondary index's field reference, a full-text index's field, and a vector embedding's generation field. The new version's indexes name the new field, so a query filtering on the new name reads the index and returns the documents it did before the rename, and a replica that syncs the renamed definition ends up with the same indexes. An index over a field the patch *drops* still names a field the version does not have, and is refused with `index '<name>' references field '<field>' which does not exist in schema` (resp. the full-text message).

# `go.collection_version.patch.embeddings.valid`: Valid embedding patches apply

- **Parents:** ["go.collection_version.patch.embeddings"]
- **Scenarios:** ["collection_version.updates.add.col-version-update-add-vector-embedding-should-succeed", "collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-url-should-succeed", "collection_version.updates.remove.col-version-update-remove-vector-embedding-should-succeed", "collection_version.updates.replace.col-version-update-replace-vector-embedding-params-should-succeed"]

Adding an embedding (a missing URL is allowed), replacing its parameters, or removing it by patch succeeds and is reflected in the `VectorEmbeddings` returned by `GetCollections`.

# `go.collection_version.patch.embeddings.missing_settings`: Embedding settings are required

- **Parents:** ["go.collection_version.patch.embeddings"]
- **Scenarios:** ["collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-field-name-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-field-name-should-error-multiple", "collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-fields-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-fields-should-error-multiple", "collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-model-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-model-should-error-multiple", "collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-provider-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-with-missing-provider-should-error-multiple", "collection_version.updates.add.col-version-update-add-vector-embedding-with-unsupported-provider-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-with-unsupported-provider-should-error-multiple"]

An added embedding without a field name fails with `embedding FieldName cannot be empty`, without source fields with `embedding Fields cannot be empty`, without a provider with `embedding Provider cannot be empty` (followed by `unknown embedding provider. Provider: `), with an unknown provider with `unknown embedding provider. Provider: deepseek`, and without a model with `embedding Model cannot be empty`.

# `go.collection_version.patch.embeddings.field_references`: Embedding field references are validated

- **Parents:** ["go.collection_version.patch.embeddings"]
- **Scenarios:** ["collection_version.updates.add.col-version-update-add-vector-embedding-reference-to-another-embedding-in-patch-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-reference-to-another-embedding-in-patch-should-error-multiple", "collection_version.updates.add.col-version-update-add-vector-embedding-reference-to-another-embedding-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-reference-to-another-embedding-should-error-multiple", "collection_version.updates.add.col-version-update-add-vector-embedding-reference-to-self-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-reference-to-self-should-error-multiple", "collection_version.updates.add.col-version-update-add-vector-embedding-with-invalid-embedding-generation-field-kind-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-with-unknown-embedding-generation-field-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-with-unknown-embedding-generation-field-should-error-multiple", "collection_version.updates.add.col-version-update-add-vector-embedding-with-unknown-field-name-should-error", "collection_version.updates.add.col-version-update-add-vector-embedding-with-unknown-field-name-should-error-multiple", "collection_version.updates.replace.col-version-update-replace-vector-embedding-with-invalid-embedding-generation-field-kind-should-error", "collection_version.updates.replace.col-version-update-replace-vector-embedding-with-unknown-embedding-generation-field-should-error", "collection_version.updates.replace.col-version-update-replace-vector-embedding-with-unknown-field-name-should-error"]

An added or replaced embedding naming an unknown vector field fails with `the given field does not exist. Vector field: foo`, an unknown source field with `the given field does not exist. Embedding generation field: foo`, a JSON source with `invalid field type for vector embedding generation. Actual: JSON`, and a source that is itself or another embedding field (existing or added in the same patch) with `embedding fields cannot refer to self or another embedding field. Field: name_v`.

# `go.collection_version.patch.test_op`: JSON Patch `test` operations

- **Parents:** ["go.collection_version.patch"]
- **Scenarios:** ["collection_version.updates.test.col-version-update-test-name", "collection_version.updates.test.col-version-update-test-name-by-version-id", "collection_version.updates.test.col-version-update-test-name-by-version-id-fails", "collection_version.updates.test.col-version-update-test-name-fails", "collection_version.updates.test.collection-version-updates-test-add-field", "collection_version.updates.test.collection-version-updates-test-add-field-blocked-by-test", "collection_version.updates.test.field.collection-version-updates-test-field-errors", "collection_version.updates.test.field.collection-version-updates-test-field-name-errors", "collection_version.updates.test.field.collection-version-updates-test-field-name-passes", "collection_version.updates.test.field.collection-version-updates-test-field-passes", "collection_version.updates.test.field.collection-version-updates-test-field-passes-targetting-kind-using-field-name-as-index", "collection_version.updates.test.field.collection-version-updates-test-field-passes-using-field-name-as-index"]

A `test` op on a collection name, field, field name or kind (addressed by version ID, collection name, field index or field name) lets the patch apply when it matches; when it does not, the whole patch fails with `test failed` (e.g. `testing value /<versionID>/Name failed: test failed`) and no field is added.

# `go.collection_version.migrations.configure`: Configuring migrations

- **Parents:** ["go.collection_version.migrations"]
- **Scenarios:** ["collection_version.migrations.collection-migration-configure-migration-skipping-version-errors", "collection_version.migrations.collection-migration-does-not-error-given-unknown-collection-roots", "collection_version.migrations.collection-migration-get-migrations-returns-multiple", "collection_version.migrations.collection-migration-get-migrations-with-txn", "collection_version.migrations.collection-migration-replaces-existing-migation-based-on-source-id"]

`ConfigureMigration` (`client schema migration set`) records a transform between two versions, even for unknown versions; several are returned by `GetCollections`, a second one with the same source replaces the first, a migration set in a transaction is visible inside it, and one between non-adjacent versions fails with `cannot migrate between non-adjacent collection versions`.

# `go.collection_version.migrations.query.forward`: Forward migrations across versions

- **Parents:** ["go.collection_version.migrations.query"]
- **Scenarios:** ["collection_version.migrations.query.collection-migration-query-with-migration-only-on-first-step-applies-only-first-step", "collection_version.migrations.query.collection-migration-query-with-migration-only-on-last-step-applies-only-last-step", "collection_version.migrations.query.collection-migration-query-with-migration-registered-before-patch-applies-migration", "collection_version.migrations.query.collection-migration-query-with-migrations-registered-before-patches-applies-all-migrations", "collection_version.migrations.query.collection-migration-query-with-migrations-registered-before-patches-in-reverse-order-applies-all-migrations", "collection_version.migrations.query.collection-migration-query-with-multiple-docs-applies-migration-to-all", "collection_version.migrations.query.collection-migration-query-with-single-migration-applies-migration", "collection_version.migrations.query.collection-migration-query-with-unknown-collection-version-ids-ignores-migration"]

A migration from version 1 to 2 is applied to every document written at version 1, whether registered before or after the patch; with several versions each registered step is applied in order (registered in any order), a missing step is skipped (no transform for that edge), and migrations naming unknown versions are ignored.

# `go.collection_version.migrations.query.field_mapping`: Migrated field values

- **Parents:** ["go.collection_version.migrations.query"]
- **Scenarios:** ["collection_version.migrations.query.collection-migration-query-with-migration-copying-field-when-src-and-dst-field-not-requested-applies-copy", "collection_version.migrations.query.collection-migration-query-with-migration-copying-field-when-src-field-not-requested-applies-copy", "collection_version.migrations.query.collection-migration-query-with-migration-mutating-field-not-in-first-request-preserves-unmutated-field-in-second-request", "collection_version.migrations.query.collection-migration-query-with-migration-mutating-inline-array-field-applies-mutation", "collection_version.migrations.query.collection-migration-query-with-migration-mutating-scalar-field-applies-mutation", "collection_version.migrations.query.collection-migration-query-with-migration-removing-field-returns-nil-for-removed-field"]

Migrations that set a scalar, mutate an inline array, remove a field (returned as `null`) or copy a field produce those values even when the source or destination field is not requested, and a later request for a different field set still sees unmutated fields.

# `defra.collection_version.migrations.query.date_time_format`: Migrated DateTime values keep Go's format

- **Parents:** ["go.collection_version.migrations.query"]
- **Scenarios:** ["collection_version::migrations::query::with_date_time::collection_migration_query_renders_migrated_date_times_without_trailing_zeros"]

A DateTime field of a document read through a migration returns as Go's `time.RFC3339Nano` writes it, the same as before the migration: no fractional seconds when they are zero and no trailing zeros otherwise. With `Users { required: DateTime! @index, optional: DateTime }` holding `{required: "2026-08-01T12:34:56Z", optional: "1999-12-31T23:59:59Z"}` and `{required: "2026-08-02T12:34:56.120Z", optional: "1999-12-31T23:59:59.000000001Z"}`, a patch whose `set-default` lens sets a new `migrated` field to `true` makes the query return `"2026-08-01T12:34:56Z"`, `"1999-12-31T23:59:59Z"`, `"2026-08-02T12:34:56.12Z"` and `"1999-12-31T23:59:59.000000001Z"`, never `"2026-08-01T12:34:56.000000000Z"`.

# `go.collection_version.migrations.query.active_version`: Migrations follow the active version

- **Parents:** ["go.collection_version.migrations.query"]
- **Scenarios:** ["collection_version.migrations.query.collection-migration-query-inverses-across-multiple-versions", "collection_version.migrations.query.collection-migration-query-with-branching-collection", "collection_version.migrations.query.collection-migration-query-with-set-default-to-latest-applies-forward-migration", "collection_version.migrations.query.collection-migration-query-with-set-default-to-original-applies-inverse-migration"]

Activating the latest version applies forward migrations; activating an older version applies inverse migrations, including across several versions; querying a branch of the version tree returns documents migrated along that branch.

# `go.collection_version.migrations.query.filters`: Filtering and docID lookup over migrated documents

- **Parents:** ["go.collection_version.migrations.query"]
- **Scenarios:** ["collection_version.migrations.query.collection-migration-query-by-doc-id", "collection_version.migrations.query.collection-migration-query-multiple-queries-by-doc-id", "collection_version.migrations.query.collection-migration-query-with-filter-and-migration-between-old-versions-should-apply-migration", "collection_version.migrations.query.collection-migration-query-with-filter-and-migration-in-old-patch-should-apply-migration2", "collection_version.migrations.query.collection-migration-query-with-filter-should-filter-fmigration"]

Filters are evaluated against migrated values (also when the migration sits between older versions or in an older patch), and querying by one or several `docID`s returns migrated documents without hanging.

# `go.collection_version.migrations.query.txn`: Migrations inside transactions

- **Parents:** ["go.collection_version.migrations.query"]
- **Scenarios:** ["collection_version.migrations.query.collection-migration-query-with-txn", "collection_version.migrations.query.collection-migration-query-with-txn-and-commit", "txn::patch_collection::txn_patch_collection_uses_its_lens_before_commit"]

A migration configured in a transaction applies to queries in that transaction, and after commit to queries outside it. The same rule applies to a lens attached by a collection patch in that transaction.

# `go.collection_version.migrations.query.update`: Migrations and updates

- **Parents:** ["go.collection_version.migrations.query"]
- **Scenarios:** ["collection_version.migrations.query.collection-migration-query-with-migration-registered-after-update", "collection_version.migrations.query.collection-migration-query-with-update-request"]

An `update_` mutation on a document written at an older version returns migrated values, and a migration registered after the document was updated still applies.

# `defra.collection_version.migrations.transform_with_version`: A visible version's transform is never missing

- **Parents:** ["go.collection_version.migrations"]
- **Scenarios:** ["collection_version::migrations::query::with_concurrent_update::collection_migration_updates_during_a_lens_patch_find_the_transform", "collection_version::migrations::query::with_txn_concurrent_read::collection_migration_reads_during_a_txn_migration_commit_find_the_transform"]

A collection version whose `PreviousVersion.Transform` names a lens, committed by `PATCH /api/v0/collections` with a lens or by a migration set in an explicit transaction, has its transform available to every request that sees the version, from the moment the commit lands: reads, `update_` mutations, deferred index drains and P2P merges that read the version from storage or from the collection cache while the patch or commit is still returning migrate documents through the lens, and none fails with `transform not found: <lens id>` or `lens migration failed for document <docID>: transform not found: <lens id>`. A commit that fails leaves its lens unknown.

# `go.collection_version.define.scalar_kinds`: Every scalar kind is accepted and introspected

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version.simple-adds-collection-given-type-with-blob-field", "collection_version.simple-with-all-types-adds-collection-given-types", "collection_version.simple-with-float-field-adds-collection-given-type", "collection_version.simple-with-float32-field-adds-collection-given-type", "collection_version.simple-with-float64-field-adds-collection-given-type", "collection_version.simple-with-jsonfield-adds-collection-given-type"]
- **Go-Bug-Suspect:** "WithFloatField and WithAllTypes carry a TODO saying they document a graphql-go introspection bug (Go issue #3429); the asserted introspection output for 'Float' may not be the intended one."

Fields of kind `Blob`, `JSON`, `Float32`, `Float64`, `Float` and every other supported scalar can be declared in SDL; introspection reports `Float` and `Float64` fields as the `Float64` scalar and `Float32` as `Float32`.

# `go.collection_version.define.errors`: Invalid SDL definitions are rejected

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version.simple-errors-given-duplicate-collection", "collection_version.simple-errors-given-duplicate-collection-in-same-sdl", "collection_version.simple-errors-given-duplicate-collection-in-same-sdlmultiple", "collection_version.simple-errors-given-non-null-many-relation-field", "collection_version.simple-errors-given-type-with-invalid-field-type", "collection_version.simple-errors-given-type-with-invalid-field-type-multiple", "collection_version.with-missing-type-errors"]

Adding a collection whose name already exists (in the store or twice in one SDL) fails with `collection already exists` (one `collection already exists. Name: Users` line per duplicate); an unknown field type fails with `no type found for given name. Field: name, Kind: NotAType` (one line per bad field); a non-null list relation such as `[Dogs!]` fails with `NonNull variants for type are not supported. Type: Dogs`; a field with no type fails with `field type not specified. Object: User, Field: name`.

# `go.collection_version.define.field_type_forms`: Which field type declarations are accepted

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version::field_type_forms::every_scalar_and_a_relation_is_accepted_nillable", "collection_version::field_type_forms::every_scalar_but_id_is_accepted_non_null", "collection_version::field_type_forms::lists_of_array_scalars_and_relations_are_accepted", "collection_version::field_type_forms::lists_of_non_null_array_scalars_are_accepted", "collection_version::field_type_forms::a_non_null_id_is_refused", "collection_version::field_type_forms::a_non_null_relation_is_refused", "collection_version::field_type_forms::a_non_null_scalar_list_is_refused", "collection_version::field_type_forms::a_non_null_list_of_non_null_scalars_is_refused", "collection_version::field_type_forms::a_non_null_relation_list_is_refused", "collection_version::field_type_forms::a_list_of_non_null_ids_is_refused", "collection_version::field_type_forms::a_list_of_non_null_blobs_is_refused", "collection_version::field_type_forms::a_list_of_non_null_json_is_refused", "collection_version::field_type_forms::a_list_of_non_null_relations_is_refused", "collection_version::field_type_forms::a_list_of_ids_is_refused", "collection_version::field_type_forms::a_list_of_blobs_is_refused", "collection_version::field_type_forms::a_list_of_json_is_refused", "collection_version::field_type_forms::a_nested_list_is_refused", "collection_version::field_type_forms::a_refusal_in_a_transaction_keeps_its_code", "collection_version::field_type_forms::an_unknown_type_beside_a_refused_list_keeps_the_code"]

A field declared in SDL takes one of these forms; `Author` stands for any collection (a relation):

| Type | `T` | `T!` | `[T]` | `[T!]` | `[T]!`, `[T!]!` |
|------|-----|------|-------|--------|-----------------|
| `String`, `Int`, `Float`, `Float64`, `Float32`, `Boolean`, `DateTime` | accepted | accepted | accepted | accepted | refused (1) |
| `JSON`, `Blob` | accepted | accepted | refused (3) | refused (2) | refused (1) |
| `ID` | accepted | refused (1) | refused (3) | refused (2) | refused (1) |
| `Author` | accepted | refused (1) | accepted | refused (2) | refused (1) |

A list of lists (`[[Int]]`, with or without `!`) is refused with (4), and with (1) when the outer list is non-null. Each refusal fails with Go's text, for a field `value` on `User`:

1. `NonNull fields are not currently supported`
2. `NonNull variants for type are not supported. Type: ID` (the element type)
3. `no type found for given name. Field: value, Kind: [ID]` (the element type)
4. `nested list types are not supported. Object: User, Field: value`

A field of an unknown type beside a list refused with (3) adds its own line (`no type found for given name. Field: a, Kind: NotAType`); the lines are sorted, one per field. A refusal inside an explicit transaction has the same text.

Accepting a form the table refuses, refusing one it accepts, or changing a refusal's text or code (`defra.collection_version.define.field_type_code`) is a breaking change.

# `defra.collection_version.define.field_type_code`: A refused field type declaration carries a code

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version::field_type_forms::a_non_null_id_is_refused", "collection_version::field_type_forms::a_non_null_relation_is_refused", "collection_version::field_type_forms::a_non_null_scalar_list_is_refused", "collection_version::field_type_forms::a_non_null_list_of_non_null_scalars_is_refused", "collection_version::field_type_forms::a_non_null_relation_list_is_refused", "collection_version::field_type_forms::a_list_of_non_null_ids_is_refused", "collection_version::field_type_forms::a_list_of_non_null_blobs_is_refused", "collection_version::field_type_forms::a_list_of_non_null_json_is_refused", "collection_version::field_type_forms::a_list_of_non_null_relations_is_refused", "collection_version::field_type_forms::a_list_of_ids_is_refused", "collection_version::field_type_forms::a_list_of_blobs_is_refused", "collection_version::field_type_forms::a_list_of_json_is_refused", "collection_version::field_type_forms::a_nested_list_is_refused", "collection_version::field_type_forms::a_refusal_in_a_transaction_keeps_its_code", "collection_version::field_type_forms::an_unknown_type_beside_a_refused_list_keeps_the_code"]

Every refusal in `go.collection_version.define.field_type_forms` reaches an in-process or HTTP client of a Rust node with the code `UNSUPPORTED_FIELD_TYPE` beside Go's text, in autocommit and inside an explicit transaction alike: the in-process error's `code()` (`AddCollectionError::UnsupportedFieldType`), and the `code` member of the HTTP error body (`{"error": "NonNull fields are not currently supported", "code": "UNSUPPORTED_FIELD_TYPE"}`, status 400). An SDL whose fields include such a refusal keeps the code when other fields have unknown types; an SDL whose only bad fields have unknown types fails with no code. `defradb client collection add` prints Go's text alone (`Error: server returned error: <message>`): the refusal is no GraphQL error, and only `client query` prints a GraphQL error's code (`defra.cli.query.error_code`). A Go node sends no code.

# `defra.collection.embedding.write_api_key`: Writes scope the node embedding key to the node endpoint

- **Parents:** ["go.collection_version.define.embeddings"]
- **Scenarios:** ["chunk::embed_credentials::a_schema_endpoint_receives_no_node_key_on_create_or_update", "chunk::embed_credentials::the_node_endpoint_receives_its_key_on_create_and_update"]

When a create or update asks for an embedding, the node's configured API key is sent only to its single configured endpoint, or to the selected provider's default URL when the node configured none. A different URL introduced by the collection or field schema receives no node API key. URL comparison ignores surrounding whitespace and trailing slashes, as query embeddings already do; an empty endpoint is never trusted. This deliberately differs from Go, which forwards its environment API key to the schema-selected URL.

# `go.collection_version.define.embeddings`: `@embedding` vector field definitions

- **Parents:** ["go.collection_version.define"]
- **Scenarios:** ["collection_version.reference-to-another-embedding-should-error", "collection_version.reference-to-self-for-embedding-should-error", "collection_version.with-float-for-embedding-should-error", "collection_version.with-float32-for-embedding-should-succeed", "collection_version.with-float64-for-embedding-should-error", "collection_version.with-int-for-embedding-should-error", "collection_version.with-invalid-embedding-generation-field-type-should-error", "collection_version.with-missing-model-for-embedding-should-error", "collection_version.with-nillable-float32-for-embedding-should-error", "collection_version.with-non-existant-field-for-embedding-should-error", "collection_version.with-string-for-embedding-should-error", "collection_version.with-unsupported-provider-for-embedding-should-error"]

`@embedding(fields: [...], provider: ..., model: ...)` is accepted only on a `[Float32!]` field: other kinds (String, Int, Float, Float64, nillable Float32 array) fail with `invalid type for vector embedding`. A missing source field fails with `the given field does not exist. Embedding generation field: about`; a JSON source with `invalid field type for vector embedding generation. Actual: JSON`; an unknown provider with `unknown embedding provider`; a missing model with `embedding Model cannot be empty`; referring to itself or another embedding with `embedding fields cannot refer to self or another embedding field. Field: name_v`.

# `go.collection_version.relations.relation_names`: Relation name uniqueness

- **Parents:** ["go.collection_version.relations"]
- **Scenarios:** ["collection_version.duplicate-relation-name-with-relation-directive", "collection_version.duplicate-relation-name-without-relation-directive", "collection_version.self-relation-primary-secondary-pair-with-same-relation-name"]

Two relation fields in one collection that infer the same relation name fail with `relation name is not unique within collection. Field: author, RelationName: book_person`; giving them distinct `@relation(name: ...)` values succeeds, and a self-relation primary/secondary pair may share one relation name.

# `go.collection_version.introspection.aggregate_inline_array`: Aggregate arguments over inline arrays

- **Parents:** ["go.collection_version.introspection"]
- **Scenarios:** ["collection_version.aggregates.inline-array-adds-users-average", "collection_version.aggregates.inline-array-adds-users-boolean-count-filter", "collection_version.aggregates.inline-array-adds-users-count", "collection_version.aggregates.inline-array-adds-users-float-count-filter", "collection_version.aggregates.inline-array-adds-users-integer-count-filter", "collection_version.aggregates.inline-array-adds-users-nillable-boolean-count-filter", "collection_version.aggregates.inline-array-adds-users-nillable-float-count-filter", "collection_version.aggregates.inline-array-adds-users-nillable-integer-count-filter", "collection_version.aggregates.inline-array-adds-users-nillable-string-count-filter", "collection_version.aggregates.inline-array-adds-users-string-count-filter", "collection_version.aggregates.inline-array-adds-users-sum"]

For inline array fields, `COUNT`, `SUM` and `AVG` expose arguments for the array field, and `COUNT` takes a filter input whose operator block matches the element kind (nillable and non-nillable Boolean, Int, Float, String).

# `go.collection_version.introspection.aggregate_fields`: Aggregate fields on collections and relations

- **Parents:** ["go.collection_version.introspection"]
- **Scenarios:** ["collection_version.aggregates.simple-adds-users-average", "collection_version.aggregates.simple-adds-users-count", "collection_version.aggregates.simple-adds-users-sum", "collection_version.aggregates.top-level-adds-average-given-collection", "collection_version.aggregates.top-level-adds-count-given-collection", "collection_version.aggregates.top-level-adds-sum-given-collection"]

Every collection type exposes `COUNT`, `SUM` and `AVG` with arguments naming its related many-side fields, and the top-level `Query` exposes `COUNT`, `SUM` and `AVG` taking the collection as argument.

# `go.collection_version.introspection.filter_inputs`: Filter input types

- **Parents:** ["go.collection_version.introspection"]
- **Scenarios:** ["collection_version.filter-for-one-to-one-collection", "collection_version.filter-for-simple-collection", "collection_version.filter-inputs-with-jsonfield-succeeds", "collection_version.filter-inputs-with-non-nillable-jsonfield-uses-jsonscalar", "collection_version.filter-inputs-with-non-nillable-string-field-uses-string-operator-block"]

Each collection gets a `<Name>FilterArg` input with `_and`, `_or`, `_not`, one operator block per field and relation fields filtered through the related type's filter input; non-nillable String fields use the string operator block and JSON fields (nillable or not) use the JSON scalar.

# `go.collection_version.introspection.group_order_inputs`: Group-by and order input types

- **Parents:** ["go.collection_version.introspection"]
- **Scenarios:** ["collection_version.group-by-field-for-the-many-side-in-collection", "collection_version.group-by-field-for-the-single-side-in-collection", "collection_version.input-type-of-order-field-where-collection-has-many-relation-type", "collection_version.input-type-of-order-field-where-collection-has-relation-type"]

`groupBy` on a collection accepts its field enum including the one side's relation ID field, and the `order` argument's input type includes relation fields from both one and many sides as nested order inputs.

# `go.collection_version.introspection.mutation_inputs`: Mutation input and field enum types

- **Parents:** ["go.collection_version.introspection"]
- **Scenarios:** ["collection_version.add-one-to-one-input-primary-object", "collection_version.add-one-to-one-input-secondary-object", "collection_version.encrypt-fields-for-add-mutation"]

For a one-to-one relation, the primary side's `<Name>MutationInputArg` includes the relation object and `_<rel>ID` fields while the secondary side's input lists its scalar fields; each collection gets a `<Name>Field` enum listing its fields (used e.g. for `encryptFields`).

# `go.collection_version.introspection.builtin_types`: Built-in schema types

- **Parents:** ["go.collection_version.introspection"]
- **Scenarios:** ["collection_version.client_introspection.basic", "collection_version.client_introspection.with-one-to-many-collection", "collection_version.introspection-explain-type-defined"]

With or without collections, introspection exposes the `ExplainType` enum with its description, and the full client introspection query succeeds, including with a one-to-many schema.

# `go.collection_version.migrations.query.restart`: Migrations survive restart

- **Parents:** ["go.collection_version.migrations.query"]
- **Scenarios:** ["collection_version.migrations.query.collection-migration-query-with-restart", "collection_version.migrations.query.collection-migration-query-with-restart-and-migration-before-patch-collection"]

Migrations configured before or after the patch are still applied to queries after the node restarts.

# `go.collection.truncate.basic`: Truncating a collection

- **Parents:** ["go.collection.truncate"]
- **Scenarios:** ["collection.truncate.truncate-collection", "collection.truncate.truncate-collection-truncate-twice", "collection.truncate.truncate-collection-parallel-deletes-all-previously-existing-documents"]

Truncating an empty collection, or the same collection twice, succeeds; truncating while documents are added in parallel deletes every document that existed before the truncate.

# `defra.collection.truncate_isolation`: Truncating preserves other collections

- **Parents:** ["go.collection.truncate"]
- **Scenarios:** ["collection.truncate.isolation.truncate_preserves_other_collections"]

Truncating an indexed collection removes its documents and leaves the documents, collection definitions and indexes of every other collection intact, including when legacy index prefixes overlap other datastore key families.

# `defra.collection.truncate.deferred_indexes`: Truncate cleans up indexes without losing surviving deferred work

- **Parents:** ["go.collection.truncate"]
- **Scenarios:** ["truncate_deferred_indexes::filtered_truncate_keeps_a_surviving_counters_latest_value", "truncate_deferred_indexes::full_truncate_resets_fulltext_and_vector_search", "db::index::deferred::lifecycle_tests::cleanup_keeps_a_surviving_documents_deferred_work"]
- **Scope:** "client behavior: in-process, Rust HTTP and CLI; pending key preservation: database lifecycle test"

After a filtered truncate, an unmatched counter is searchable by its latest indexed value, not its former value.

During full truncate cleanup, position records and pending writes for documents no longer present are removed. Work still pending for a document that exists when cleanup checks it keeps its original keys.

On a collection with `@fulltext` and a vector index, a full truncate leaves no text or vector matches and resets the BM25 corpus. Adding a single document after the truncate scores it as if it were the only document ever indexed and makes only its new vector available to similarity search.

# `go.collection.truncate.re_add`: Re-adding documents after truncate

- **Parents:** ["go.collection.truncate"]
- **Scenarios:** ["collection.truncate.truncate-collection-add-adds-doc-with-same-doc-id-as-original", "collection.truncate.truncate-collection-add-adds-doc-with-same-cid-as-original", "collection.truncate.truncate-collection-add-adds-doc-with-blocks-at-height1"]

A document re-added after truncate gets the same docID and the same head CID as the original, with blocks starting again at height 1.

# `go.collection.truncate.filter`: Truncating selected documents

- **Parents:** ["go.collection.truncate"]
- **Scenarios:** ["collection.truncate.truncate-collection-with-filter-is-idempotent", "collection.truncate.truncate-collection-with-large-integer-filter-removes-only-exact-match", "collection.truncate.truncate-collection-index-filter-removes-document", "collection.truncate.truncate-collection-index-filter-with-unique-index-removes-document", "collection.truncate.truncate-collection-index-filter-with-unique-index-allows-recreation-of-document"]
- **Scope:** "the large-integer test: Go, HTTP, CLI and C clients with collection save/named mutations only"

A truncate limited to certain documents removes only those (idempotently on retry), matches large integers exactly (2^53 vs 2^53+1), works through plain and unique secondary indexes, and frees a unique value so a document with it can be created again.

For GraphQL requests on an embedded Rust node, the node-local write validator
may refuse the operation before removal (`defra.write_validator.truncate`).
Acceptance leaves the effective selection unchanged, including intersected
document-ID and filter constraints.

# `defra.collection.truncate.filter_branchable`: A filtered truncate of a branchable collection keeps its history

- **Parents:** ["go.collection.truncate"]
- **Scenarios:** ["collection::truncate::branchable_filter::filtered_truncate_of_a_branchable_collection_removes_only_the_matches", "collection::truncate::branchable_filter::filtered_truncate_of_a_branchable_collection_keeps_its_history", "collection::truncate::branchable_filter::a_document_truncated_from_a_branchable_collection_can_be_added_again", "collection::truncate::branchable_filter::a_peer_update_restores_a_document_truncated_from_a_branchable_collection", "collection::truncate::branchable_filter::a_fresh_peer_sync_restores_a_document_truncated_from_a_branchable_collection", "db::collection::purge::purge_keeps_a_branchable_collections_history"]
- **Scope:** "all clients except go-http, which follows `.github/testo/divergences.txt`: Go's parity pin refuses it with `filtered truncate is not supported for branchable collections`"

A filtered truncate of a `@branchable` collection is not refused. It removes the matching documents as a purge does (`defra.purge.history`): with `Users @branchable { name: String @index(unique: true) }` holding John and Jane, truncating with `{name: {_eq: "John"}}` leaves only Jane. Every block of John's history stays stored, since the collection DAG links it, and no longer names John as an owner; both collection blocks stay listed. `_commits` lists six blocks before the truncate and four after: John's field and composite blocks are no longer listed, as no document holds them. Querying `_commits(cid: <John's composite CID>)` finds the kept block, while `_commits(docID: <John>)` is empty. John can be added again with the same DocID because the unique value was freed, and `_commits(docID: <John>)` lists his field and composite blocks again.

A peer that still holds John may update him after the truncate. Pulling the article back from that peer restores John with both fields and the new age rather than leaving a partial document with a null field. A fresh peer that syncs the branchable collection also gets John back whole from that history.

# `defra.collection.truncate.other_collections`: Truncate leaves other collections intact

- **Parents:** ["go.collection.truncate"]
- **Scenarios:** ["collection::truncate::other_collections::truncate_leaves_other_collections_indexes_intact"]

Truncating a collection removes only its own documents and index entries: another collection's documents stay, and a filter on its indexed field still returns them, whatever short IDs the two collections have (with `Kept { name: String @index }` holding `{name: "Kept"}`, truncating each of 125 other indexed collections leaves `Kept(filter: {name: {_eq: "Kept"}})` returning that document, while the truncated collection's own indexed filter returns nothing).

# `defra.collection_version.removed_transform_reindex`: Removing a transform reindexes an indexed collection

- **Parents:** ["go.collection_version.migrations"]
- **Scenarios:** ["collection_version::updates::remove::removed_transform_reindex::remove_source_transform_reindexes_an_indexed_collection", "collection_version::updates::remove::removed_transform_reindex::removing_transform_preserves_old_and_new_documents", "collection_version::updates::remove::removed_transform_reindex::removing_an_inactive_versions_transform_reindexes_the_active_version"]

Removing a collection's source transform by patch (`{"op": "remove", "path": "/Users/PreviousVersion/Transform"}`) reindexes its indexed fields from the stored values, so a filter on an indexed field returns the values reads return, not values the removed transform produced: with `Users { name: String @index }` holding `{name: "Shahzad"}` and a patch whose `set-default` lens sets `name` to `"Fred"`, removing the transform makes `Users(filter: {name: {_eq: "Shahzad"}})` return that document. A document created at the active version keeps its value: with `age: Int @index`, an `increment` lens adding 5, `{name: "old", age: 20}` written before the lens and `{name: "new", age: 40}` after it, removing the transform makes a filter on `age: 20` return `old` and one on `age: 40` return `new`. The transform removed may be an inactive version's that the active version's history passes through: with the `increment` lens on the version that added `level`, and a later version adding `rank` without a lens, removing the `level` version's transform by its version ID makes a filter on `age: 20` return `old`. A value already materialized through the removed transform is retained, because its stored version alone does not tell it from a document created at the active version and a lens need not be reversible.

# `defra.collection_version.migrations.query.index.unique_clash`: A migration that gives two documents one unique value

- **Parents:** ["go.collection_version.migrations.query.index"]
- **Scenarios:** ["collection_version::migrations::query::with_unique_index::migration_giving_two_documents_one_unique_value_fails_the_index", "collection_version::migrations::query::with_unique_index::switching_back_after_a_unique_clash_rebuilds_the_index", "collection_version::migrations::query::with_unique_index::migration_keeping_unique_values_distinct_keeps_the_index"]

A migration whose lens gives two documents the same value of a unique index still commits, and the index lists as a failed build: with `Users { name: String, age: Int @index(unique: true) }` holding `{name: "Andy", age: 20}` and `{name: "John", age: 30}`, a patch whose `set-default` lens sets `age` to 5 makes the listing of `Users_age_ASC` show `Action` 3 (index backfill), `Status` 2 (errored) and the `Reason` `can not index a doc's field(s) that violates unique index. DocID: <docID>, age: 5`. Reads return the migrated values (`Users(filter: {age: {_eq: 5}})` returns both documents) by scanning (0 index fetches), and the failed index is not maintained by writes, as Go abandons a failed index, so it refuses no write: `{name: "Fred", age: 5}` and then `{name: "Gina", age: 5}` can both be created, the index still lists as failed, and `age: 5` returns all four documents. Switching the active version back to the first one while the index lists as failed rebuilds the index from the old values: it lists as completed (`Status` 3, empty `Reason`) and `Users(filter: {age: {_eq: 20}})` returns `Andy` through 1 index fetch. A migration that keeps the values distinct (an `increment` lens adding 5) leaves the index completed and used (`age: 25` returns `Andy` through 1 index fetch). A new document at age 25 is rejected without being stored: a scan still returns only Andy at 25 and John at 35. Andy’s old age 20 is free for Sam, and Jane can use the distinct age 26. Both new owners can be found by age.

# `defra.view.unique_clash`: A lensed view whose items share a unique value

- **Parents:** ["go.view"]
- **Scenarios:** ["view::simple::with_unique_index::view_materialized_transform_giving_two_items_one_unique_value", "view::simple::with_unique_index::view_transform_giving_two_items_one_unique_value"]

A view's items are not indexed, so a unique index a view declares refuses nothing: with `User { name: String }` holding `John` and `Fred`, a view `UserView { name: String, age: Int @index(unique: true) }` over `User { name }` whose `set-default` lens sets `age` to 23 returns both items for `UserView(filter: {age: {_eq: 23}})`, whether or not the view is materialized, and `RefreshViews` succeeds. A materialized view's cache holds every field the view declares, including fields only its lens produces, so the materialized view returns `age: 23` for both items as the non-materialized one does.

# `defra.view.add_checks`: Every client adds a view through the same checks

- **Parents:** ["go.view"]
- **Scenarios:** ["view::simple::with_policy::add_view_with_an_unknown_policy_fails_and_creates_no_view", "view::simple::with_multiple_sources::add_view_with_two_source_selections_fails_and_creates_no_view"]

`AddView`, `RefreshViews` and the downsample GC answer the same through the embedded node, FFI, the CLI, the embedded node's HTTP server and the HTTP server `defradb start` runs. `AddView` checks, in this order, and stops at the first refusal: the caller holds `add-view`; the SDL parses against the known collections, those the transaction created included, and the view settings' directives in it are valid and on views (`view SDL parse error: <reason>`, a directive refusal as `view SDL parse error: <refusal>`, `defra.view.settings.directive_refusals`); the source query parses and selects exactly one source (`view query parse error: <reason>`, `invalid view query: no selections found`, `invalid view query: multiple selections found`); a lens CID, when given, is not blank (`cid too short`); no view field is a chunk; on a node with document ACP, each `@policy` names a policy and resource the node holds (`schema policy validation error: policyID specified does not exist with acp` for an unknown policy); and the acting identity is a DID (`malformed acting identity: <reason>`). In the write transaction it validates each downsample definition (`invalid downsample definition: <reason>`). It then resolves each lens (a lens CID the node holds no lens for fails with `lens CID not found: <cid>`) and checks each of its modules' scope declarations, in pipeline order: a `shared_state` outside `0`, `1` and `2` (`defra.view.grouping.invalid_shared_state`), then an Fn module without a `group` export (`defra.view.grouping.missing_group`); a lens that mixes Fn into an All net scope is accepted with a logged warning (`defra.view.grouping.fn_mix_warning`). It then, in one transaction, creates every view of the SDL, adds an index on `_docID` to the sources of each All-scope view that lack one (`defra.view.grouping.docid_index`) and bootstraps the downsamples (`bootstrap downsample collections error: <reason>`), or does none of it (`create view collection error: <reason>`), and builds the stored views once that commit lands (`refresh materialized views error: <reason>`), each build listed as an action (`defra.view.status.build_action`): no view is built inside the transaction that adds it (`defra.view.atomic_materialization`). `RefreshViews` checks `refresh-view` and fails with `refresh materialized views error: <reason>`; the GC checks `gc-view`; the view listing checks `list-view`.

# `defra.view.add_checks.acp_cleanup.storage_failure`: An unwritable cleanup marker returns its error

- **Parents:** ["defra.view.add_checks"]
- **Scenarios:** ["access::external_view_stale_cleanup::an_unwritable_cleanup_tombstone_returns_its_error_without_spinning"]
- **Scope:** "crate test: testo clients cannot inject persistent private ACP cleanup tombstone write failures"

When the waiter cannot write the tombstone for a released cleanup claim, AddView returns the storage error through recovery. It does not retry the unchanged marker indefinitely, and cleanup retains any obligation it cannot finish. The injected failure answers `view cleanup tombstone write failed`.

# `defra.view.add_checks.acp_cleanup.live_recovery`: A landed live view is visible without restart

- **Parents:** ["defra.view.atomic_materialization.actions.indeterminate"]
- **Scenarios:** ["access::external_view_cleanup::an_unknown_commit_of_a_live_view_restores_its_catalog_entry"]
- **Scope:** "crate test: testo clients cannot suppress commit callbacks and lose a commit answer"

When a live AddView commit lands without its reply or catalog callbacks, the retired standalone cleanup obligation proves it landed. Recovery reloads the catalog before returning the original indeterminate error, even though no refresh action exists. A reload failure is reported without undoing the landed registration.

# `defra.view.add_checks.acp_cleanup.partial`: A failed AddView undoes the registrations it created

- **Parents:** ["defra.view.add_checks"]
- **Scenarios:** ["access::external_view_cleanup::a_view_list_refused_part_way_undoes_the_registrations_before_it", "access::external_view_cleanup::a_request_bound_add_view_keeps_its_delegation_for_cleanup", "access::external_view_cleanup::a_lost_registration_answer_undoes_every_object_the_provider_holds", "access::external_view_cleanup::a_refused_view_registration_does_not_undo_a_same_actor_registration_from_a_twin", "access::external_view_cleanup::a_partial_twin_keeps_only_the_object_its_view_uses", "access::external_view_retry::an_owned_registration_survives_a_cleanup_wait_until_failure", "access::external_view_snapshot::discarding_an_explicit_add_view_undoes_its_registration", "access::external_view_snapshot::committing_an_explicit_add_view_keeps_its_registration", "access::external_view_outcome::a_legacy_view_attempt_survives_a_miss_but_accepts_its_exact_handoff", "access::external_view_outcome::a_deleted_worker_handoff_is_retired_from_its_durable_db_receipt_after_reopen", "access::external_view_outcome::a_live_view_keeps_unattributed_cleanup_owed_without_a_refresh_action", "access::external_view_outcome::explicit_view_abort_keeps_cleanup_owed_if_the_provider_cannot_undo_it"]
- **Scope:** "crate tests in crates/database/db/tests/access/external_view_cleanup.rs, external_view_retry.rs, external_view_snapshot.rs and external_view_outcome.rs: testo clients cannot inject these external ACP and transaction-cleanup faults or seed a legacy private recovery checkpoint"

Cleanup uses provider evidence that identifies the registrations created by this AddView, not the creator DID or an error's failure index. An object the provider attributes to this request is owed cleanup unless a committed view now uses it. A provider that registers the first view and refuses the second, or one that applies the whole list and loses the answer, must clean up all of this request's registrations when its evidence and cleanup authority are available. A same-creator twin's registration is not evidence of this request's creation and must not be removed on that basis. A request-bound delegation reaches the provider as request-bound for both the registration and the cleanup that undoes it.

Waiting for cleanup invalidates prepared provider answers, not the request's record of objects it registered. If a later provider check skips an already-owned object and the request then fails, that earlier registration is still undone. If settling a stale cleanup marker fails, AddView returns that storage error through its recovery path rather than repeatedly retrying the unchanged marker; cleanup keeps its durable obligation.

When an explicit AddView statement succeeds, its transaction owns the prepared registrations until commit. Discarding or aborting that transaction undoes its registrations unless a committed view uses them. Committing keeps those registrations.

Every external AddView registration records its cleanup obligation before the provider call, including live-only and explicit AddView without a refresh action. A provider result without attribution keeps the corresponding obligation, and a failed cleanup does not clear it. Live autocommit retires the obligation with the view commit; an explicit commit retires it from a commit callback, so losing that callback does not lose the obligation.

# `defra.view.add_checks.acp_cleanup.twin`: Cleanup cannot take an object from a committed twin AddView

- **Parents:** ["defra.view.add_checks"]
- **Scenarios:** ["access::external_view_cleanup::a_losing_add_view_keeps_the_object_its_committed_twin_uses", "access::external_view_cleanup::a_twin_add_view_started_during_cleanup_keeps_its_object", "access::external_view_cleanup::a_stale_cleanup_claim_does_not_hang_the_next_add_view", "access::external_view_retry::a_provider_answer_from_before_cleanup_is_checked_again_before_commit", "access::external_view_generations::a_legacy_tombstone_cannot_make_a_delayed_owner_answer_current", "access::external_view_generations::a_view_cleanup_generation_is_not_reused_after_reopening_the_store"]
- **Scope:** "crate tests in crates/database/db/tests/access/external_view_cleanup.rs, external_view_retry.rs and external_view_generations.rs: no testo client orders a second AddView between cleanup's catalog read and provider unregistration"

An AddView writes a per-view ACP registration claim in the transaction that defines the view. Cleanup changes the same claim to `cleaning` only after a validated catalog scan shows no active view uses the object. A twin AddView that races the claim conflicts, waits for cleanup to finish, registers the object again, and commits its own claim. A finished cleanup leaves a tombstone that makes the next AddView check the provider again, and an unreachable claim left by a stopped process is settled as a tombstone rather than waited on forever. Cleanup therefore never unregisters an object a committed twin depends on.

Cleanup generations come from the engine's durable allocator and do not repeat after the store is reopened. Their encoding is distinct from legacy process-local tokens, so an old tombstone cannot match a new cleanup. A delayed provider answer is checked again after cleanup even if it observed a legacy tombstone before the call. Prepared inputs retain only the latest answer for each requested schema list, without forgetting registrations the request owns.

# `defra.view.atomic_materialization`: A stored view is built once the statement that adds or refreshes it commits

- **Parents:** ["go.view", "go.txn.definitions"]
- **Scenarios:** ["txn::view_materialization::add_view_builds_from_the_callers_pending_writes", "txn::view_materialization::refresh_replaces_the_cache_at_the_statement_and_can_be_discarded", "txn::view_materialization::downsample_bootstrap_sees_a_source_created_in_the_transaction", "txn::view_materialization::explicit_refresh_conflict_preserves_the_newer_cache", "txn::view_materialization::a_downsample_added_in_the_transaction_checks_its_later_source_writes"]

`AddView` bootstraps downsample windows from the caller's transaction, including its prior writes. A later write in the same transaction to the source of a downsample that transaction added is checked against that downsample as it is after commit: a sample in a bucket the bootstrap closed is refused with `late data is not accepted for downsample source '<source>': timestamp '<time>' falls in closed bucket '<bucket>'`, and a sample in a later bucket is accepted. Neither `AddView` nor `RefreshViews` builds a stored view in the caller's transaction: a build runs after the commit, a page per transaction of its own (`defra.view.generation`), so no build is bounded by what one transaction can hold. An autocommit `AddView` commits the views, their build actions and their ACP registrations together, and their builds start once that commit lands; an autocommit `RefreshViews` starts its builds and returns once they complete (`defra.view.refresh`). In an explicit transaction, a stored view the transaction added returns nothing to the transaction's later statements, and one it refreshed returns what it returned before; `RefreshViews` checks its selection and permission there (`defra.view.atomic_materialization.actions.refusal`) and returns at once. The builds an explicit transaction's `AddView` and `RefreshViews` statements ask for start once it commits, each listed as an action from then on; a transaction that is discarded, or whose commit fails, starts none. Autocommit conflicts retry the whole operation from fresh reads; explicit commit conflicts are returned to the caller as a transaction conflict. This deliberately diverges from Go, which builds the view in the caller's transaction, so a later statement of the transaction reads its output.

# `defra.view.atomic_materialization.downsample_lifecycle`: Source writes follow the live staged downsample

- **Parents:** ["defra.view.atomic_materialization"]
- **Scenarios:** ["txn::view_materialization::downsample_lifecycle::patching_a_downsample_off_stops_checking_source_writes", "txn::view_materialization::downsample_lifecycle::patching_a_downsample_back_on_checks_source_writes", "txn::view_materialization::downsample_lifecycle::deleting_a_staged_downsample_stops_checking_source_writes", "txn::view_materialization::downsample_lifecycle::deleting_a_renamed_staged_downsample_stops_checking_source_writes", "txn::view_materialization::downsample_lifecycle::deactivating_a_staged_downsample_stops_checking_source_writes", "txn::view_materialization::downsample_lifecycle::uncaching_a_staged_downsample_keeps_checking_source_writes"]

Within one explicit transaction, source writes use the latest active definitions of downsamples the transaction created. Patching the downsample directives off, deleting the view, or setting `IsActive` to false stops enforcing that view's source-write rules. A value-only update to its source is then allowed. Patching the directives back on restores the check and its `downsample source '<source>': '<time field>' and '<value field>' must be updated together` error. Cache invalidation, including creating an index on the staged view, keeps the current definition and its closed buckets: a write into a bucket the bootstrap closed still fails with `late data is not accepted for downsample source '<source>'`. Rolling back a statement restores the staged definitions along with the collection cache.

# `defra.view.atomic_materialization.failure`: A failed bootstrap restores the statement, and a failed build keeps serving

- **Parents:** ["defra.view.atomic_materialization"]
- **Scenarios:** ["txn::view_materialization::failed_autocommit_refresh_keeps_the_previous_cache", "txn::view_materialization::failed_refresh_in_txn_keeps_the_cache_and_earlier_writes"]

A downsample bootstrap error, or a refusal before any build starts, leaves the previous definitions and stored output intact, and in an explicit transaction it does not undo earlier successful statements. A build fails after the commit that started it, so it never undoes that commit: the view keeps serving what it served, and the failure is recorded on the build's action (`defra.view.generation.failed_build`).

# `defra.view.atomic_materialization.actions`: View build actions report independent outcomes

- **Parents:** ["defra.view.atomic_materialization"]
- **Scenarios:** ["txn::view_materialization::autocommit_add_view_completes_its_refresh_action", "txn::view_materialization::failed_refresh_in_txn_leaves_a_visible_action", "txn::view_materialization::failed_autocommit_add_view_leaves_a_visible_action", "collection::refresh::list_actions::refresh_collection_list_action_records_error_against_refresh_action"]

Build action records are visible outside the caller's transaction. A build reports IN_PROGRESS while it runs, clears its record when it completes, and keeps its error (including `collection not found`) as ERRORED when it fails (`defra.view.status.build_action`). An autocommit `AddView` writes one action record per stored view in the transaction that adds the views, the same records across all its attempts, so a view and its action exist together; COMPLETED is published when the build completes, not when the `AddView` commits. An autocommit `RefreshViews` registers every selected view's action before it starts their builds; if it cannot register them all, no new action records are published. In an explicit transaction the actions of its `AddView` and `RefreshViews` statements are written when it commits; discarding the transaction leaves every action as it was. A terminal failure after registration keeps an ERRORED action without publishing COMPLETED.

# `defra.view.atomic_materialization.actions.refusal`: A refused refresh preserves its previous action

- **Parents:** ["defra.view.atomic_materialization.actions"]
- **Scenarios:** ["txn::view_materialization::a_refused_inactive_refresh_preserves_the_previous_action", "view::ops::a_refused_inactive_selection_keeps_the_previous_action_record"]

Refresh validates its selector and the caller's refresh permission before claiming any action, in the transaction that claims it. An inactive selection still returns `refreshing inactive collection version <version> is not supported: the view cache is rebuilt from the active schema, so it would not hold the requested version`. A refused selector or permission check leaves every previous action status and reason unchanged, because the request never began a build.

# `defra.view.atomic_materialization.actions.registration_failure`: A build whose registration fails is listed as failed

- **Parents:** ["defra.view.atomic_materialization.actions", "defra.view.status.build_action"]
- **Scenarios:** ["txn::view_statement::a_build_whose_registration_fails_is_listed_errored"]
- **Scope:** "crate tests in crates/database/db/tests/txn/view_statement.rs: testo cannot make the store refuse the allocation that numbers a build's batch"

An autocommit `AddView` and an explicit transaction's `RefreshViews` write the action records of the builds they ask for, IN_PROGRESS, in the commit that asks for them. When registering such a build fails after that commit (the batch that would own it cannot be allocated, a storage error, another build or a recovery batch holding the view's action), the build never starts, and its action is listed with `Status` 2 (`ERRORED`) and the registration's error as `Reason`, never left IN_PROGRESS; an `AddView` waiting on the build fails with `refresh materialized views error: <reason>`. A view whose follow-up build is queued behind it is left to that follow-up (`defra.view.refresh.all_scope_follow_up`), an action a recovery batch or a running build holds is left to it, and so is a view-only peer's switch, whose action is its switch's to settle (`defra.view.sync.view_only.switch_status`). The next build of the view clears the failure (`defra.view.status.build_action`).

# `defra.view.atomic_materialization.restart`: A committed build that no process started runs after a restart

- **Parents:** ["defra.view.atomic_materialization"]
- **Scenarios:** ["txn::view_statement::a_committed_refresh_nobody_started_is_built_after_a_restart", "txn::view_statement::a_build_a_stop_ended_is_built_after_a_restart"]
- **Scope:** "crate tests in crates/database/db/tests/txn/view_statement.rs: testo cannot stop a node between a commit and the start of the builds it asked for"

The builds a commit asks for are handed to the node in memory once it lands. When the node stops before such a build starts, or registering the build and then marking it failed both fail, its action record stays IN_PROGRESS with no batch owning it. The next time the node starts, it builds every active stored view that has such a record, one whose `Subject` names a definition, as it builds one whose build a restart interrupted (`defra.view.generation`); the build takes the record over and clears it when it completes. A build that the node had registered when it stopped, and that had written nothing yet, is built again too: its record, which the restart first marks ERRORED with `view execution was interrupted before its outcome could be recorded`, is taken over the same way. The node finds these records in the read-only snapshot that finds the views owing a build, so the check writes nothing and conflicts with nothing. A view-only peer's switch has such a record too; at a restart it goes on as the switch it was, its action unchanged, even when the node has since added the collections it was missing (`defra.view.sync.view_only.switch_status`).

# `defra.view.add_checks.acp_cleanup.explicit_snapshot`: An explicit AddView does not wait on its own snapshot

- **Parents:** ["defra.view.add_checks.acp_cleanup.twin"]
- **Scenarios:** ["access::external_view_snapshot::an_explicit_add_view_returns_when_its_snapshot_holds_a_cleanup_claim"]
- **Scope:** "crate tests in crates/database/db/tests/access/external_view_snapshot.rs: no testo client can seed an external ACP cleanup claim inside a caller-owned transaction snapshot"

An AddView whose explicit transaction snapshot holds a cleanup claim returns the typed cleanup error `view ACP cleanup is in progress; retry the transaction after cleanup completes`. It does not wait and retry the unchanged snapshot, and never requests provider registration while that claim is visible. The failed statement leaves no view or registration and restores its savepoint, so the caller can still commit its earlier statements. Autocommit can wait and try a fresh transaction.

# `defra.view.atomic_materialization.actions.indeterminate`: An uncertain AddView does not leave an unfinished refresh action

- **Parents:** ["defra.view.atomic_materialization.actions"]
- **Scenarios:** ["access::external_view_cleanup::an_add_view_whose_commit_is_unknown_keeps_its_registration", "access::external_view_cleanup::an_add_view_whose_commit_did_not_land_ends_its_refresh_action", "access::external_view_cleanup::a_refresh_whose_commit_landed_leaves_no_failed_action", "access::external_view_outcome::a_landed_add_view_is_not_failed_when_its_action_read_fails", "access::external_view_outcome::an_unlanded_add_view_settles_when_its_action_read_fails", "access::external_view_outcome::a_landed_refresh_is_not_failed_when_its_action_read_fails", "access::external_view_outcome::an_unlanded_refresh_settles_when_its_action_read_fails", "access::external_view_outcome::a_landed_add_view_reports_completion_without_commit_callbacks", "access::external_view_outcome::a_landed_refresh_reports_completion_without_commit_callbacks", "access::external_view_outcome::a_replaced_or_older_journal_cannot_forget_a_released_view_attempt", "access::external_view_outcome::an_unlanded_add_view_recovers_after_both_outcome_paths_fail", "access::external_view_outcome::an_unlanded_refresh_recovers_after_both_outcome_paths_fail", "access::external_view_outcome::a_landed_add_view_recovers_after_both_outcome_paths_fail", "access::external_view_outcome::a_landed_refresh_recovers_after_both_outcome_paths_fail", "access::external_view_outcome::view_maintenance_leaves_a_live_action_batch_alone", "access::view_outcome_delivery::embedded_recovery_reaches_a_batch_behind_four_active_leases", "access::view_outcome_delivery::a_landed_acknowledgment_with_a_lost_reply_does_not_repeat_completion", "access::view_outcome_delivery::an_acknowledgment_failure_does_not_publish_a_second_completion", "access::view_checkpoint_failure::a_failed_initial_refresh_checkpoint_settles_the_action", "access::view_checkpoint_failure::a_failed_registration_plan_cancellation_settles_the_action", "access::external_view_outcome::an_add_view_without_a_document_acp_provider_builds_what_landed"]
- **Scope:** "crate tests in crates/database/db/tests/access/external_view_cleanup.rs, external_view_outcome.rs, view_outcome_delivery.rs and view_checkpoint_failure.rs: testo cannot inject lost commit answers and action-state read failures, recovery leases and acknowledgment failures, or replace a private provider journal while retaining the database checkpoint. The checkpoint and cancellation cases are internal storage-fault tests using private injection inaccessible to testo. Client-visible action lifecycles are tested in testo under the parent requirement."

No `AddView` commit holds a build, so an `AddView` whose commit answers indeterminate is settled as a live `AddView` is (`defra.view.add_checks.acp_cleanup.live_recovery`): its retired standalone cleanup obligation proves the commit landed, so the view, its build actions and its ACP registration stay and its builds run; an obligation still present means it did not land, and cleanup removes the ACP registration, with no action record left behind. An `AddView` that held no obligation, on a node with no document ACP provider, or whose read of its obligation fails, cannot tell: it reloads the collection cache from durable state and builds the stored views that landed, so none is left with an IN_PROGRESS build nobody runs; when nothing landed there is nothing to build. A failed read keeps the obligation and its ACP cleanup for recovery. When the commit that completes a build, or that starts a `RefreshViews` build, answers indeterminate, its durable action record decides whether it landed. When the record is gone, the commit that deleted it landed, so the new output is served. When the record is still present, that commit did not land; cleanup changes the action to ERRORED, never leaving IN_PROGRESS work nobody is doing.

A transient failure reading that outcome is not evidence of a failed commit. Both operations must resolve the actual durable outcome: a landed commit must not acquire an ERRORED record, and an unlanded one must still settle its action. It undoes its own ACP registration once the evidence shows the registration was this attempt's; until then that cleanup stays owed, after a restart too.

A failed initial refresh checkpoint or registration-plan cancellation must also reconcile the existing refresh action, rather than leave it IN_PROGRESS with no execution responsible for it. If reconciliation cannot finish, the durable obligation remains available for recovery.

If both the outcome read and its reconciliation transaction fail, the durable batch remains owed. Once storage recovers, node maintenance can settle the action, including after restart, without taking an active request's lease or letting a new execution reuse the unsettled action keys. When the interrupted request's error was not recorded, an unlanded action retains `view execution was interrupted before its outcome could be recorded`. ACP cleanup is separate from that status: the batch records ownership information before attempting materialization. A provider call whose receipt was lost remains unresolved unless evidence identifies this attempt's registration. Provider cleanup still requires authority for the exact command; neither a matching owner DID nor an unsupported unregister operation proves cleanup.

When an indeterminate commit landed without dispatching its commit callbacks, both operations restore the collection cache from durable state before publishing COMPLETED for every recovered action, including when the first outcome read fails. A missing durable action record must not silently suppress completion events. A failed cache reload does not announce completion or undo the landed operation.

# `defra.view.refresh.by_id`: Refresh one materialized view by ID

- **Parents:** ["go.view"]
- **Scenarios:** ["view::simple::refresh_selectors::refresh_by_collection_and_version_id_updates_only_the_patched_view"]

After a patch, a materialized view's collection ID and active version ID are
different. Refreshing by `collection_id` alone or by `version_id` alone with
the corresponding ID updates only that view to the source rows at refresh
time. Another view of the same source keeps its previous rows, and neither
view reflects later source writes until refreshed.

# `defra.view.related_fields`: A view's related documents answer what was asked

- **Parents:** ["go.view"]
- **Scenarios:** ["view::one_to_many::related_fields::renamed_fields_of_related_documents_answer_under_their_new_names", "view::one_to_many::related_fields::related_documents_answer_only_what_was_asked", "view::one_to_many::related_fields::a_related_document_selected_twice_answers_both_selections", "view::one_to_many::related_fields::a_field_a_related_type_does_not_have_is_refused", "view::one_to_many::related_types::types_that_point_at_each_other_refuse_a_field_they_do_not_have", "view::one_to_many::related_types::a_collection_as_related_type_answers_the_names_the_source_gives", "view::one_to_many::related_types::a_value_given_under_the_name_of_a_relation_is_answered", "view::one_to_many::related_types::a_relation_given_the_name_of_another_keeps_its_type", "view::one_to_many::related_types::a_relation_the_source_renames_refuses_a_field_it_does_not_have", "view::one_to_many::related_types::a_view_whose_source_names_a_missing_field_still_answers", "view::one_to_many::related_types::a_related_document_answers_the_typename_its_source_selects"]
- **Scope:** "all Rust clients"

At any depth, the related documents of a live or materialized view answer the fields a query selects and no others, each under the name the query gives it: `{ AuthorView { books { title: name } } }` answers `title`. Selecting a field the related type does not have fails with `Cannot query field "pages" on type "BookView".`, as on a collection. When the related type is itself a collection, `books: [Book]`, the names the view's source gives its fields are answered too: `heading` for a source `books { heading: title }`. Below `house` for a source `books { house: publisher { name } }` the fields of `Publisher` may be asked for, and any other is refused. That holds too when the new name is the name of another relation: `publisher: author { name }` has the fields of `Author`. Only the query a client sends is checked: a view whose stored source names a missing field keeps answering its other fields.

# `defra.view.refresh.atomic_cache`: Replace a materialized cache atomically

- **Parents:** ["defra.view.refresh"]
- **Scenarios:** ["view::simple::refresh_atomic::failed_refresh_preserves_previous_rows", "view::simple::refresh_atomic::refresh_replaces_previous_rows"]

A materialized view continues serving its previous rows until a refresh
publishes the complete replacement. A smaller result removes obsolete rows,
and a result with no rows empties the cache. If the source
collection `ReceiptSource` has been removed, refresh fails with `failed to execute view query: collection not found: ReceiptSource`
and leaves the previous rows visible.

Concurrent refreshes of one view never publish out of order: while a
build of the view's active definition runs, a refresh of a view that is not All
scope joins that build (`defra.view.refresh.join`), and a refresh of an
All-scope view never joins it but waits for one follow-up build, shared by every
refresh called meanwhile (`defra.view.refresh.all_scope_follow_up`), so one build
runs at a time and each publishes a source state no older than the one before
it. A failed build publishes nothing and is listed as `ERRORED` with its error
as `Reason` (`defra.view.status.build_action`). A refresh whose build an activation or a
truncate of the view abandons fails with an error naming it
(`defra.view.refresh`).

# `defra.view.query_arguments`: Views retain and apply the arguments of their source query

- **Parents:** ["go.view"]
- **Scenarios:** ["view::query_arguments::view_top_level_arguments_are_stored_and_applied", "view::query_arguments::view_nested_relation_arguments_are_stored_and_applied", "view::query_arguments::view_aggregate_target_arguments_are_stored_and_applied", "view::query_arguments::view_query_order_and_limit_reach_a_lens", "view::query_arguments::view_relation_within_relation_keeps_its_nested_fields", "view::query_arguments::view_group_window_is_applied_once", "view::query_arguments::view_relation_limit_applies_through_a_to_one_relation", "view::query_arguments::view_nested_relation_arguments_reach_a_lens", "view::query_arguments::view_relation_limits_apply_to_a_list_within_a_list", "view::selection_aliases::view_relation_selected_twice_fills_both_aliases"]

A view stores the source query's order, limit, offset, groupBy, filters, and nested selection arguments (`defra.view.stored_query`). Running the view applies them at every relation depth, including aggregate target filters, limits, offsets, ordering, and grouping. A selection given another name fills the view's field of that name, a relation or a `GROUP` as a plain field does, so `Author { worst: books(order: {rating: ASC}, limit: 1) { title } best: books(order: {rating: DESC}, limit: 1) { title } }` fills both `worst` and `best`. Source ordering reaches a lens in that order. Stored views (`ViewStorage` `Dagless` or `Materialized`) keep the same arguments after a refresh as `OnDemand` views do, and a relation within a relation keeps all of its selected fields. A view added before its arguments were stored cannot recover arguments that were discarded as `null`; it must be removed and added again.

# `defra.view.query.streaming_cache`: Query a materialized view a page at a time

- **Scenarios:** ["view::simple::streaming_cache::materialized_view_filters_orders_and_limits_a_large_cache", "view::simple::streaming_cache::a_view_orders_by_a_field_it_does_not_return", "view::simple::streaming_cache::a_materialized_view_query_reads_its_cache_a_bounded_page_at_a_time", "view::simple::streaming_cache::a_corrupt_materialized_view_cache_row_fails_the_query", "view::simple::streaming_cache::a_materialized_view_larger_than_one_page_returns_every_row_in_order", "view::simple::streaming_cache::a_per_pull_view_larger_than_one_page_returns_every_row_in_order"]
- **Scope:** "The corrupt-row case and the paging instrumentation run on an in-process node because no client write path can create a malformed cache row and no client configures a counting store."

A query of a stored view (`Dagless` or `Materialized`) reads its stored output, the serving generation's rows or view items (`defra.view.generation`), a bounded page at a time, with one storage boundary crossing per page, and applies its filter, order and limit without first collecting the whole cache. An ordered query without a limit buffers every matching row before sorting, so it may hold the whole cache when every row matches; an ordered query with a limit and offset retains at most `limit + offset` rows while scanning. A cached row that cannot be decoded fails the query with `materialized view '<view>' cache row <position> could not be decoded: <reason>` instead of disappearing from the result.

# `defra.wasm.collection_objects`: The wasm client returns Go-shaped collection version objects

- **Parents:** ["go.collection_version"]
- **Scenarios:** ["collection_js_tests::a_plain_collection_is_gos_js_object", "collection_js_tests::relation_kinds_are_gos_object_kinds", "collection_js_tests::every_optional_value_is_gos_encoding", "collection_js_tests::index_kinds_are_gos_kind_descriptions", "collection_js_tests::every_vector_algorithm_keeps_its_parameters", "collection_js_tests::only_a_dagless_collection_says_it_is_dagless", "client::tests::test_get_collections_returns_gos_js_collection_objects"]
- **Scope:** "wasm client only; this requirement is exempt from testo because no testo client runs the published browser client, and the serializer and real JavaScript object are checked by crate tests"

The browser client's `getCollections()` returns data-only `client.CollectionVersion` objects with the JavaScript shape Go produces by `json.Marshal` on the untagged struct. This is deliberately different from Go's `getCollections()`, which returns collection handles with methods. The wasm client returns the same version-object shape Go uses in `addCollection` and `version` responses. Its keys are, in this order: `Name`, `VersionID`, `CollectionID`, `CollectionSet`, `Query`, `PreviousVersion`, `Fields`, `Indexes`, `EncryptedIndexes`, `Policy`, `IsActive`, `ViewStorage`, `ViewHeadMerge`, `ViewSourceRetention`, `IsBranchable`, `IsEmbeddedOnly`, `IsPlaceholder`, `VectorEmbeddings`, and no others, except that a `@dagless` collection, which Go doesn't have, also carries `IsDagless`, `true`, after `IsBranchable`. An unset `CollectionSet`, `Query`, `PreviousVersion` or `Policy` is `null`, never missing or `undefined`. `ViewStorage`, `ViewHeadMerge` and `ViewSourceRetention` are strings naming the value (`"Materialized"`, `"Off"`, `"NoHistory"` on a collection that is not a view), in place of Go's boolean `IsMaterialized`: a deliberate divergence from Go's shape (`defra.view.settings.storage.wire`). Each entry of `Fields` has the keys `FieldID`, `Name`, `Kind`, `Typ`, `RelationName`, `IsPrimary`, `DefaultValue`, `Size`, in that order. `Kind` is the scalar kind's number (`Int` is `4`, `String` is `11`, `[Float32!]` is `9`) or, for a relation, `{"Array": false, "CollectionID": "<id>"}` or `{"RelativeID": "<id>", "Array": true}`. `Typ` is the CRDT type's number (`0` none, `1` lww, `4` pncounter, `5` pcounter), not its name. `RelationName` and `DefaultValue` are `null` when unset. Integer defaults use JavaScript Number with the same rounding as parsing the Go JSON response, including integers outside the safe-integer range. Each entry of `Indexes` is `{Name, ID, Fields, Kind, KindDescription, Unique}`, with `Kind` `0` and `KindDescription` `{Unique}` for an ordered index, and `Kind` `1` and `KindDescription` `{Fields, Algorithm, Metric, Dimensions}` plus the selected algorithm's `HNSW`, `IVFPQ`, `IVFFLAT`, `SSG` or `DISKANN` block for a vector index. Unselected algorithm blocks are absent, and `Fields` there is the list of field names. `Policy` is `{ID, ResourceName}`, `CollectionSet` `{CollectionSetID, RelativeID}`, `PreviousVersion` `{SourceCollectionID, Transform}`, `Query` `{Query, Transform}`, each `Transform` `null` when unset. A wasm client is not a testo client, so the shape is checked by the crate's native unit tests over the serializer and a browser test over the JavaScript object.

# `defra.wasm.schema_introspection`: The browser build omits schema introspection

- **Parents:** ["defra"]
- **Scenarios:** ["runner::browser_introspection_tests::the_browser_build_keeps_root_typename_and_omits_schema_introspection", "runner::browser_validation_tests::documents_are_validated_before_inclusion_or_selection", "runner::browser_validation_tests::known_fragment_types_in_unselected_operations_remain_valid", "runner::browser_validation_tests::directive_defaults_do_not_replace_supplied_invalid_values", "runner::browser_validation_tests::skipped_fragments_do_not_hide_included_occurrences", "runner::browser_validation_tests::fragment_depth_is_independent_of_commit_field_nesting", "runner::browser_validation_tests::each_operation_must_use_its_own_variables", "runner::browser_validation_tests::variable_references_require_unique_local_declarations", "runner::browser_validation_tests::schema_fragments_keep_the_exact_disabled_response", "runner::browser_validation_tests::only_selected_ordinary_operation_consumes_fragment_depth", "runner::browser_validation_tests::browser_root_width_counts_included_fragment_fields", "runner::browser_validation_tests::unselected_operations_still_validate_directive_arguments_and_meta_field_shapes", "runner::browser_validation_tests::unselected_meta_fields_validate_variable_positions", "runner::browser_validation_tests::unmodeled_roots_are_refused_as_natively", "runner::introspection::tests::shared_fragments_are_expanded_once", "query_parse::variable_position_tests::commit_positions_match_the_native_schema", "query_parse::variable_position_tests::inline_array_comparisons_keep_the_native_scalar_types", "query_parse::variable_position_tests::journal_entry_directives_keep_the_native_boolean_position", "runner::browser_validation_tests::registered_fragment_conditions_match_native", "query_parse::variable_position_tests::undeclared_relation_ids_do_not_invent_positions", "query_parse::schema_names::tests::browser_input_names_match_native_registration", "client::tests::browser_fragment_schema_metadata_is_preserved", "runner::browser_validation_tests::duplicate_fragments_are_rejected_before_depth_analysis", "runner::browser_validation_tests::document_guards_validate_hidden_fields_and_fragment_conditions", "runner::browser_validation_tests::typename_directive_validation_is_a_documented_browser_exception", "runner::browser_validation_tests::non_composite_fragment_condition_precedes_parent_compatibility", "runner::browser_validation_tests::scalar_children_cannot_hide_in_skipped_or_unselected_selections", "runner::browser_validation_tests::operation_names_are_unique_before_selection", "runner::browser_validation_tests::directives_are_checked_before_inclusion_and_selection", "runner::browser_validation_tests::empty_operation_name_and_supplied_variables_follow_the_declaration", "query_parse::variable_position_tests::cyclic_sets_keep_their_own_variable_positions", "query_parse::variable_position_tests::chunk_and_delimited_selectors_keep_native_variable_positions", "query_parse::variable_position_tests::colliding_selector_names_keep_their_argument_context"]
- **Scope:** "wasm client only; no testo client runs the browser build. Native feature-off query tests and a focused real-browser test cover the behavior."

Native introspection additionally checks duplicate and missing arguments, literal argument types, overlapping fields and non-input variable declarations. Browser validation does not guarantee these checks for fields in documents routed through browser introspection, including ordinary fields in unselected operations.

The browser build executes ordinary GraphQL queries and returns `Query` for a root `__typename` field, including under an alias. It omits `__schema` and `__type`; either fails with `introspection error: GraphQL schema introspection is not available in the browser build`. A document that mixes a root `__typename` with another root field is refused for the same reason. Native CLI, FFI and HTTP builds keep introspection enabled by default and retain their Go-compatible output and integration coverage.

Fragment references and type compatibility are validated throughout an introspection document before selecting an operation or applying `@skip` and `@include`. Skipped and unselected selections cannot hide an undefined or incompatible fragment. `Signature` remains a valid fragment type. A `__typename` field accepts neither arguments nor child selections. A Boolean directive variable uses its default only when absent; a supplied null or non-Boolean value is refused. Fragment nesting counts spreads and inline fragments, not fields. Each depth-checking pass summarizes each shared fragment body once; execution expands an included body at most once per operation. A skipped occurrence does not suppress a later included one. Ordinary variable positions, including array filters and directives below journal entries, keep native types.

Before analyzing fragment depth, the browser rejects duplicate fragment definitions with `introspection error: fragment <name> is defined twice`, even if the duplicate introduces a cycle. This applies to both introspection and ordinary queries that validate variable positions. The feature-off regression is `runner::browser_validation_tests::duplicate_fragments_are_rejected_before_depth_analysis`.

Registered enum and input type names are known fragment conditions, although they are not composite outputs and cannot be selected through fragments. Conditions inside unselected meta-field selections use the same collection definitions as ordinary selections. A relation-ID-looking filter name without a declared backing field does not invent a variable input position; the ordinary filter parser reports the absent field.

Ordinary queries check duplicate fragment names, cycles, and variable positions across operations, but only the selected operation consumes the execution fragment-depth budget. Browser introspection checks fragment depth across the whole document. Its selected operation also respects `max_query_width`: count included root fields, including fields reached through fragments, before inserting the response. Zero is unlimited; exceeding a positive limit reports `query exceeds maximum field width of <limit> at depth 1`.

The browser and native builds enforce the same root restrictions in selected and unselected operations alike. With no collections there is no `Mutation` root: any `mutation` operation fails with `introspection error: Schema is not configured for mutations.`, and `Mutation` is not a known fragment type. Before operation selection, the shared parser rejects `__typename` at the subscription root with `Cannot query field "__typename" on type "Subscription".`

Operation names are unique before ordinary or introspection routing: duplicates report `introspection error: operation <name> is defined twice`, including duplicate mutations when an unselected query contains `__typename`. Multiple fields within one uniquely named mutation remain valid. Ordinary query root fragments expand once per selection scope, after checking the selected operation's longest fragment path; a shared fragment cannot cause exponentially repeated root work or hide a deeper path. Meta-field arguments and nested directives retain their native variable positions even in unselected operations: `__type(name:)` expects `String!`, and `includeDeprecated` and directive `if` expect `Boolean!`.

Under root `_commits` and document `_version`, browser variable validation uses the native positions for commit aggregate selectors, CID and document-ID lists on grouped heads and links, and Boolean directives on signature fields. It also checks the integer positions of `limit` and `offset` in `COUNT(_version: ...)`; validating those positions does not make that selection executable.

Commit field-name filters supply variable positions only for `_eq` and `_neq` (String) and `_in` and `_nin` (lists of String). Position checking does not decide how other operators execute. A collection name cannot shadow a registered scalar filter input: with a collection named `NotNullInt`, an inline comparison on `[Int!]` still expects Int.

In a browser introspection document, a scalar or scalar-list field cannot have child selections, even in a skipped selection or an unselected operation. Apart from the existing `__typename` diagnostic, the error is `introspection error: Field "<field>" must not have a selection because it has no subfields.` A scalar without children and an object with children remain valid. Duplicate operation names fail with `introspection error: operation <name> is defined twice`, even when a different operation is selected. Distinct named operations remain selectable. The regressions are `runner::browser_validation_tests::scalar_children_cannot_hide_in_skipped_or_unselected_selections` and `runner::browser_validation_tests::operation_names_are_unique_before_selection`.

Executable directives are checked throughout a browser introspection document, before operation selection or inclusion. Unknown names fail with `introspection error: Unknown directive "<name>"`. A known directive at the wrong location fails with `introspection error: Directive "<name>" may not be used on "<LOCATION>"`. The `skip` and `include` directives remain valid on fields, inline fragments and fragment spreads.

An inclusion directive must have exactly one `if` argument, a Boolean literal or variable reference, even in an unselected operation. An invalid argument shape reports `@skip requires a boolean if argument` or the corresponding `@include` error. Supplied values and defaults are evaluated only for the selected operation. Schema meta-field output shapes participate in document validation, so a scalar such as `__Type.name` cannot have child selections even below an unselected `__type` field. These shapes do not make schema data available.

Both builds validate directives on `__typename` even in an unselected operation. The browser keeps its own diagnostics. Its schema metadata recognizes `Commit.status` as a leaf and `CommitStatus` as an enum.

Before selection, the browser rejects an unknown field on a parent whose output fields are fully known, an unknown argument on a known field, and an object field without subfields. The exact errors are `introspection error: Unknown field "<field>" on type "<parent>".`, `introspection error: Unknown argument "<argument>" on field "<field>" of type "<parent>".`, and `introspection error: Field "<field>" of type "<output>" must have a selection of subfields`. Incomplete output metadata alone does not prove a field is unknown. Fragment conditions must be composite types; a known enum such as `__TypeKind` is not a valid condition. A document that includes an anonymous operation alongside another operation reports `introspection error: document contains multiple operations`. A repeated inclusion directive at one location reports `introspection error: Duplicate directive "<name>"`; using the directive once at different locations remains valid. Regressions are `runner::browser_validation_tests::document_guards_validate_hidden_fields_and_fragment_conditions` and `runner::browser_validation_tests::typename_directive_validation_is_a_documented_browser_exception`.

Every variable declared in a browser introspection document must be used by its own operation, including references in nested arguments, directives, and transitively spread fragments. A skipped selection still counts; a reference only in another operation does not. An unused declaration fails with `introspection error: Variable "$<variable>" is not used`, with ` by operation "<name>"` appended for a named operation.

A variable name must be declared exactly once in the operation that uses it; shorthand operations have no declarations. Supplied values cannot declare variables. An undeclared reference fails with `introspection error: Variable "$<variable>" is not defined`, with ` by operation "<name>"` appended for a named operation. A repeated declaration fails with `introspection error: There can only be one variable named "$<variable>"`. The same name may be declared independently in separate operations.

Browser variable validation uses the native argument type for a relation into the current collection set, a parent collection's chunk embedding, and inline array selectors even when the collection or field name contains `__`. A mismatch reports `Variable "$<variable>" of type "<actual>" used in position expecting type "<expected>".` For example, a String cannot fill an inline count limit (Int), and a list of Strings cannot fill a Float32 embedding vector (`[Float32!]!`).

Browser inline selector members are typed by the collection, aggregation field and argument actually selected, even when the selector's generated name is also used by another collection or field. For example, with `A.b: [Int!]` and a collection `A__b`, the inline `A { SUM(b: {order: $o}) }` expects `Ordering`, while the root `SUM(A__b: {order: $o})` expects `[A__bOrderArg]`. Native introspection type names are unchanged.

A valid schema introspection selection using fragments on GraphQL introspection types (for example, `__Type`), or reaching a root meta field through fragments on `Query`, gets the same disabled-feature error as an equivalent selection written without fragments. Root-field gating inspects the selected operation before inclusion: a skipped root fragment cannot hide another root field. Selecting a separate operation with only root `__typename` still returns `Query`. The feature-off regression is `runner::browser_validation_tests::schema_fragments_keep_the_exact_disabled_response`.

A known non-composite fragment condition reports `introspection error: Fragment cannot condition non composite type "<type>"` before testing whether its parent is compatible. The error is the same whether a named fragment is defined before or after its spread.

# `defra.request.collection_set_introspection`: Relative relation IDs resolve within their collection set

- **Parents:** ["defra.request"]
- **Scenarios:** ["query::aggregate_introspection::relative_relation_ids_are_local_to_each_set"]

In native introspection, independent cyclic collection sets can reuse relative member IDs. The relation's output and its filter and order inputs name the collection from the source's own set, never the member of another set with the same ID.

# `defra.wasm.remote_embeddings`: The default browser build keeps provider-backed embeddings

- **Scenarios:** ["remote_embeddings::browser_generated_vectors_use_fetch", "remote_embeddings::lean_browser_refuses_generated_vectors_but_keeps_supplied_ones"]
- **Scope:** "wasm client only; no testo client executes the published browser artifact, so real browser tests cover the default and explicit feature-off builds; native behavior is unchanged"

The default browser build enables `embedding-http` and sends provider-backed embedding requests through the browser's fetch. A document whose vector is generated from its text stores and returns the provider's vector. A caller-supplied vector is kept without requesting another embedding. A lean browser build made with `--no-default-features` omits the provider client; generation fails with `remote embedding requests are not available in this build` without contacting the provider, retrying, or probing input limits, while caller-supplied vectors remain supported. Enabling `embedding-http` explicitly restores the client in that lean build. Native CLI, FFI and HTTP builds keep provider-backed embeddings enabled and unchanged.

# `defra.collection_version.merge_reindex_settlement`: Off-version merges settle their indexes after commit

- **Scenarios:** ["index::owed_reindex::off_version_merge_settles_indexes", "index::owed_reindex::off_version_merge_rebuilds_a_fulltext_only_index", "index::owed_reindex::maintenance_retries_a_failed_rebuild_without_another_schema_change"]

An off-version merge across a lens commits before rebuilding the active collection's indexes. At most one settlement rebuild runs per collection, and each turn attempts one token. A newer owed token re-arms maintenance rather than starting a parallel rebuild; completion clears only its own token. Failure does not fail the committed merge: debt survives, and periodic maintenance and reopening retry it. A unique-index clash records the failure and resets page progress, and automatic retries of that clash are spaced by at least one minute. Once settlement succeeds, indexed filters use the rebuilt index without another schema change or restart.

Even when the active version has only a full-text index, the merge owes a rebuild. After settlement, BM25 finds terms introduced by the lens and no longer finds terms it replaced. An encrypted index alone does not require this rebuild.

# `defra.collection_version.define.if_missing`: Adding collections only when they are missing

- **Parents:** ["go.collection_version.define"]

An app that keeps its data across restarts can add its schema on every start without listing its collections first. Adding collections takes an option to add them only if missing: `?if-missing=true` on `POST /api/v0/collections`, `--if-missing` on `defradb client collection add`, `add_collection_if_missing` on an embedded node (`Node`, `ScopedNode`, `TxnNode`), `if_missing: 1` in the C API's `DefraCollectionAddOptions`, and `addCollectionIfMissing` on the browser client. It works the same in an explicit transaction. Without the option nothing changes: an existing collection fails with `collection already exists. Name: <name>`, as in Go, which has no such option. A Go node has none of these.

A collection of the SDL exists when an active collection has its name. Its definition is the same when the active version and the SDL's version are equal after leaving out what the store or the collection's history assigns: version, collection, field and index IDs, the collection set, the previous version and the active flag. Fields, indexes, encrypted and full-text indexes, embeddings and `@chunk` fields are compared whatever their order, and a relation by the name of the collection it points to. Everything else must match exactly: each field's name, kind, CRDT type, relation name, primary side, `@default`, size and `@immutable`; each index's name, fields, directions, uniqueness and vector settings, including the ones a relation adds; `@policy`, `@branchable`, `@governed`, embeddings and `@chunk` settings. So an index added later with `index create` makes the definition different, and an SDL that describes a patched collection's current version is the same.

The primary side of a relation, and the index a one-to-one relation adds, follow from both of its sides. When the SDL leaves out the collection on the other side, the stored one's side is used.

# `defra.collection_version.define.if_missing.missing`: A missing collection is added

- **Parents:** ["defra.collection_version.define.if_missing"]
- **Scenarios:** ["collection_version::if_missing::a_missing_collection_is_added"]

With the option, a collection that does not exist is added exactly as without it, and the answer lists it.

# `defra.collection_version.define.if_missing.same`: A same collection is kept and returned

- **Parents:** ["defra.collection_version.define.if_missing"]
- **Scenarios:** ["collection_version::if_missing::a_same_collection_is_kept_and_returned", "collection_version::if_missing::a_same_collection_is_kept_in_a_transaction"]

With the option, a collection that exists with the same definition is left alone: no new version, its documents untouched. The answer lists its active version as if it had just been added, with its existing version ID. Field order and spacing in the SDL do not matter.

# `defra.collection_version.define.if_missing.different`: A different collection fails the add

- **Parents:** ["defra.collection_version.define.if_missing"]
- **Scenarios:** ["collection_version::if_missing::a_different_collection_fails_and_changes_nothing", "collection_version::if_missing::a_same_collection_is_kept_in_a_transaction"]

With the option, a collection that exists with a different definition fails the whole add with `collection already exists with a different definition. Name: <name>` (status 409 over HTTP), and nothing is added or changed. It is not migrated.

# `defra.collection_version.define.if_missing.partial`: Missing collections are added beside kept ones

- **Parents:** ["defra.collection_version.define.if_missing"]
- **Scenarios:** ["collection_version::if_missing::missing_collections_are_added_beside_a_kept_one", "collection_version::if_missing::a_kept_name_that_starts_with_a_new_one_does_not_change_its_identity"]

With the option, an SDL whose collections partly exist adds the missing ones and keeps the same ones, in one transaction. A new collection's relation to a kept one points to the kept collection. Its collection and version IDs are the ones it gets when it is added on its own beside the kept collections, also when a kept collection was patched and keeps an ID its SDL no longer parses to, and when a kept collection's name starts with the new one's, such as `AuthorContact` kept beside a new `Author`. The answer lists every collection of the SDL in the order an add without the option would.

# `defra.collection_version.define.if_missing.counterpart`: The other side of a relation may be left out

- **Parents:** ["defra.collection_version.define.if_missing"]
- **Scenarios:** ["collection_version::if_missing::a_collection_is_kept_without_the_other_side_of_its_relation"]

With the option, an SDL may define one stored collection and leave out the one its relation points to. The collection is the same when it is what it was when both were added: after `type Author { name: String book: Book @primary } type Book { name: String author: Author }`, adding `type Book { name: String author: Author }` alone keeps `Book`. An SDL that states another side still differs: `type Book { name: String author: Author @primary }` fails with `collection already exists with a different definition. Name: Book`.

# `defra.collection_version.define.if_missing.concurrent`: Two adds of a missing collection at once

- **Parents:** ["defra.collection_version.define.if_missing"]
- **Scenarios:** ["collection_version::if_missing::concurrent_adds_of_a_missing_collection_all_succeed", "collection_version::if_missing::a_transaction_that_loses_the_race_gets_the_conflict"]
- **Scope:** "a client cannot order the two commits, so which add loses, and what it meets then, is checked by the database tests in crates/database/db/tests/collection/if_missing/race.rs"

With the option, two adds of the same missing collection at once both succeed: one adds it, and the other decides again against it, keeping it when it is the same and failing with `collection already exists with a different definition. Name: <name>` when it differs. A collection the other add created, patched or deleted meanwhile counts as it is then, also for the IDs of the new collections that relate to it, whether or not the SDL defines it. An add whose stored collections change every time it decides again stops after as many tries as the transaction retries allow, with `the stored collections kept changing while these were added: transaction conflict. Please retry` (status 409 over HTTP). Without the option, the add that loses fails with a transaction conflict. In an explicit transaction the conflict goes to its caller when it commits.

# `go.collection.truncate.actions`: Truncate in the actions list

- **Parents:** ["go.collection.truncate"]
- **Scenarios:** ["collection.truncate.list_actions.truncate_collection_list_action_does_not_list_completed_truncates", "collection.truncate.list_actions.truncate_collection_list_action_lists_uncompleted_truncates"]

`ListActions` shows a truncate with status 1 and its collection ID after its action record is written and before the truncate completes and no longer lists it once complete.

# `go.collection.refresh_actions`: View refresh in the actions list

- **Parents:** ["go.collection"]
- **Scenarios:** ["collection.refresh.list_actions.refresh_collection_list_action_does_not_list_completed_refreshes", "collection.refresh.list_actions.refresh_collection_list_action_lists_uncompleted_refresh", "collection.refresh.list_actions.refresh_collection_list_action_records_error_against_refresh_action", "collection::refresh::list_actions::deleting_a_view_retires_the_running_refresh", "collection::refresh::list_actions::deleting_the_active_view_by_name_retires_its_refresh_with_a_document_sibling", "collection::refresh::list_actions::patching_a_view_allows_refreshing_the_new_version", "collection::refresh::list_actions::patching_a_view_query_in_place_retires_the_running_refresh", "collection::refresh::list_actions::patching_an_inactive_sibling_retires_the_active_refresh", "collection_version::updates::replacement_patch::replacing_the_last_versions_keeps_the_collection_and_view_usable"]
- **Scope:** "The uncompleted and failed build scenarios use stored views (`ViewStorage` `Dagless` or `Materialized`). The client action gate pauses after registration. The patch scenarios run on Rust clients only: Go's collection-wide claim blocks the new refresh until the old one returns. Database tests in crates/database/db/tests/view/cache_replace.rs pause between selection and registration and hold a lease across replacement, deactivation and reactivation. Today they also check that a nonempty subject is refused with `a datastore refresh has no subject` before the action is recorded, which the view CID `Subject` below replaces."

`ListActions` shows a view build, started by a refresh or otherwise, with action 2 (`REFRESH_DATASTORE`), status 1 and its collection ID after its action record is written and before the build completes, records a failed build with its error (`collection not found`) and no longer lists completed builds. Its `Subject` is the view CID of the definition the build builds (`defra.view.status.build_action`). Go leaves `Subject` empty for a refresh, a deliberate divergence, so this requirement's scenarios, which every client runs, do not check `Subject`; a scenario of `defra.view.status.build_action` will, and the change that adds it lists it in `.github/testo/divergences.txt`.

Changing the query of an active stored view retires its running build even if the version ID stays the same, and starts a build of the changed definition at once (`defra.view.generation.activation`). Only that build can publish rows or report an error against the changed view.

Unlike a view stored `OnDemand`, which uses the changed query on the next read, a stored view keeps returning the rows its last completed build committed until the build the change started completes. The change alone does not clear or replace those rows. Go instead keeps them until the next successful `RefreshViews` replaces them, a divergence that the change building this lists in `.github/testo/divergences.txt`, with the patch scenarios that check it.

Deleting or deactivating the active view, or changing its storage to `OnDemand`, removes its build action on commit, even when an inactive sibling survives. Reactivating the same version allows a new build without waiting for the old one. Deleting the last version also clears any remaining build action. An old build that starts or reaches publication after deletion or replacement fails with `collection not found. collection version: <version ID>`. That failure cannot appear against a recreated collection, even when the collection ID is reused.

An old build cannot block a new version's build or overwrite or clear its action record. This holds both for a replacement and when `PatchCollection` adds a field to a view, keeping the collection ID and making a new version active. If the selected version is no longer active when the build registers, starts or publishes, the build fails with `collection not found. collection version: <version ID>` naming the selected version.

Activating a version retires the previous build even when the patch starts from an inactive sibling (by setting `IsActive: true` in the patch) or the activated version is stored `OnDemand`. Patching an inactive sibling without writing `IsActive` keeps the derived version inactive and does not retire the active version's build. The displaced build fails without restoring its action. Deactivating and reactivating the same version also invalidates a build that already selected its generation but has not yet recorded its start.

# `defra.collection_version.transaction_branch_ids`: Branch IDs are stable inside a transaction

- **Parents:** ["go.collection_version.version_branches"]
- **Scenarios:** ["collection_version::updates::transaction_branch_ids::two_patches_from_the_same_version_keep_their_ids", "collection_version::updates::transaction_branch_ids::deleting_an_inactive_branch_restores_patch_inputs", "collection_version::updates::transaction_branch_ids::autocommit_deleting_an_inactive_branch_restores_patch_inputs"]

Patching a version and then branching again from that same version in one explicit transaction produces the same two version IDs as issuing those patches in separate commits. A patch sees the heads and priorities left by earlier successful statements in its transaction. Rolling back a failed or cancelled statement restores those heads and priorities to their values before the statement. For example, if a patch also tries to deactivate a collection that contains documents, it fails with `invalid patch: cannot delete a collection that has documents, first delete the documents and then delete the version`. A later patch in that transaction still produces the version ID it would have produced without the failed statement.

Removing versions refreshes the patch head from the surviving concrete versions, retaining the current staged or published head if it survives, otherwise preferring the active survivor and then the greatest CID. The surviving concrete version count becomes the height. Creating an inactive branch, removing it, and patching its active parent produces the same ID in one transaction as in separate commits. The autocommit variant deliberately diverges from Go, which gives the sequence a different version ID.

# `defra.collection_version.transaction_rename_lookup`: Rename patches use the registered lookup name

- **Scenarios:** ["collection_version::updates::transaction_branch_ids::rename_patch_keeps_the_registered_lookup_name"]

A rename patch that defines a placeholder updates the definition's name. Collection lookup continues to use the registered name both before and after commit. Listing indexes under the new definition name fails with `collection '<name>' not found` in the transaction and `collection '<name>' does not exist` in autocommit.

Go resolves the renamed collection by its new name instead.

# `defra.collection.delete.first_selector`: Repeated deletion selectors use the first value

- **Parents:** ["go.collection.delete.versions"]
- **Scenarios:** ["collection::delete_selectors::later_selectors_cannot_change_the_collection_or_scope", "handlers::collections::tests::delete_collections_uses_each_first_query_value", "handlers::collections::tests::invalid_delete_selectors_never_reach_collection_management"]
- **Scope:** "The HTTP query string can repeat a selector. The router test records the exact batch and whether the service received a call. Native tests in crates/surfaces/http/src/handlers/collections_tests.rs observe the service boundary that Testo cannot inspect."

`DELETE /api/v0/collections` uses the first `name` and the first `active-only` independently. `name=Users&name=Books&active-only=true&active-only=false` deletes only the active Users version. A first value of `Users,Books` selects both, and omitting `active-only` selects every version. With `active-only=bad&active-only=true`, the request returns HTTP 400 (`'active-only' must be true or false, got 'bad'`) without deleting anything. A later name cannot replace an empty first value or a first value consisting only of commas.

# `go.collection.delete.with_documents`: Collections with documents cannot be deleted

- **Parents:** ["go.collection.delete"]
- **Scenarios:** ["collection::delete::live_and_soft_deleted_rows_block_deletion", "collection::delete::materialized_rows_block_deletion", "db::txn::catalog::tests::an_inactive_write_attempt_conflicts_with_deletion_of_its_definition", "crates/surfaces/http/tests/integration/collection_version_delete.rs::populated_version_keeps_both_versions_and_the_document"]
- **Scope:** "Testo checks the refusal for stored rows. Only the database test an_inactive_write_attempt_conflicts_with_deletion_of_its_definition can pause a write to an inactive version after it has read the definition and commit the deletion first. Clients cannot order these internal transaction steps."

Deleting a collection that has documents, soft-deleted ones included, fails with `invalid patch: cannot delete a collection that has documents, first delete the documents and then delete the version`. The same applies to cached rows of a materialized view and to removing the last version even when inactive. A concurrent write and a deletion cannot both commit and leave rows without a definition.

# `defra.collection_version.delete.http_batch`: HTTP deletes collection versions all or none

- **Parents:** ["go.collection.delete"]
- **Scenarios:** ["crates/surfaces/http/tests/integration/collection_version_delete.rs::deletes_both_empty_versions", "crates/surfaces/http/tests/integration/collection_version_delete.rs::missing_version_keeps_the_valid_version", "crates/surfaces/http/tests/integration/collection_version_delete.rs::populated_version_keeps_both_versions_and_the_document"]
- **Scope:** "Native test in crates/surfaces/http/tests/integration/collection_version_delete.rs: the client scenarios do not expose the HTTP status and response body alongside the underlying version store."

`DELETE /api/v0/collections/versions` accepts a JSON array of version IDs. If all can be deleted, it returns 200 with `{}` and none remain listed, even with `get_inactive=true`. An unknown ID returns 404 with `collection not found. collection version: <id>`. A collection with documents returns 422 with the refusal in `go.collection.delete.with_documents`. Either refusal leaves every version listed, including an earlier valid version, and existing documents remain queryable.

# `go.collection.delete.recreate`: Re-adding a deleted collection

- **Parents:** ["go.collection.delete"]
- **Scenarios:** ["collection::delete::live_and_soft_deleted_rows_block_deletion", "collection::delete::recreating_a_patched_collection_starts_fresh"]

Adding a collection with the name (or names, or the same shape) of a deleted one creates a fresh collection: none of the old fields (`Cannot query field "name" on type "Users".`), versions or documents carry over.

# `defra.collection_version.transaction_recreate`: A recreated collection is visible after commit

- **Parents:** ["go.collection_version"]
- **Scenarios:** ["collection_version::updates::transaction_branch_ids::a_collection_recreated_in_the_same_transaction_stays_visible"]

If a patch removes the last version of an empty collection and that same transaction recreates the collection from identical SDL, a transaction begun after commit can list the recreated collection by its original version ID. This deliberately diverges from Go, where that lookup returns `failed to get collection by version ID: collection not found. VersionID: <version ID>`. Rust publishes the recreation after the deletion so the newly committed collection is visible.

# `defra.collection_version.patch_replacement`: Replace every version in one patch

- **Parents:** ["go.collection_version"]
- **Scenarios:** ["collection_version::updates::replacement_patch::replacing_the_last_versions_keeps_the_collection_and_view_usable", "collection_version::updates::replacement_patch::replacing_a_relation_target_preserves_the_surviving_relation", "acp::nac::collection_grants::replacement::replacing_all_versions_transfers_ownership_and_drops_readers", "acp::nac::collection_grants::replacement::keeping_a_version_preserves_the_owner_and_readers"]
- **Scope:** "The database test crates/database/db/tests/nac/collection_owner.rs::replacement_patch_records_only_the_creator_in_the_patch_transaction also checks visibility before commit."

When a single `PatchCollection` removes every version of an empty collection or view and adds an active replacement with the same collection ID, a new transaction lists the replacement and clients can use it by name. The replacement keeps its collection, version and field blocks. A replacement materialized view starts with a fresh, empty cache: a refresh prepared for the old view cannot fill it, and refreshing the replacement publishes its own rows.

A surviving relation can still point to an active replacement with the same name and collection ID. Removing the target without a replacement fails with `cannot remove a collection while another field references it`.

With collection ownership enabled, the replacement belongs to its creator. Readers of the removed collection do not inherit access. Keeping a version of the original collection preserves its existing ownership and grants.

# `defra.downsample.raw_measure`: A raw downsample selects one numeric measure

- **Parents:** ["go.view"]
- **Scenarios:** ["downsample_windows::value_wins_in_either_selection_order", "downsample_windows::a_passthrough_field_is_not_a_measure", "downsample_windows::a_missing_or_ambiguous_measure_is_refused"]

A raw `@downsample` source excludes the timestamp, nonnumeric fields and
fields copied through to the target, even a copied `value`. Among the
remaining selected numeric fields, `value` wins regardless of selection
order. Without an eligible `value`, exactly one field must remain.
If none or more than one remain, adding the view fails with `downsample source
'<collection>' must select exactly one numeric measure field`.

# `defra.downsample.refresh.background`: A node refreshes `@downsample` views itself

- **Parents:** ["go.view"]
- **Scenarios:** ["view::simple::downsample_background::a_downsample_view_added_after_an_idle_period_refreshes_on_its_own"]

A node with no background job configured refreshes every `@downsample` view on
its own: once a window closes, the view's rows appear without `RefreshViews`.
The job idles when no cached collection declares a downsample interval, and a
collection that starts declaring one — added after a period with none — is
picked up by the running job, not only by a node that started with it. This
downsample job is the only scheduled view refresh; there is no separate
`RefreshViews` scheduler for downsampled views. Other stored views are kept up
to date by maintenance (`defra.view.maintenance`) and rebuilt by their
activations (`defra.view.generation`), never on a schedule.

# `defra.downsample.refresh.sparse`: A later child closes an earlier sparse window

- **Parents:** ["go.view"]
- **Scenarios:** ["downsample_windows::a_later_child_closes_a_sparse_parent", "downsample_windows::a_delayed_child_completes_its_own_parent", "downsample_windows::an_unfinished_tail_keeps_its_first_child"]

A two-second rollup over one-second windows waits for the second child even when the clock is past the end of the window. If that series next reports a later window instead, the earlier nonempty window is complete. Progress in another series does not count. Each parent appears once in chronological order, with only its own children's values. Empty intervals do not produce rows.

# `defra.downsample.sum.integer_window`: Integer downsample sums use the completed window total

- **Parents:** ["go.view"]
- **Scenarios:** ["downsample_windows::integer_window_sum_is_exact_after_an_out_of_range_prefix", "downsample_windows::wide_integer_window_sum_is_stored_only_by_a_float_target"]

A downsample window of `Int` samples stores the exact sum in an `Int` target
when the completed total fits, even if an intermediate total did not fit.
When the completed total is outside the signed 64-bit range, a `Float`
target stores that total rounded to its floating-point precision. Creating
an `Int` target over an existing such window fails with
`downsample field '<view>.sum' can not store floating-point values`.

# `defra.downsample.refresh.commit_prefix`: A refresh cannot skip an earlier commit

- **Parents:** ["go.view"]
- **Scenarios:** ["downsample_windows::a_reverse_bucket_history_is_refused_before_publication"]

If a later commit falls in an earlier window than its predecessor, the refresh refuses that series before publishing any of its pending windows, even if only one has closed. For example, a second reading that moves back by one window reports `downsample source 'Metric' moves back to an earlier window at commit height 2`. Backfilling the same history again reports the same error. Readings within one window may arrive in any order.

# `defra.downsample.series.removal`: A removed rollup no longer owns its series

- **Parents:** ["go.view"]
- **Scenarios:** ["downsample_windows::truncating_rollups_allows_a_new_owner_for_the_same_series"]

Purging a rollup, including by filtered or full truncate, releases its claim to
the source series. The next refresh can rebuild the rollup with a different
document ID. Removal leaves another owner's claim and other views alone.
Only one live document may own a series in a view.
