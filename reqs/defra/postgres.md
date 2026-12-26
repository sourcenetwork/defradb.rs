# `defra.postgres.aggregate.having`: HAVING filters an aggregate query without GROUP BY

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having::implicit_groups_keep_expression_identity", "pg_compat::having::grouped_values_are_filtered_before_pagination", "pg_compat::having::average::average_keeps_representable_boundary_results", "pg_compat::having::values::having_queries_keep_types_conditions_and_paging", "pg_compat::having::values::having_refuses_what_it_does_not_apply"]

A PostgreSQL aggregate query without `GROUP BY` evaluates `HAVING` over its complete implicit group, including an empty input. It emits one row only when the predicate is true. `AND`, `OR`, `NOT`, parentheses and SQL null truth preserve their meaning. Integral comparisons remain exact above 2^53. Aggregate identity includes its function, argument expression, DISTINCT and FILTER, never the output alias. Repeated output labels remain legal and retain their SELECT order. HAVING may use an aggregate not projected by SELECT.

COUNT(*) counts rows; COUNT(expression) counts non-null results; DISTINCT counts different non-null results. SUM, AVG, MIN and MAX consume the selected non-null values and return null on empty input. FILTER selects rows before aggregating. Supported arithmetic, CASE and scalar expressions retain their arguments rather than becoming COUNT(*). GROUP BY accepts input expressions, output aliases and positional references. HAVING runs after complete grouping and before ORDER BY, OFFSET and LIMIT. Grouped output labels do not change group identity or shadow aggregate values. `1` and `1.0` are one group and one DISTINCT value, and a grouped column keeps its type: grouped by a floating column holding 1, `f / 2` is 0.5. A GROUP BY or ORDER BY position outside SELECT fails with `42P10` and `ORDER BY position 9 is not in select list`, naming the clause and the position; a label shared by different expressions fails with `42702` and `ORDER BY "x" is ambiguous`. `LIMIT NULL` and `OFFSET NULL` set no bound.

WHERE accepts comparisons, IN, BETWEEN, LIKE and ILIKE, negated or not. A clause the query names and HAVING does not apply is refused, never ignored: QUALIFY, TOP, DISTINCT ON, SELECT INTO, FETCH, FOR, LIMIT BY, SETTINGS, FORMAT, and a WITH the query reads or that writes fail with `42601` and `unsupported SQL: QUALIFY is not supported in HAVING queries`, naming the clause. A WITH that is only read elsewhere changes nothing.

AVG returns Float8 and must not reject valid finite inputs merely because their intermediate sum exceeds the input type's range. Integer inputs retain exact cancellation until final division, including repeated Int64 bounds and opposite signs. Finite floating inputs whose mean is representable must not overflow a naive intermediate sum or difference.

An integer SUM is a BIGINT. Only the finished total is checked, so the order of the rows never decides whether it overflows: a total outside the 64-bit range fails with SQLSTATE `22003`, `integer out of range`. This differs on purpose from PostgreSQL, whose SUM of BIGINT is NUMERIC, a type the listener does not have.

A decimal, exponent or oversized numeric literal compares with an integer at its exact position, not at its nearest double: `MAX(big) = 9007199254740992.0` is false when the maximum is 9007199254740993. Projected, such a literal is a FLOAT8. CAST to SMALLINT, INTEGER or BIGINT rounds to the nearest integer and checks that type's range: a value outside it fails with `22003` and `smallint out of range`, `integer out of range` or `bigint out of range`, and text that is not an integer fails with `22P02` and `invalid input syntax for type bigint: "x"`, naming the target type and the text. The same `22P02` answers text that is no number cast to DOUBLE PRECISION. SUM and AVG of a value that is no number fail with `42883` and `function sum(text) does not exist`, also over an empty input.

An aggregate window call fails with `unsupported SQL: aggregate window functions are not supported in HAVING queries`. Invalid aggregate arity fails with `unsupported SQL: aggregate functions require exactly one argument`. A non-Boolean HAVING fails with `argument of HAVING must be type boolean`. A column that does not exist fails with `42703` and `column "<name>" does not exist`, before a column that is neither grouped nor aggregated fails with `42803` and `column "<name>" must appear in the GROUP BY clause or be used in an aggregate function`. A non-finite numeric literal fails with `numeric value out of range: <literal>`. No error response may be mistaken for a successful empty result: successful queries retain RowDescription and CommandComplete even with no rows.

A prepared HAVING query can describe an unbound numeric threshold and returns the same projected names and types that execution uses after binding it. Describing the query does not execute the predicate or consume any groups.

# `defra.postgres.aggregate.having.memory`: HAVING reads its table in pages and bounds its groups

- **Parents:** ["defra.postgres.aggregate.having"]
- **Scenarios:** ["pg_compat::having::memory::having_pages_its_input_and_bounds_its_groups"]

A HAVING query reads its table in pages of 1000 rows, all from one read-only snapshot, or from the client's transaction when one is open. A concurrent write never shows in only some of its pages. The rows of a page are released before the next page is read, so a table larger than the budget still aggregates into few groups.

What the statement keeps, its groups, aggregate states, DISTINCT values and result rows, counts against the same per-statement budget as a join (`api.pg_join_memory_bytes`, default 64 MiB). Going over it fails with SQLSTATE `54000` and `HAVING working memory limit exceeded`, even when LIMIT would return few rows. The connection stays usable. A view has no cursor, so it is read in one request that the same budget bounds.

# `defra.postgres.group.join.having`: HAVING filters complete joined groups

- **Parents:** ["defra.postgres.aggregate.having"]
- **Scenarios:** ["pg_compat::having::join::grouped_joins_keep_count_and_group_identity", "pg_compat::having::join_numbers::a_joined_where_compares_integers_with_decimals_exactly", "pg_compat::having::join_memory::joined_inputs_and_groups_share_one_memory_budget", "pg_compat::having::join_snapshot::a_joined_having_reads_its_inputs_from_one_snapshot"]

INNER and LEFT joins apply the HAVING rules above to complete joined groups, before the page is cut. COUNT(column) skips the empty cells of a left join's unmatched row, COUNT(DISTINCT expression) counts different non-null values, and FILTER and expression arguments keep their meaning. GROUP BY accepts input columns, output aliases, positions and scalar expressions, and picks the right relation even when output labels repeat. HAVING may use an aggregate SELECT does not project. SUM, AVG, MIN and MAX use the joined values. Relation names and aliases resolve as they do in ON and WHERE of any other join.

WHERE is decided as in SQL. A condition an input's own read decides exactly narrows that read. Patterns, casts and tests that keep a left join's unmatched rows are evaluated on the joined rows. So is a comparison of an integer column with a decimal, an exponent or a whole number a 64-bit integer cannot hold: it is exact, also inside IN and BETWEEN, so `id = 9007199254740993.0` does not match 9007199254740992. A number beyond a double fails with SQLSTATE 22003 and `numeric value out of range: <literal>`. Errors have the SQLSTATE and text of a single-table HAVING query, FETCH and FOR included, with or without parentheses around the query.

All inputs are read from one snapshot. The inputs count against the statement's memory budget (`api.pg_join_memory_bytes`) and fail with SQLSTATE `54000` and `JOIN working memory limit exceeded`; the groups spend what the inputs leave and fail with `54000` and `HAVING working memory limit exceeded`.
