# `defra.pg_compat.catalog`: Catalog routing follows parsed table references

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::catalog_routing::catalog_routing_keeps_user_tables_and_catalog_projections_consistent", "bridge::catalog::tests::comments_and_user_tables_do_not_route_to_catalog", "bridge::catalog::tests::a_catalog_projection_keeps_its_column_and_alias", "bridge::catalog::tests::unsupported_catalog_shapes_are_refused"]

Only a parsed reference to a supported `information_schema` or `pg_catalog` relation routes a query through catalog handling. A catalog spelling in a comment, a cast, or a user table such as `pg_events` leaves the query on the normal SQL translation path.

A catalog query selects supported columns in SELECT order and preserves their aliases. Describe and Execute return the same columns, including when filtering leaves no rows. Supported filters combine column comparisons with `AND`, `OR`, `NOT`, `IS NULL` and `IS NOT NULL`; `ORDER BY`, `LIMIT` and `OFFSET` apply to the catalog rows.

Metadata shapes that cannot be evaluated are refused with SQLSTATE `0A000` and an `unsupported SQL: ...` message instead of silently ignoring the clause. This includes aggregates, grouping or `HAVING` (except the synthetic `pg_index`/`pg_attribute` primary-key lookup), set operations, CTEs, distinct, and unsupported catalog tables.
