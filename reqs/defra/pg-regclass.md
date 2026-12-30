# `defra.pg_compat.regclass`: A primary-key lookup preserves the table literal

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::regclass::a_unicode_table_literal_keeps_the_catalog_session_usable", "bridge::tests::regclass_preserves_the_original_table_literal"]

A primary-key query joining `pg_index` and `pg_attribute` matches `::regclass` regardless of ASCII case. The table name comes from a quoted literal (`'Stores'`, `E'Stores'` or `N'Stores'`), preserving case and non-ASCII characters. Parentheses and string casts such as `'Stores':: text` and `CAST('Stores' AS name)` preserve the literal on either side of the comparison. Supported types include `text`, `name`, `bpchar`, `varchar`, `char`, `character`, `char varying` and `character varying`. The lookup accepts length modifiers such as `varchar(10)` and catalog-qualified single-word names such as `pg_catalog.text`. It does not evaluate identifiers, function calls or compound expressions inside a cast.

The lookup uses the parsed equality on `pg_index.indrelid` together with the primary-index filter. A cast elsewhere does not select a table. Unsupported probes, including `IS NOT DISTINCT FROM`, `BETWEEN` and grouped `HAVING` in place of the required equality, return `0A000` rather than silently ignoring predicates and reporting keys.

Text inside a comment or quoted literal does not start a cast. For example, `'Stores' /* ::regclass */ ::regclass` still names `Stores`.

An unknown table such as `K` returns no key columns. A subsequent query for a known table on the same connection returns its primary key columns.

# `defra.pg_compat.regclass.quoted`: Quoted names in a primary-key lookup

- **Parents:** ["defra.pg_compat.regclass"]
- **Scenarios:** ["pg_compat::regclass::quoted_relation_names_find_the_same_primary_key"]

For a table `todo` with primary key `(session_id, position)`, the `::regclass` inputs `'todo'`, `'"todo"'`, `'public."todo"'` and `'"public"."todo"'` return those two columns in that order. Bound text uses the same rule. Double quotes delimit the identifier and preserve its case: `"TodoItem"` does not match `"todoitem"`. A different schema, including `"PUBLIC"`, returns no public key columns.
