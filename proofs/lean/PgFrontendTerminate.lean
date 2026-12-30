/-!
A PostgreSQL client sends Terminate but leaves its write side open while waiting for EOF.
The listener must never wait for another message or send a reply to Terminate.
Closing a prepared statement must never end an otherwise usable connection.

Rust: crates/database/pg-compat/src/wire/process.rs
`run`
-/
namespace PgFrontendTerminate -- A PostgreSQL client sends Terminate but leaves its write side open while waiting for EOF.

inductive Message where -- Distinguish closing a resource from ending the connection.
  | terminate | closeStatement -- Both are valid messages from the driver.

def finish : Message → Bool × Bool -- Observe whether another read follows and whether a reply is sent.
  | .terminate => (false, false) -- End the connection without waiting for a half-close.
  | .closeStatement => (true, true) -- Acknowledge Close and keep reading.

-- A client waiting for EOF does not have to send another byte.
theorem no_read : (finish .terminate).1 = false := rfl -- There is no next receive.

-- Terminate does not require any backend response.
theorem no_reply : (finish .terminate).2 = false := rfl -- EOF itself finishes the exchange.

-- Closing one statement leaves the wire available.
theorem keep_connection : finish .closeStatement = (true, true) := rfl -- Acknowledge and allow another query.

end PgFrontendTerminate -- Terminate finishes silently and Close preserves the connection.
