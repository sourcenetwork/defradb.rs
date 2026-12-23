# `defra.postgres.aggregate.having`: HAVING filters an aggregate query without GROUP BY

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having::implicit_groups_keep_expression_identity", "pg_compat::having::grouped_values_are_filtered_before_pagination", "pg_compat::having::average::average_keeps_representable_boundary_results"]

A PostgreSQL aggregate query without `GROUP BY` evaluates `HAVING` over its complete implicit group, including an empty input. It emits one row only when the predicate is true. `AND`, `OR`, `NOT`, parentheses and SQL null truth preserve their meaning. Integral comparisons remain exact above 2^53. Aggregate identity includes its function, argument expression, DISTINCT and FILTER, never the output alias. Repeated output labels remain legal and retain their SELECT order. HAVING may use an aggregate not projected by SELECT.

COUNT(*) counts rows; COUNT(expression) counts non-null results; DISTINCT counts different non-null results. SUM, AVG, MIN and MAX consume the selected non-null values and return null on empty input. FILTER selects rows before aggregating. Supported arithmetic, CASE and scalar expressions retain their arguments rather than becoming COUNT(*). GROUP BY accepts input expressions, output aliases and positional references. HAVING runs after complete grouping and before ORDER BY, OFFSET and LIMIT. Grouped output labels do not change group identity or shadow aggregate values.

AVG returns Float8 and must not reject valid finite inputs merely because their intermediate sum exceeds the input type's range. Integer inputs retain exact cancellation until final division, including repeated Int64 bounds and opposite signs. Finite floating inputs whose mean is representable must not overflow a naive intermediate sum or difference. SUM retains its checked integer overflow error, SQLSTATE `22003`, `integer out of range`.

An aggregate window call fails with `unsupported SQL: aggregate window functions are not supported in HAVING queries`. Invalid aggregate arity fails with `unsupported SQL: aggregate functions require exactly one argument`. A non-Boolean HAVING fails with `argument of HAVING must be type boolean`. A non-finite numeric literal fails with `numeric value out of range: <literal>`. No error response may be mistaken for a successful empty result: successful queries retain RowDescription and CommandComplete even with no rows.

A prepared HAVING query can describe an unbound numeric threshold and returns the same projected names and types that execution uses after binding it. Describing the query does not execute the predicate or consume any groups.

# `defra.postgres.group.join.having`: HAVING filters complete joined groups

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having::join::grouped_joins_keep_count_and_group_identity"]

Joined HAVING queries evaluate casts and LIKE patterns with SQL semantics before grouping. Parentheses around the SELECT do not create a second page: OFFSET skips groups before LIMIT counts them. LIMIT 0 returns the bound columns without evaluating the projection.

Inner and left joins apply the aggregate HAVING semantics above to complete joined groups before output pagination. COUNT(column) excludes null-extended left-join cells, COUNT(DISTINCT expression) deduplicates its non-null values, and FILTER and expression arguments retain their meanings. Grouping by input columns, output aliases, positions or supported scalar expressions keeps the correct source occurrence, even when labels repeat. HAVING can refer to an unprojected aggregate, and SUM, AVG, MIN and MAX use their actual joined values instead of the row count. Errors have the same SQLSTATE and exact text as single-table HAVING queries.
