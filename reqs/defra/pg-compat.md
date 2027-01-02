# `defra.pg_compat.empty_describe`: An empty statement has no result fields

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::prepared::empty_describe_returns_no_data"]

When parsing succeeds but finds no statement, `Describe` returns `NoData` for both a prepared statement and its bound portal. Executing the portal returns `EmptyQueryResponse` (`I`). This applies to both an empty string and comment-only SQL such as `/* current_schema */`.

In an aborted transaction, an empty simple query or portal execution still returns `EmptyQueryResponse`. It leaves the transaction aborted: the next ordinary statement fails with `25P02` until the transaction ends.

Invalid SQL still reports a parse error. For `SELECT oid, typname FROM pg_catalog.pg_type WHERE (`, portal `Describe` reports SQLSTATE `42601`. If the client skips `Describe`, `Execute` reports the same SQLSTATE.

# `defra.pg_compat.jsonb_results`: JSONB result cells preserve JSON types

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::jsonb::jsonb_results_preserve_types", "encode::tests::jsonb_cells_round_trip"]

For a collection field returned as `jsonb` (OID 3802, text format), `SELECT` and `RETURNING` send each non-null value as one JSON document. Parsing it once recovers the original type and value. Strings are quoted and escaped, so `"123"` is distinct from `123` and `"null"` is not a null. Booleans are `true` and `false`. Numbers, arrays and objects are not wrapped in strings.

A missing field or a top-level null returns SQL `NULL`, not the text `null`. Ordinary `text` stays unquoted and ordinary `boolean` stays `t` or `f`. None of these values causes a SQL error.

# `defra.pg_compat.create_table_source`: A table cannot silently lose its source query

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::create_table::create_table_as_never_creates_an_empty_substitute"]

A `CREATE TABLE` with an `AS` query is unsupported. Both inferred columns and an explicit typed column list report SQLSTATE `42601` with `unsupported SQL: CREATE TABLE AS is not supported` before any table is created. A subsequent plain `CREATE TABLE` with the same name and a typed column still creates an empty table.

# `defra.pg_compat.like_escape`: WHERE rejects explicit pattern escapes

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::grouped_join::single_table_filters_reject_escape", "pg_compat::grouped_join::joins_report_sqlstates_and_messages"]

In a single-table `SELECT`, `UPDATE` or `DELETE`, or a `SELECT` with a join, a `WHERE` predicate using `LIKE` or `ILIKE` with an explicit `ESCAPE` clause fails with SQLSTATE `42601` and `unsupported SQL: ESCAPE on LIKE or ILIKE`. This includes `NOT LIKE` and `NOT ILIKE`. A rejected mutation leaves the rows unchanged.

# `defra.pg_compat.distinct_instant`: Timestamp DISTINCT compares instants

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::distinct_instant::distinct_uses_instants_only_for_timestamp_columns", "handler::query_distinct::tests::distinct_preserves_the_representative_and_rejects_invalid_timestamps"]
- **Scope:** "`crates/database/pg-compat/src/handler/query_distinct.rs` exercises malformed stored timestamps and explicit versus absent cells that a SQL insert cannot distinguish."

For a simple `SELECT DISTINCT`, compare timestamp columns by instant and text columns by exact spelling. Keep one original result row per projected tuple, including one representative for repeated nulls. Two offset spellings of the same instant compare equal only in the timestamp column. A non-null timestamp that cannot be read reports `22007` and `invalid timestamp in DISTINCT key` rather than returning partial rows.

# `defra.pg_compat.signed_literals`: Unary signs on SQL literals

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::conflict_target::upsert_values_batch_is_atomic", "pg_compat::catalog::plus::prepared_plus_follows_the_column", "pg_compat::prepared::delete_refuses_unrepresentable_integer_filters", "bridge::tests::unary_plus_in_numeric_predicates_preserves_the_value", "bridge::tests::signs_require_numeric_literals", "bridge::tests::quoted_operands_follow_the_column_before_signs_apply"]

In a `WHERE` comparison, `IN` list or `BETWEEN` bound, unary `+` preserves a numeric literal's value and unary `-` negates it. A cast around a literal does not change this rule. For example, `age = +22` matches the same rows as `age = 22`.

In these predicates, `VALUES` rows and `SET` assignments, applying either sign to a string, boolean or `NULL` fails before execution with SQLSTATE `42601` and `unsupported SQL: unary sign requires a numeric literal`. Quoted text whose destination column is numeric is coerced first: text that parses as an integer or float becomes that number and the sign applies to it, so `+$1` bound to `+42` compares as `42` in an integer column. A sign inside quoted text is part of the text, not an operator.

For example, `'007'` compares as `7` in an integer column and `'3.50'` as `3.5` in a floating-point column. Text comparisons keep the original spelling. In a Boolean column, unsigned quoted `'TRUE'` and `'FaLsE'` become Boolean values regardless of ASCII case. Other quoted text such as `'Alice'` remains a string during translation.

