# `defra.pg_compat.join.aggregates`: Grouped JOIN aggregates use matched values

- **Parents:** ["defra.pg_compat.join.group_page"]
- **Scenarios:** ["pg_compat::join_width::grouped_join_aggregates_use_matched_values_in_select_order"]

A grouped join evaluates `COUNT(*)`, `COUNT(column)`, `SUM`, `AVG`, `MIN` and `MAX` over each complete joined path's matched row values. `COUNT(*)` counts every path, while `COUNT(column)` and the value aggregates ignore a missing or SQL `NULL` operand. `SUM`, `AVG`, `MIN` and `MAX` return SQL `NULL` when a group has no non-null operand.

Aggregate functions and grouping keys appear in the order selected by the query, with their declared PostgreSQL result types: `COUNT` is `bigint`, integer `SUM`, `MIN` and `MAX` are `bigint`, and `AVG` is `double precision`. A qualified aggregate operand resolves through its table occurrence just as a qualified grouping key does.
