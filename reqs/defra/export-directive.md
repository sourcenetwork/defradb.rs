# `defra.request.export`: Pass projected values between root fields

- **Scenarios:** ["query::export_directive::exports_projected_aliases_to_later_query_fields", "query::export_directive::mutations_see_their_own_exported_writes", "query::export_directive::ambiguous_exports_roll_back_the_whole_mutation", "query::export_directive::ambiguous_exports_roll_back_only_the_explicit_statement", "query::export_directive::rejects_empty_malformed_duplicate_and_forward_exports", "query::export_directive::preserves_list_and_null_values"]

Within one query or mutation block, `field @export(as: "name")` binds its projected value for use as `$name` in later root fields. The directive takes one string GraphQL name. A variable owned by an export takes its value only from that producer, even if the request supplies a variable or default with the same name. Fields run in document order. Aliases affect the response path and do not change the variable name.

A path traverses objects and row arrays to reach the selected field. Exactly one occurrence is required. A selected null or list is one value and retains its shape. Zero or multiple occurrences fail with `@export "name" expected exactly one value, found N`. The response retains exported fields.

An invalid directive argument fails with `parse error: @export requires as: "variableName"`. A repeated binding fails with `parse error: @export variable "$name" is declared more than once`. A use before or within its producer fails with `parse error: @export variable "$name" must be produced by an earlier root field`.

All fields see the same query snapshot or mutation attempt. Any failure rolls back the entire mutation block, including in an explicit transaction, where earlier successful statements remain. Every retry starts with fresh bindings. Bindings never persist across requests or operations.