Invalid or out-of-range quoted integers fail with SQLSTATE `42601` and `unsupported SQL: invalid integer: <text>`. Invalid or nonfinite quoted floats fail with `42601` and `unsupported SQL: invalid float: <text>`. If the integer parses but negating it would overflow, the error is `42601`, `unsupported SQL: integer overflow negating <text>`. Each message uses the original operand inside the quotes, including any leading `+` or `-`, without the quotes or outer operators. Thus `-'-9223372036854775808'` fails with `unsupported SQL: integer overflow negating -9223372036854775808`. Outer signs combine before negation, so `- -'-9223372036854775808'` succeeds and keeps the minimum integer.

Quoted integer text must fit **before** the outer signs apply. For example, `- -'9223372036854775808'` reports `unsupported SQL: invalid integer: 9223372036854775808`, while `- -'+9223372036854775808'` reports `unsupported SQL: invalid integer: +9223372036854775808`. Both fail with `42601`.

In `SELECT` and `UPDATE` predicates on integer columns, a bare integer must fit the signed 64-bit range **after** combining its signs. Thus `-9223372036854775808` and `- - -9223372036854775808` are valid, but `- -9223372036854775808` fails with `42601` and `unsupported SQL: invalid integer: 9223372036854775808`. This predicate check does not apply to `VALUES` or `SET` expressions, decimal or exponent literals, floating-point columns or the wider JSON integer range in `DELETE` filters (see `defra.pg_compat.cascade.parents`).

# `defra.pg_compat.having.exact_equality`: HAVING compares computed numbers without a tolerance

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having_tiny_average_is_not_zero", "handler::query_aggregate::tests::having_tiny_average_is_not_zero"]

For a supported grouped `HAVING` comparison, `=` keeps exactly the groups whose computed aggregate and numeric literal are equal after conversion to double precision; `!=` and `<>` keep the other groups. There is no tolerance: `HAVING AVG(discount) = 0` distinguishes an average of `1e-17` from zero. This does not specify null aggregate behavior or exact integer comparison beyond double precision.

# `defra.pg_compat.having.aggregate_binding`: HAVING compares an unambiguous projected aggregate

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having_binds_and_refuses_aggregates_over_pg", "handler::query_aggregate::tests::having_binds_parenthesized_aggregate_and_column", "handler::query_aggregate::tests::having_refuses_unbound_ambiguous_and_reversed_comparisons", "handler::query_aggregate::tests::having_refuses_modifiers_on_either_function", "handler::query_aggregate::tests::having_refuses_ambiguous_arguments_on_either_function"]

In a query over a single `FROM` table with an explicit `GROUP BY` list, a `HAVING` comparison has `COUNT`, `SUM`, `AVG`, `MIN`, or `MAX` on the left and a finite numeric literal (optionally signed) on the right. The selected function must be unique among the projected aggregates and use the same column name or `COUNT(*)` argument, regardless of select-list order or alias. Parentheses around the function or its column argument do not change the binding.

Rejections use SQLSTATE `42601` and these messages:

| Case | Message |
| --- | --- |
| Reversed operands or another left operand that is not a supported aggregate function | `unsupported SQL: HAVING requires an aggregate on the left` |
| Nonnumeric, nonliteral, or nonfinite right operand | `unsupported SQL: HAVING requires a finite numeric literal on the right` |
| Function not projected, projected with a different argument, or projected more than once | `unsupported SQL: HAVING aggregate must match a uniquely projected function: <aggregate>` (where `<aggregate>` is the left SQL operand) |
| Modifier on a projected aggregate or on the left operand, including `DISTINCT`, `ALL`, `FILTER`, `OVER`, null treatment, ordering, or other function clauses | `unsupported SQL: HAVING aggregates do not support function modifiers` |
| Unsupported argument form, including zero or multiple arguments, named arguments, a literal or expression instead of a column name, or `*` outside `COUNT(*)` | `unsupported SQL: HAVING aggregates require one column argument or COUNT(*)` |

# `defra.pg_compat.predicate_depth`: SQL predicates have bounded nesting

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::predicate_depth::where_and_having_bound_boolean_depth", "bridge::tests::predicate_depth_follows_boolean_grouping"]

SQL accepts up to 50 levels of `AND` and `OR` per expression. A flat chain of 51 comparisons joined by the same operator has depth 50. `AND` binds before `OR`, parentheses group branches, and `WHERE` and `HAVING` have independent limits. For this check the `AND` separating `BETWEEN` bounds counts as an `AND`. Operators in comments, quoted identifiers and string values do not count. SQL parentheses may nest up to 50 levels independently.

Going over either limit fails before execution with SQLSTATE `42601` and `SQL parse error: expression exceeds maximum nesting depth of 50`. The same error applies to statement `Describe`.

# `defra.pg_compat.having.compound_predicates`: HAVING respects Boolean precedence

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having_preserves_boolean_precedence_over_pg", "handler::query_aggregate::tests::having_preserves_compound_operator_precedence"]

Grouped `HAVING` predicates combine supported comparisons with `AND` and `OR`. `AND` binds more tightly than `OR`, and parentheses override that precedence. Comparisons support `=`, `!=`, `<>`, `<`, `<=`, `>`, and `>=`. An unsupported binary operator fails with SQLSTATE `42601` and `unsupported SQL: unsupported HAVING operator: <operator>`. Other predicate forms fail with SQLSTATE `42601` and `unsupported SQL: unsupported HAVING expression: <expression>`.

