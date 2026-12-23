# `defra.pg_compat.identifier.fold`: Unquoted SQL identifiers fold to lower case

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::identifiers_fold_over_pg"]

An unquoted identifier in a pg-compat query resolves as its PostgreSQL lower-case spelling, so the same column named in different letter cases denotes one field. A quoted identifier keeps the exact spelling between its quotes. This applies to selected columns, filters, joins, grouping, HAVING aggregates and table/column identifiers alike. The GraphQL system field `_docID` keeps its canonical spelling after the fold.

DDL fields, INSERT columns and ON CONFLICT targets use the same spelling; an upsert updates only its matching row. Synthetic SELECT aliases have the same spelling in extended-protocol descriptions and returned rows. GraphQL-created mixed-case collections require quoted SQL table names. The existing `_docid` to `_docID` compatibility mapping applies in every identifier position.

RETURNING accepts qualified column references and column aliases: `RETURNING orders.Status AS Result` returns the status value under the folded output name `result`, not SQL syntax inside the GraphQL selection.

# `defra.pg_compat.having.exact_equality`: HAVING compares computed numbers without a tolerance

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having_tiny_average_is_not_zero", "pg_compat::having::implicit_groups_keep_expression_identity"]

Floating equality uses no tolerance: an average of 1e-17 is not zero. Integral operands remain exact instead of rounding through double precision, including adjacent values above 2^53. Null comparisons are unknown and do not pass HAVING.

# `defra.pg_compat.having.aggregate_binding`: HAVING identifies complete aggregate expressions

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having_binds_and_refuses_aggregates_over_pg", "pg_compat::having::implicit_groups_keep_expression_identity"]

HAVING identifies COUNT, SUM, AVG, MIN and MAX by their complete arguments and modifiers, independently of SELECT labels. Duplicate labels, multiple functions of the same kind, unprojected aggregates, reversed comparisons, FILTER, DISTINCT, ALL and supported expression arguments are evaluated rather than treated as another aggregate. Parentheses do not change the argument's meaning. COUNT(*) differs from COUNT(column), COUNT(NULL), COUNT(expression), and COUNT(DISTINCT expression).

Window aggregates fail with SQLSTATE 42601 and `unsupported SQL: aggregate window functions are not supported in HAVING queries`. Invalid aggregate arity fails with SQLSTATE 42601 and `unsupported SQL: aggregate functions require exactly one argument`. A non-finite literal fails with SQLSTATE 22003 and `numeric value out of range: <literal>`. A number and a nonnumeric text value fail with SQLSTATE 42804 and `values cannot be compared`.

# `defra.pg_compat.having.compound_predicates`: HAVING respects Boolean precedence

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having_preserves_boolean_precedence_over_pg", "pg_compat::having::grouped_values_are_filtered_before_pagination"]

HAVING preserves AND, OR, NOT, parentheses and SQL null truth. AND binds more tightly than OR. Comparisons support =, !=, <>, <, <=, > and >=. A non-Boolean predicate fails with SQLSTATE 42804 and `argument of HAVING must be type boolean`. An unsupported binary operator fails with SQLSTATE 42601 and `unsupported SQL: unsupported HAVING operator: <operator>`.

LIKE and ILIKE return NULL for a NULL pattern without validating ESCAPE. For a non-NULL pattern, ESCAPE defaults to backslash; an empty escape disables quoting. An escape longer than one character fails with SQLSTATE 22025 and `invalid escape string` even when the value is NULL. Otherwise a NULL value returns NULL without matching. NOT preserves either NULL result. During matching, `%` matches any sequence and `_` one character. A dangling escape fails with SQLSTATE 22025 and `LIKE pattern must not end with escape character`. An outer ORDER BY, OFFSET or LIMIT applies to the result of its parenthesized HAVING query.
