# `defra.pgwire.frame.length`: A typed message must fit its mandatory fields

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::frames::frontend_lengths_cover_the_required_fields", "wire::connection::tests::typed_lengths_include_their_own_header", "a_startup_is_not_checked_as_a_typed_frame"]

A typed PostgreSQL frontend message declares a signed length including its four length bytes but excluding its tag. Parse needs at least 8 bytes, Bind 12, Describe and Close 6, Execute 9, Query and CopyFail 5. Other messages need at least 4; a Sync with no body is valid. Startup and encryption negotiation are not typed messages: a startup is limited only by pgwire's startup length limit, and one over it closes the connection without a frame-length error.

Once the header is complete, a shorter length ends the session with `FATAL` SQLSTATE `08P01`, `invalid frontend message length`, without a `ReadyForQuery`. The bytes of any following message do not count toward the minimum.

# `defra.pgwire.prepared.arity`: Describe and Bind agree on the prepared statement's parameter count

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::prepared::describe_and_bind_use_the_same_parameter_count", "pg_compat::prepared::execute_preserves_literal_parameter_text", "bridge::tests::count_params_basic", "bridge::tests::count_params_checks_wire_range", "bridge::tests::count_params_follows_the_lexer", "bridge::tests::substitute_only_scanned_parameters", "parse_rejects_oversized_parameter_before_describe", "describe_uses_declared_and_inferred_arity", "bind_requires_exact_prepared_arity"]

On DefraDB's PostgreSQL wire endpoint, Parse fixes the number of parameter slots to the larger of the number of parameter types the client declares and the highest positional parameter named in the SQL. With no positional parameters the SQL contributes zero. Repeating a parameter does not add a slot. Text resembling a positional parameter in a literal value (including a dollar-quoted value), a comment, or a quoted or unquoted identifier does not create a slot. Execute substitutes bound values only at actual parameter positions and leaves that other text unchanged.

Every non-ASCII byte can continue an unquoted identifier or a dollar-quote tag. In `SELECT 1 AS x́$2`, the combining accent after `x` does not start a new token: `$2` belongs to the alias.

DefraDB counts declared types but does not perform PostgreSQL's parameter type inference. Statement Describe reports every slot as `TEXT` (OID 25), even for a different declared type. Gaps and unspecified types do not cause `42P18`: `SELECT $2` with no declarations and `SELECT $1` with declared OIDs `[0, 25]` each require two values and describe two `TEXT` slots.

The resolved count must fit in the wire's unsigned 16-bit count, from 0 through 65535. An actual positional parameter number must be from 1 through 65535. DefraDB treats `$0` and all oversized numbers alike, including digit strings PostgreSQL would reject as syntax errors (`42601`): Parse fails with SQLSTATE `42P02` and `parameter number must be between 1 and 65535`, without preparing a statement.

Bind must supply exactly that many values; an explicit SQL `NULL` counts as one value. A shorter or longer list is refused with SQLSTATE `08P01` and `bind message supplies {got} parameters, but prepared statement "{name}" requires {want}`. A count mismatch does not create a portal or send BindComplete.