These requirements cover only an explicit `GROUP BY` list over a single `FROM` table. `GROUP BY ALL` does not reach the grouped binder. The ungrouped single-table aggregate path ignores `HAVING`. Joins with `HAVING` and comma-separated `FROM` lists are rejected.

# `defra.pg_compat.aggregate_parentheses`: Parenthesized aggregate arguments resolve columns

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::parenthesized_aggregate_arguments_resolve_columns"]

In a single-table aggregate query, with or without `GROUP BY`, parentheses around an aggregate's column argument or around the aggregate call do not change column resolution. `SUM((points))`, `MIN(((points)))`, `MAX((points))` and `(SUM((points)))` aggregate the `points` column: `SELECT bucket, SUM((points)) AS total, MIN(((points))) AS low, MAX((points)) AS high FROM Teams GROUP BY bucket` returns each group's total, low and high, and `SELECT SUM((points)) AS total FROM Teams` returns the table total. `COUNT(*)` remains valid.

Aggregate-only projections are required in an ungrouped aggregate query. `SELECT (SUM(points)) AS total, 1 AS marker FROM Teams` fails with SQLSTATE `42601` and `unsupported SQL: unsupported SELECT expression: 1`.

`COUNT` accepts a constant literal argument as well as a column. A non-NULL constant counts every row like `COUNT(*)`: with the three-row table above, `SELECT COUNT(1) AS total FROM Teams`, `SELECT COUNT('x') AS total FROM Teams` and `SELECT (COUNT(1)) AS total FROM Teams` each return 3, and `SELECT bucket, COUNT(1) AS total FROM Teams GROUP BY bucket` returns `north` 2 and `south` 1 (likewise for `COUNT('x')` and `(COUNT(1))`). In an ungrouped query, `COUNT(DISTINCT <non-NULL constant>)` returns 1 when the input has at least one row and 0 otherwise, and `COUNT(NULL)` returns 0. Parentheses around the constant or the aggregate call do not change these results.

Any other aggregate argument that is not a column, `*` for `COUNT`, or a `COUNT` constant literal, including `SELECT (COUNT(DISTINCT points+1)) FROM Teams`, zero or multiple arguments, named arguments, or `*` outside `COUNT(*)`, fails with SQLSTATE `42601` and `unsupported SQL: aggregates require one column argument or COUNT(*)`. A constant literal argument to `SUM`, `MIN`, `MAX` or `AVG`, such as `SELECT (SUM(1)) FROM Teams`, fails with SQLSTATE `42601` and `unsupported SQL: only COUNT accepts a constant argument; other aggregates require a column`. Aggregate function modifiers other than `DISTINCT` on a column, including `FILTER`, `OVER`, ordering, null treatment, and `WITHIN GROUP`, fail with SQLSTATE `42601` and `unsupported SQL: aggregates do not support function modifiers`; for example, `SELECT (COUNT(*) FILTER (WHERE points > 1)) FROM Teams`. `DISTINCT` is rejected outside an ungrouped `COUNT` aggregate: `SELECT (SUM(DISTINCT points)) FROM Teams`, grouped `SELECT bucket, COUNT(DISTINCT points) FROM Teams GROUP BY bucket`, and grouped `SELECT bucket, COUNT(DISTINCT 1) FROM Teams GROUP BY bucket` fail with SQLSTATE `42601` and `unsupported SQL: DISTINCT is only supported for ungrouped COUNT aggregates`.

# `defra.pg_compat.catalog`: Metadata discovery over the Postgres wire protocol

- **Parents:** ["defra"]

# `defra.pg_compat.table_route`: New table names must route to user documents

- **Parents:** ["defra.pg_compat.catalog"]
- **Scenarios:** ["pg_compat::table_route::table_names_must_not_select_introspection", "wire::introspection_tables_never_reach_the_schema_manager"]
- **Scope:** "`crates/database/pg-compat/tests/wire.rs` records schema manager calls. The Testo node cannot observe attempts to create a collection that its schema validator would reject."

`CREATE TABLE` refuses `__schema`, `__type` and `__typename`, including quoted names, before creating a collection or publishing keys. The listener reports `42601` with `unsupported SQL: table name is reserved for GraphQL introspection`. Other names remain available for document queries.

# `defra.pg_compat.catalog.routing`: A catalog statement runs only when all its operations are supported

- **Parents:** ["defra.pg_compat.catalog"]
- **Scenarios:** ["pg_compat::catalog::catalog_routing_preserves_user_having", "pg_compat::catalog::routing::catalog_routing_distinguishes_user_tables_from_discovery", "bridge::tests::catalog_classification_resolves_known_relations", "bridge::tests::unplanned_catalog_operations_are_refused", "bridge::tests::catalog_predicate_groups_preserve_binding", "bridge::tests::catalog_null_ordering", "bridge::tests::an_output_alias_decides_the_ordering", "bridge::tests::array_bootstrap_rows_are_producer_keyed", "bridge::tests::array_bootstrap_refuses_sampling_either_source"]

A user table such as `pg_events` runs as ordinary SQL, including its `WHERE`, `GROUP BY` and `HAVING` clauses. A catalog name in a string value, comment or alias does not change that.

