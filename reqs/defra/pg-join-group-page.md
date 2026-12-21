# `defra.pg_compat.join.group_page`: Page complete join groups

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::join_width::a_join_page_counts_the_whole_third_group", "pg_compat::join_width::a_grouped_join_describes_and_counts_the_qualified_key", "handler::query_join::walk_tests::sql_limit_visits_only_the_needed_database_join_paths", "handler::query_join::width::a_miss_groups_with_null_but_not_empty_text"]

For a PostgreSQL join with `GROUP BY` and `COUNT(*)`, `LIMIT 1 OFFSET 2` returns the third group of the unpaged result with its full count. `LIMIT 0` returns the same columns and no rows. `LIMIT NULL` and `OFFSET NULL` have the same effect as omitting the respective clause. A missing `LEFT JOIN` key forms a SQL `NULL` group, distinct from the group for an empty string.

A qualified grouping key uses the named table occurrence, even if another table has a column with that name. A selected alias changes the output label, not the source of the key. Describe and Execute retain the key's declared type, including `DOUBLE PRECISION`.

A grouped page indexes its keys, so counting 10,000 paths with distinct keys costs a hash lookup per path instead of a scan of every earlier group.

Grouping by `s.code` does not also group by `p.code`. Selecting both with only `s.code` grouped fails with `42803`, `column "code" must appear in the GROUP BY clause or be used in an aggregate function`.
