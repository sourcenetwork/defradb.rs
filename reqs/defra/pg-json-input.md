# `defra.pg_compat.json_input`: SQL writes store JSON values

- **Parents:** ["defra"]
- **Scenarios:** ["pg_compat::json_input::writes_store_json_values_not_their_source_text"]

For `JSON` and `JSONB` columns, `INSERT`, `UPDATE` and `ON CONFLICT` read SQL string literals and bound text as JSON documents. For example, `'{"n":7}'` stores an object, `'7'` stores a number, and `'"7"'` stores a string. Arrays and nested objects retain their structure, including keys with spaces or punctuation. A top-level JSON null and SQL `NULL` both store a null field. `TEXT` fields keep the supplied text.

An equality filter on a `JSON` or `JSONB` field interprets quoted input the same way. For example, `WHERE payload = '7'` matches the number 7, not the string "7". `SELECT`, `UPDATE` and `DELETE` use the same comparison, including when a parameter supplies the value.

Malformed JSON fails with SQLSTATE `22P02` and `invalid input syntax for type json` before any row is written, including earlier rows of a multi-row statement. This applies to filter operands, the input of a row that would be skipped on conflict and a conflict assignment that would not run.
