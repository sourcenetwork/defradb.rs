/-!
A PostgreSQL client names the encoding it will use for text.
A missing setting or supported alias must not block a UTF8 session or advertise the wrong encoding.
An unsupported value must never reach readiness. Its fatal error must report SQLSTATE 22023
and close the connection without a ReadyForQuery message.

Rust: crates/database/pg-compat/src/handler/auth.rs
`on_startup`
Rust: crates/database/pg-compat/src/wire/process.rs
`report`
-/
namespace ClientEncoding -- A PostgreSQL client names the encoding it will use for text.

inductive Request where -- Classify the startup parameter before authentication finishes.
  | omitted | utf8 | alias | unsupported -- Aliases include UTF-8, UNICODE and accepted case variants.

def startup : Request → Option String -- Success reports the actual encoding.
  | .unsupported => none -- An unsupported client never reaches readiness.
  | _ => some "UTF8" -- Use the same encoding for omission and every supported name.

-- Supported choices must all advertise UTF8.
theorem advertised (request : Request) (h : request ≠ .unsupported) : -- The name is valid or absent.
    startup request = some "UTF8" := by -- The server can exchange UTF-8 text.
  cases request <;> first | rfl | exact False.elim (h rfl) -- Only the refused case contradicts the premise.

-- An unknown encoding must not start a UTF8 session by accident.
theorem refused : startup .unsupported = none := by -- Do not advertise a substitute.
  rfl -- Stop before any ready response.

end ClientEncoding -- Only compatible clients reach readiness.