Relations in `information_schema` or `pg_catalog` read metadata, not user collections. Only `pg_catalog` discovery relations also resolve by their unqualified names. Bare `tables` and `columns` name user collections. Quoted identifiers retain their case. Supported queries honor equality conditions joined by `AND`, including parenthesized predicates, `ORDER BY` with optional `NULLS FIRST` or `NULLS LAST`, `LIMIT` and `OFFSET`.

An unsupported catalog operation fails with SQLSTATE `0A000` and `this catalog operation is not supported over the Postgres wire protocol`. It never falls back to a user collection. That covers a subquery (including `TABLE pg_catalog.pg_type`), a set operation, a CTE even inside parentheses, a join other than the discovery queries below, an aggregate, `DISTINCT`, `HAVING`, `WINDOW`, `FETCH`, `QUALIFY`, `TABLESAMPLE`, `WITH ORDINALITY`, a locking clause, `INTO`, a `current_schema()` call in a predicate or modified by `OVER ()`, an unsupported predicate or bound, and a `::regclass` comparison on a column that is not `pg_index.indrelid`.

A catalog target in `DROP TABLE` or `SELECT INTO` is refused even without a catalog source. `TABLE` follows the same identifier rules as `FROM`: unquoted `PG_CATALOG` names the catalog, but `"PG_CATALOG"` does not.

The same refusal applies to `TABLE pg_type` following a CTE, `TOP`, table hints such as `WITH (NOLOCK)` and `GLOBAL JOIN`.

## Statements it executes

- `information_schema.tables`, `information_schema.columns`, `pg_catalog.pg_indexes`, `pg_catalog.pg_type`, and `SELECT current_schema()`.
- Drizzle schema discovery: `pg_class` joined to `pg_namespace` reports public collections as tables, views or materialized views, with PostgreSQL row-level security disabled. The relation-kind `CASE` maps `r`, `v`, `m` to `table`, `view`, `materialized_view` respectively. The namespace/owner join exposes only `public`, so excluding it leaves no schemas. The listener has no PostgreSQL sequences, SQL roles, SQL policies or PostgreSQL enum labels; `pg_sequences`, `pg_roles`, `pg_policies` and the type/enum/namespace discovery join return their requested columns without rows.
- Foreign-key discovery: `information_schema.table_constraints` joined to `information_schema.constraint_column_usage` on `constraint_name`. The admitted SQL joins on the name alone, so each source row pairs with every usage row of that name.
- The composite primary-key probe: `pg_catalog.pg_index` joined to `pg_catalog.pg_attribute` on `attrelid = indrelid` with `attnum = ANY(indkey)`, filtered by `indrelid = '<table>'::regclass` and `indisprimary`. The probe looks up the literal collection name. Use `'todo'::regclass` for `todo`; `'public.todo'::regclass` looks up the literal name `public.todo`, not `todo` in a schema. Comparing `indisprimary` with a numeric literal is not supported.
- postgres.js's array bootstrap: `pg_catalog.pg_type` self-joined through `typelem` with `LEFT JOIN` or `LEFT OUTER JOIN`, grouped by the projected `oid` and `typarray`, filtered to `typcategory = 'A'`, ordered by the projected `oid`.

# `defra.pg_compat.catalog.projection`: Describe and Execute name the same columns

- **Parents:** ["defra.pg_compat.catalog"]
- **Scenarios:** ["pg_compat::catalog::catalog_routing_preserves_user_having", "pg_compat::catalog::routing::catalog_routing_distinguishes_user_tables_from_discovery", "pg_compat::catalog::prepared_catalog_preserves_projection", "bridge::tests::catalog_describe_matches_execute", "bridge::tests::unplanned_catalog_operations_are_refused"]

The requested columns are the answer's schema, rows or no rows: `SELECT * FROM pg_catalog.pg_type LIMIT 0` describes and answers `oid, typname` with zero rows, rather than describing one `*` column. A wildcard expands against the catalog's declared columns, not against whichever row survived. An aliased projection reads the column it names: `ccu.table_name AS foreign_table_name` is the target table, not the source's. Describe returns no fields for an unsupported catalog statement.

# `defra.pg_compat.catalog.prepared`: A prepared statement describes its shape and executes its values

- **Parents:** ["defra.pg_compat.catalog"]
- **Scenarios:** ["pg_compat::catalog::prepared_catalog_preserves_projection", "pg_compat::catalog::routing::prepared_catalog_windows_preserve_null_under_unary_plus", "pg_compat::catalog::routing::prepared_regclass_keeps_numeric_names", "bridge::tests::catalog_describe_and_execute_agree_across_prepare", "bridge::tests::prepared_catalog_in_describes_without_executing_placeholders", "bridge::tests::catalog_signed_windows_describe_and_execute_the_same_rows", "bridge::tests::catalog_windows_accept_the_bigint_maximum", "bridge::tests::an_unrepresentable_bound_is_refused"]

Statement `Describe` treats `$N` as a placeholder before values are bound, including inside a supported `IN` list. Portal `Describe` and `Execute` use the current text-format binding. Binary parameter encodings are outside this contract. A supported binding of `SELECT * FROM pg_catalog.pg_type LIMIT $1` describes `oid, typname`. `LIMIT` and `OFFSET` accept nonnegative integers through `9223372036854775807`, including a leading `+`. An unsupported bound such as `-1` yields no portal row description and fails on execution with SQLSTATE `0A000`.

