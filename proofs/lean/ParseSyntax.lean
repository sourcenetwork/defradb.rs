/-!
A client pipelines a Parse and a second valid statement before Sync.
Bad syntax must never install either name or acknowledge either Parse. Sync must let the client retry.
A valid placeholder, an empty query and a comment-only query must never be rejected as malformed.

Rust: crates/database/pg-compat/src/handler/protocol.rs
`DefraQueryParser::parse_sql`
-/
namespace ParseSyntax -- A client pipelines a Parse and a second valid statement before Sync.

-- A message can install its name only while the group is healthy and its syntax is valid.
def admit (recovering valid : Bool) := !recovering && valid -- Recovery skips even well-formed input.

-- Reject bad syntax before publishing either the statement or a success reply.
theorem rejected (recovering : Bool) : admit recovering false = false := by -- Both ready and recovering groups reject it.
  cases recovering <;> rfl -- Invalid SQL never reaches storage.

-- Until Sync, the next message cannot become a registered statement.
theorem skipped (valid : Bool) : admit true valid = false := by -- The second statement may itself be valid.
  rfl -- Recovery blocks the whole remainder of the group.

-- After Sync the client may register the previously skipped name.
theorem retry : admit false true = true := by -- A valid statement begins a new group.
  rfl -- The recovery flag is clear.

end ParseSyntax -- Only admitted statements are stored and acknowledged.
