# `defra.pg_compat.transaction.abort`: `ABORT` rolls back like `ROLLBACK`

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::abort::abort_rolls_back_live_and_failed_transactions", "bridge::tests::abort_rolls_back_and_lookalikes_are_not_transaction_control"]

`ABORT`, with PostgreSQL's optional `WORK` or `TRANSACTION` and `AND [NO] CHAIN` clauses, ends a live or failed transaction exactly as `ROLLBACK`, including when it is surrounded by whitespace or comments or followed by a semicolon. It returns the `ROLLBACK` command tag and an idle `ReadyForQuery` state, so the next statement runs on the same connection. A quoted identifier, a longer word, a string literal, `ABORT` after another statement, or extra trailing tokens are not transaction control.