A `NULL` bound, including `LIMIT +$1` or `OFFSET +$1` bound to `NULL`, means no limit or zero offset respectively.

In a primary-key probe, binding the text `123` to `$1::regclass` describes and executes the same query as `'123'::regclass`. A numeric-looking name still identifies a relation, not an integer. Each binding looks up its own name: a missing relation returns no keys, while binding `NaN` for a table named `"NaN"` returns its primary-key columns.

# `defra.pg_compat.parameter_oid`: Parse distinguishes unknown parameter types from unspecified ones

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::parameter_oid::parse_distinguishes_unknown_and_unspecified_parameter_types"]

A PostgreSQL client may leave a parameter type unspecified with OID zero, or declare a known type. If any nonzero type OID is unknown, `Parse` reports SQLSTATE `42704` and names that OID instead of sending `ParseComplete`. No statement is installed for a failed new name. After `Sync`, the client's earlier statements still work.

# `defra.pg_compat.parameters`: Parameter values follow their destination columns

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::catalog::prepared_values_follow_the_column", "pg_compat::catalog::plus::prepared_plus_follows_the_column", "handler::query_join::walk_tests::typed_predicates_reach_their_collection", "bridge::tests::prepared_conflict_values_follow_the_column", "handler::query_join::walk_tests::prepared_join_filters_follow_their_input", "bridge::tests::parameter_escape_prefix_respects_identifiers", "bridge::tests::ordinary_windows_interpret_the_sign_only_at_the_bound", "bridge::tests::a_boolean_filter_translates_to_a_boolean", "bridge::tests::numeric_text_patterns_stay_quoted", "bridge::tests::an_in_list_takes_the_column_type", "bridge::tests::insert_coerces_number_to_string_for_string_field"]

A `$1` inside a quoted string, a quoted identifier or a comment is the statement's own text. A `true` or `false` value compares as a Boolean against a Boolean field and as text against a text field, including on each side of a set operation, in a joined table's equality condition and in the conflict check of an upsert. Text values such as `+15551234567` keep their leading plus. A numeric destination treats the plus in `+42` as a sign. A joined `<>` predicate excludes nulls. Errors from a joined query are reported to the client rather than interpreted as an empty result.

A numeric predicate accepts a unary plus on its operand, including `+$1`. In a text column the numeric expression `+42` stores `42`, while the quoted string `'+42'` retains its sign. `LIKE` and `ILIKE` patterns, including negated forms, use text even when a parameter such as `123` looks numeric.

Parentheses around a literal or signed parameter preserve its value. Mixed unary signs apply equally to numeric literals and bound numbers. With `-50` bound to `$1`, `-$1` and `(+ -$1)` both mean `50`. Both `+ -42` and `- +42` compare as `-42` on numeric columns and as the text `-42` on text columns.

In ordinary single-quoted patterns, `%` is a wildcard and `"` is literal. Explicit `ESCAPE`, any backslash (including `\b`, `\%` and `\_`) and the single-character wildcard `_` fail with `42601`. This includes `_` in numeric operands such as `1_0` and `CAST(1_0 AS TEXT)`. Escape strings (`E'…'`), dollar-quoted strings and Unicode escape strings (`U&'…'`) are outside this pattern contract.

# `defra.pg_compat.page_range`: Oversized page bounds are numeric errors

- **Parents:** ["defra.pg_compat.parameters"]
- **Scenarios:** ["pg_compat::page_range::page_overflow_never_becomes_an_open_window", "bridge::tests::page_bounds_fit_a_signed_bigint_before_dispatch"]
- **Scope:** "`crates/database/pg-compat/src/bridge/tests.rs` checks translated query text and join plan bounds before execution. Testo sees rows and errors but not the actual page size passed to the engine."

An uncast nonnegative integer above `9223372036854775807` in `LIMIT` or `OFFSET` fails with SQLSTATE `22003` and `LIMIT/OFFSET value is out of range for bigint` before a plain or joined table query runs. This includes quoted integers and bound parameters. The maximum itself is valid. `NULL` omits only its own bound; zero remains a real bound. Explicit JOIN casts keep their separate `42601` cast checks.

# `defra.pg_compat.null_window`: A NULL page bound is omitted independently

- **Parents:** ["defra.pg_compat.parameters"]
- **Scenarios:** ["pg_compat::prepared::null_page_bounds_are_omitted_independently"]

For an ordinary or joined `SELECT`, a literal or bound `LIMIT NULL` leaves rows uncapped and `OFFSET NULL` skips no rows. Each preserves the other bound. When both are null all matching rows remain. `LIMIT 0` returns no rows, and `OFFSET 0` skips none. Invalid numeric bounds are still refused.


# `defra.pg_compat.where.nulls`: Negation does not turn an unknown predicate into a match

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::catalog::nulls::where_preserves_unknown_under_not"]

`WHERE` selects only true predicates. A null field does not match a negated `LIKE`, `ILIKE` or `IN`. With `n IN (1, NULL)` only `1` matches; `n NOT IN (1, NULL)` matches nothing. `BETWEEN` combines the lower and upper comparisons with `AND`. Negating it selects a row if either comparison is false, even when the other comparison is unknown. The same rules apply when selecting rows to update or delete.

