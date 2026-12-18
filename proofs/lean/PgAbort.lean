-- A Postgres client can write transaction control as words, quoted
-- identifiers, longer words or string literals. Rust classifies the SQL tokens
-- before parsing: only one unquoted ABORT word, optionally followed by one
-- semicolon, is the ABORT transaction command. Tokenization, whitespace and
-- comments are outside this model.
-- Rust: crates/database/pg-compat/src/bridge/params.rs is_abort_transaction,
-- is_transaction_control; crates/database/pg-compat/src/bridge/mod.rs
-- sql_to_graphql_typed.
namespace PgAbort

-- The token forms that matter to the ABORT decision.
inductive Token where
  | abortWord      -- an unquoted ABORT command word
  | semicolon      -- a statement-ending semicolon
  | quotedAbort    -- twice-quoted identifier spelling ABORT
  | longerAbort    -- an unquoted word such as ABORTED
  | stringAbort    -- a single-quoted string literal spelling ABORT
  | other          -- any other token
deriving DecidableEq

-- The exact command recognizer: one ABORT word, optionally followed by one
-- semicolon, and nothing else.
def isAbort : List Token → Bool
  | [Token.abortWord] => true
  | [Token.abortWord, Token.semicolon] => true
  | _ => false

-- The recognizer accepts exactly an ABORT word with zero or one semicolon.
theorem isAbort_iff (tokens : List Token) :
    isAbort tokens = true ↔
      tokens = [Token.abortWord] ∨
      tokens = [Token.abortWord, Token.semicolon] := by
  cases tokens with
  | nil => simp [isAbort]
  | cons first rest =>
    cases first <;> cases rest with
    | nil => simp [isAbort]
    | cons second tail =>
      cases second <;> cases tail <;> simp [isAbort]

-- Quoted ABORT, a longer word and a string literal never start a transaction
-- control command, whatever follows them.
theorem lookalike_not_abort (lookalike : Token) (rest : List Token)
    (h : lookalike ≠ Token.abortWord) : isAbort (lookalike :: rest) = false := by
  cases lookalike <;> cases rest <;> simp [isAbort] at h ⊢

end PgAbort
