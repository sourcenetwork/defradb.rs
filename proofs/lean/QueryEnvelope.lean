/-!
A CLI user receives HTTP success and expects a GraphQL result or the server’s errors.
A missing data member must never turn an empty reply into success. Explicit null is data.
Errors must not be dropped, even with partial data, and their extensions must remain visible.

Rust: crates/entry-points/cli/src/commands/client/http_client/types.rs
`present_data`, `try_from`
-/
namespace QueryEnvelope -- A CLI user receives HTTP success and expects a GraphQL result or the server’s errors.

inductive Data where -- An absent member is not the same as an explicit null.
  | absent | null | value -- A value covers every other valid payload.

def valid (data : Data) (errors : Nat) : Bool := -- The number of errors matters, not whether a list was present.
  match data with -- Check presence before converting null to an optional value.
  | .absent => decide (errors ≠ 0) -- Without data an actual error is required.
  | _ => true -- Even an explicit null is a result.

-- No errors and no data is a protocol error.
theorem missing : valid .absent 0 = false := by -- This includes an empty errors list.
  rfl -- The empty envelope fails the check.

-- Null with no errors remains a valid reply.
theorem explicit : valid .null 0 = true := by -- An explicit null remains distinguishable from absence.
  rfl -- The server supplied the member.

-- Errors must reach the caller regardless of data presence.
theorem errors (d : Data) (n : Nat) : valid d (n + 1) = true := by -- At least one error was sent.
  cases d <;> rfl -- Each data shape can carry errors.

end QueryEnvelope -- Only envelopes containing data or actual errors reach the CLI.