# `defra.pg_compat.joins`: Joined fields belong to distinct inputs

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::catalog::joins::join_keys_follow_their_inputs", "pg_compat::catalog::joins::join_binding_agrees_on_describe_and_execute", "bridge::tests::join_offsets_only_consume_bounded_pages", "handler::query_join::walk_tests::describe_and_execute_reject_the_same_unsupported_joins", "handler::query_join::walk_tests::datetime_keys_compare_instants_but_text_keys_compare_spelling"]

An equijoin names a key on the new input and a key on an earlier input, in either operand order. A `public` qualifier on either table does not change the collection lookup. An unqualified key or predicate column must belong to exactly one visible input, including array and relation fields. An ambiguous column fails with `42702`. Predicate columns are checked even with `LIMIT 0`.

Column references accept `public.<table>.<column>` and, as a DefraDB extension, `public.<alias>.<column>`. An alias takes precedence over a collection of the same name, even if the aliased input lacks the requested field. Duplicate aliases fail with `42712`, `table name "<name>" specified more than once`. A missing column on a known input fails with `42703`, `column "<name>" does not exist`, even on an empty input. The name includes its qualifier when supplied.

An unknown qualifier in a projection, `ON` or `WHERE` fails with `42P01`, `missing FROM-clause entry for table "<name>"`. A missing relation or wildcard qualifier such as `absent.b.*` fails with `42P01`, `relation "absent.b" does not exist`.

A quoted alias such as `"absent.b"` is one name, not a schema and table. `absent.b.note` still fails with `42P01` when `"absent.b".note` exists. Filtering a Boolean column with `LIKE` or `ILIKE` fails with `42883`. A `LEFT JOIN` accepts `NOT (b.note IS NULL OR b.active = false)` because the predicate excludes every null-extended row.

A join groups rows by its `GROUP BY` keys before paging, even when the projection has no aggregate. `GROUP BY ALL` and `FETCH` on an unparenthesized join fail with `42601`. A numeric column, like a Boolean column, cannot be the left operand of `LIKE` or `ILIKE` (`42883`).

Statement `Describe` and `Execute` report predicate binding and translation errors before any join-key binding error. A bad outer column before a subquery wins, including the left operand of `IN (SELECT ...)`. Reaching a subquery, including `ARRAY(SELECT ...)`, fails with `42601`, `unsupported SQL: subquery in JOIN predicate`. Its columns are not bound to the outer tables. A comparison with another column where a literal is required fails with `42601` even if the join keys are incompatible.

A `text` key compared to an array reports `42883`, `operator does not exist: text = jsonb` (or `jsonb = text` in reverse order); two array keys fail with `0A000`, `JOIN ON does not support jsonb equality`. This restriction does not apply to scalar JSONB fields.

Outer `LIMIT` and `OFFSET` apply to the rows left by each inner page of a parenthesized join. For a parenthesized join only, `ORDER BY` or `FETCH` at any level, including inside the innermost parentheses, fails with `42601`, `unsupported SQL: ORDER BY or FETCH with parenthesized JOIN`. Statement `Describe` and `Execute` report this error before resolving input tables, predicates or ordering expressions.
Whitespace and line or block comments after opening parentheses do not change this rule or the columns of a valid join. On a join without a `WHERE` clause both stages reject a negative `LIMIT` or `OFFSET` with `42601` before resolving the input tables. Statement `Describe` allows parameter placeholders in these bounds and in predicate values. Portal `Describe` and `Execute` use the current binding and reject negative or unresolved bounds with `42601`. A literal or bound `NULL` means no limit or zero offset, respectively, even through parentheses, integer casts and unary signs. Repeated unary plus preserves a nonnegative integer bound; unary minus is supported only for `NULL`.

Comparing numeric and text keys fails with `42883` rather than producing an empty join. DateTime keys match by instant, even under different UTC offsets. A self-join can use different aliases for the same collection; each occurrence has its own predicates and output slots. On the right of a `LEFT JOIN`, a comparison that excludes unmatched rows permits an `IS NULL` conjunct in either order. `NOT (column IS NULL)` and `column IS NOT NULL` both exclude unmatched rows. Statement `Describe` checks these restrictions before parameter values are supplied.

Unsupported forms return SQLSTATE `42601`:

| Case | Message |
| --- | --- |
| Extra `FROM` input | `unsupported SQL: exactly one FROM table is required` |
| `DISTINCT` with a join | `unsupported SQL: DISTINCT on a JOIN is not supported` |
| Predicate disjunction spanning inputs | `unsupported SQL: JOIN predicate must identify one input` |
| Invalid key pair | `unsupported SQL: JOIN ON requires equality between keys of the new and a prior input` |
| Right-side null test requiring post-join filtering | `unsupported SQL: LEFT JOIN null tests require post-join filtering` |
| Non-equality `ON` | `unsupported SQL: only simple ON conditions supported` |

# `defra.pg_compat.bytea`: A BYTEA column holds and shows bytes

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::bytea::bytea_columns_hold_and_show_bytes", "bridge::tests::a_bytea_column_filters_by_content_identity", "bridge::tests::a_bytea_write_takes_hex_and_escape_text"]

