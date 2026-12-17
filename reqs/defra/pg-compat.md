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

# `defra.pg_compat.having.compound_predicates`: HAVING respects Boolean precedence

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::having_preserves_boolean_precedence_over_pg", "handler::query_aggregate::tests::having_preserves_compound_operator_precedence"]

Grouped `HAVING` predicates combine supported comparisons with `AND` and `OR`. `AND` binds more tightly than `OR`, and parentheses override that precedence. Comparisons support `=`, `!=`, `<>`, `<`, `<=`, `>`, and `>=`. An unsupported binary operator fails with SQLSTATE `42601` and `unsupported SQL: unsupported HAVING operator: <operator>`. Other predicate forms fail with SQLSTATE `42601` and `unsupported SQL: unsupported HAVING expression: <expression>`.

These requirements cover only an explicit `GROUP BY` list over a single `FROM` table. `GROUP BY ALL` does not reach the grouped binder. The existing ungrouped aggregate and explicit join paths ignore `HAVING`. With a comma-separated `FROM` list, the grouped binder can apply `HAVING` to the first table alone, ignoring later items even when they contain a join. Clients cannot rely on these forms for grouped filtering.

# `defra.pg_compat.tls`: The Postgres wire endpoint supports hybrid TLS

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::tls::pg_wire_tls_negotiates_hybrid_and_requires_tls"]

When `api.pubkey_path` and `api.privkey_path` are configured, the Postgres wire endpoint accepts both an `SSLRequest` followed by TLS and a direct TLS ClientHello, using the same certificate files and rustls/AWS-LC provider as HTTPS, which prefers `X25519MLKEM768`. A TLS client negotiates `X25519MLKEM768` when it offers that group, and `ClientInfo::is_secure` reports true for the session. With `api.pg_require_tls` set, a client that sends a startup packet without TLS is refused with a fatal SQLSTATE `28000` error saying `TLS is required on this Postgres endpoint`; without the setting, plaintext remains accepted. Configuring `api.pg_require_tls` without both certificate paths is invalid.