A `BYTEA` column is a Blob in DefraDB. SQL reads it as Postgres text `\x` followed by lowercase hex, and writes it from hex (`'\xdeadbeef'`) or escape format input. A NULL value stays NULL. Comparing a column to a literal compares the bytes by content, in equality, membership and joins. `LIKE` and `ILIKE` on a `BYTEA` column fail with `42883`, `operator does not exist: bytea LIKE text` or `operator does not exist: bytea ILIKE text`.

# `defra.pg_compat.tls`: The Postgres wire endpoint supports hybrid TLS

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::tls::pg_wire_tls_negotiates_hybrid_and_requires_tls", "wire::the_real_pg_server_with_tls_serves_an_upgraded_and_a_direct_session", "wire::require_tls_refuses_a_plaintext_startup", "wire::require_tls_refuses_a_plaintext_cancel_request", "wire::bytes_pipelined_after_an_ssl_request_fail_the_upgrade_at_once"]

When `api.pubkey_path` and `api.privkey_path` are configured, the Postgres wire endpoint accepts both an `SSLRequest` followed by TLS and a direct TLS ClientHello, using the same certificate files and rustls/AWS-LC provider as HTTPS, which prefers `X25519MLKEM768`. A TLS client negotiates `X25519MLKEM768` when it offers that group, and `ClientInfo::is_secure` reports true for the session. The endpoint advertises the `postgresql` ALPN protocol, which libpq requires on direct TLS; a client that offers no ALPN still connects. Bytes a client sends after its `SSLRequest` and before the TLS handshake close the connection, as PostgreSQL refuses unencrypted data there. With `api.pg_require_tls` set, a client that sends a startup packet or a cancel request without TLS is refused with a fatal SQLSTATE `28000` error saying `TLS is required on this Postgres endpoint`; without the setting, plaintext remains accepted. Configuring `api.pg_require_tls` without certificates is invalid; `defradb start` checks this on its effective configuration, after start flags and the rootdir's `certs/server.crt` and `certs/server.key`, so either can satisfy a setting from `config.yaml`.


# `defra.pg_compat.foreign_key_access`: A reference between tables is a change to both

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::foreign_key_access::a_reference_the_caller_may_not_change_is_refused_and_never_followed", "wire::a_cascading_reference_needs_the_permission_that_changes_both_tables", "wire::a_reference_to_a_table_not_yet_created_needs_the_node_permission", "wire::a_reference_is_not_followed_into_a_collection_that_took_a_tables_name", "wire::a_reference_is_checked_again_after_the_table_it_belongs_to_is_made", "wire::a_cascade_resolves_its_tables_in_the_snapshot_of_its_transaction", "wire::a_reference_of_the_table_a_create_table_made_binds_the_collection_it_is_now", "bridge::tests::the_names_of_a_reference_are_graphql_names"]

A `CREATE TABLE ... REFERENCES` or `ALTER TABLE ... ADD FOREIGN KEY` registers a reference, which a later `DELETE` of any session follows only if it is declared `ON DELETE CASCADE` (one without that action is checked and stored, and no delete follows it). It is refused with `42501` unless the caller holds `patch-collection` on each collection it joins: both tables for an `ALTER TABLE`, and each table a `CREATE TABLE` points to, and, once it is made, the table it creates. A reference to a table that does not exist yet needs `patch-collection` node-wide, as it applies to whichever collection takes that name. The columns and tables a reference names are GraphQL names (`unsupported SQL: Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "<name>" does not.`). A reference, and the primary key of a new table, is registered only after the statement succeeds, so a `CREATE TABLE` that fails registers nothing. It is checked again, with the session, immediately before it is registered, and a `CREATE TABLE` that is refused then leaves its table. That check covers the table it made, as the collection it is by then (`42501` unless the caller may patch it), and a table that is gone by then registers nothing (`42P01`, to every caller, before any permission is asked of them). A reference is of the collections its tables were when it was registered (a table that did not exist is any collection that takes its name): a `DELETE` does not follow it into a collection that has since taken a table's name, the names resolved as the transaction the delete runs in sees them. The deletes of a cascade run as the session that deletes, with its own permissions.

# `defra.pg_compat.identifiers`: A statement's identifiers are GraphQL names

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::identifiers::a_statement_naming_something_that_is_not_a_graphql_name_is_refused_and_runs_nothing", "bridge::tests::every_identifier_of_a_statement_is_a_graphql_name", "wire::a_join_wildcard_refuses_a_stored_column_that_is_not_a_graphql_name"]

Every table and column a `SELECT`, `INSERT`, `UPDATE`, `DELETE` or reference names, and every selection alias, that is written into the GraphQL it becomes is a GraphQL name, `/^[_a-zA-Z][_a-zA-Z0-9]*$/`, wherever it is written, and wherever the statement is run without a clause and the clause is read for its names: a name that only a clause the statement drops holds is not read. A statement with any other name is refused with `unsupported SQL: Names must match /^[_a-zA-Z][_a-zA-Z0-9]*$/ but "<name>" does not.` and nothing runs. A `RETURNING` item other than a column or `*` is refused with `unsupported SQL: unsupported RETURNING item: <item>`. The columns `SELECT *` expands to over a join are the stored definitions', and one that is not a GraphQL name is refused the same way. The label of an output column that is not written into GraphQL may be any text: that of an aggregate, of a column of a grouped projection and of a column of a join, and a key of a join's `GROUP BY` that is exactly such a label, unless it is also a stored column of a joined table, which is a column name as it is the one the request reads (any other key of it is a column name). A column of the projection of a `GROUP BY` is refused as any other is, whether or not it is grouped on, through the parentheses and casts around it, and so is the argument of an aggregate over a join, a column of a join's `WHERE` (`42601`, not as a column the join does not have) and a conflict target (before it is refused as not in the column list). A projection of a `GROUP BY` that is not a column or an aggregate is refused with `unsupported SQL: unsupported SELECT expression: <expression>`, as the answer would leave it out. Every column a foreign key lists is a name, not only the pair it stores.

# `defra.pg_compat.ddl_transaction`: What a DDL statement registers follows its transaction

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::ddl_transaction::a_rolled_back_reference_is_never_followed", "pg_compat::ddl_transaction::a_committed_reference_cascades", "pg_compat::ddl_transaction::a_statement_outside_a_block_registers_at_once", "pg_compat::ddl_transaction::a_reference_is_private_to_its_transaction_until_it_commits", "pg_compat::ddl_transaction::a_failed_block_commits_nothing", "pg_compat::ddl_transaction::a_refused_commit_registers_nothing", "pg_compat::ddl_transaction::keys_and_indexes_follow_their_transaction", "handler::ddl::tests::staged_statements_come_back_in_order", "pg_compat::ddl_transaction::a_transaction_stages_a_bounded_amount", "pg_compat::ddl_transaction::a_session_that_ends_registers_nothing", "pg_compat::ddl_transaction::references_follow_their_transaction_in_the_catalog", "handler::ddl::tests::a_transaction_stages_a_bounded_amount", "handler::ddl::tests::a_transaction_may_stage_exactly_the_bound", "wire::a_commit_publishes_what_its_block_registered_when_it_is_durable", "wire::a_session_its_token_ends_publishes_nothing_it_staged", "handler::tests::a_commit_that_lands_after_its_caller_went_away_still_publishes", "handler::tests::a_transaction_that_ends_without_committing_keeps_no_hand_over", "handler::auth::tests::a_startup_parameter_cannot_stage_ddl"]

A `CREATE TABLE ... REFERENCES`, `CREATE TABLE ... PRIMARY KEY`, `CREATE INDEX` or `ALTER TABLE ... ADD FOREIGN KEY` run between `BEGIN` and its end registers the references, keys and indexes it declares for that transaction alone. The statements that follow in the same block see them: a `DELETE` cascades through a reference the block registered, and the catalog queries list its keys and indexes. No other session sees them. `COMMIT` publishes everything the block registered together, in statement order, by a hook `BEGIN` registered on the transaction before any of the block's statements could register one, so it is the first hook the commit runs once it is durable, ahead of the hooks those statements registered, and it awaits nothing. The references are therefore public before any hook that can take long has run, and while the commit has not yet returned to its caller; but nothing serialises the durable commit and the hook, so a session that reads in the few instructions between them can still miss a reference of the rows it sees. The hand-over belongs to the transaction, not to the `COMMIT` statement: a commit that lands after that statement was dropped still publishes, and one that fails, or a transaction that ends without committing, takes its hand-over back. `ROLLBACK`, `ABORT`, a `COMMIT` of a block that failed (which rolls back), a `COMMIT` the database refuses, and a session that ends or whose login expires register nothing: a later `DELETE` does not follow a reference of such a block, and a later block does not inherit it. Outside a block a statement registers at once. A block may stage at most 1 MiB (1048576 bytes) of DDL, counted as the bytes of its log: the statement that would take it past that is refused with `54000` and `a transaction may stage at most 1048576 bytes of DDL; roll back and declare less in each transaction`; like any refused statement it fails the block, which then ends with `ROLLBACK` (a `COMMIT` rolls back).

The collection a `CREATE TABLE` makes is not part of the transaction: it exists whatever becomes of the block, and only what the statement registered about it (its references, primary key and indexes) follows the transaction.

# `defra.pg_compat.create_table_access`: A table is made as the session that asked for it

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::create_table_access::a_table_is_made_as_the_session_that_asked_for_it", "pg_compat::create_table_access::a_table_is_made_by_any_session_while_access_control_is_off"]

A `CREATE TABLE` adds its collection as the identity its session logged in as, so a node with access control on decides by that identity, as it does for a collection added over any other surface (`defra.acp.nac_collection_scope.create`). A session that holds `create-collection` or `patch-collection` makes the table and owns it (`defra.acp.nac_collection_scope.owner_recorded`), and so may then change it. A session that never logged in is anonymous and holds neither unless the node grants the wildcard. One the wildcard lets in makes the table but does not own it, since no owner is recorded for an anonymous creator, so owning it never lets that session change it. A session that holds neither is refused with `42501` and `not authorized to perform operation. Permission: patch-collection`, and no table is made. Inside `BEGIN` it is made as the same session, so a refusal fails the block. With node access control off nothing changes: every session may make a table.
