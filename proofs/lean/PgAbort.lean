-- A Postgres client can write transaction control as words, quoted
-- identifiers, longer words or string literals. Rust classifies the SQL tokens
-- before parsing: only an unquoted ABORT word, optionally followed by WORK or
-- TRANSACTION, optionally followed by AND [NO] CHAIN, and optionally one
-- semicolon, is the ABORT transaction command. Tokenization, whitespace and
-- comments are outside this model.
-- Rust: crates/database/pg-compat/src/bridge/params.rs is_abort_transaction,
-- is_transaction_control; crates/database/pg-compat/src/bridge/mod.rs
-- parse_statement.
namespace PgAbort

-- The token forms that matter to the ABORT decision.
inductive Token where
  | abortWord      -- an unquoted ABORT command word
  | workWord       -- the optional WORK modifier
  | transactionWord -- the optional TRANSACTION modifier
  | andWord        -- the optional AND before CHAIN
  | noWord         -- the optional NO before CHAIN
  | chainWord      -- the optional CHAIN word
  | semicolon      -- a statement-ending semicolon
  | quotedAbort    -- double-quoted identifier spelling ABORT
  | longerAbort    -- an unquoted word such as ABORTED
  | stringAbort    -- a single-quoted string literal spelling ABORT
  | other          -- any other token
deriving DecidableEq

-- The allowed suffix after ABORT and any WORK or TRANSACTION modifier.
def chainTails : List (List Token) :=
  [ [],
    [Token.semicolon],
    [Token.andWord, Token.chainWord],
    [Token.andWord, Token.chainWord, Token.semicolon],
    [Token.andWord, Token.noWord, Token.chainWord],
    [Token.andWord, Token.noWord, Token.chainWord, Token.semicolon] ]

def isChainTail (tokens : List Token) : Bool :=
  decide (tokens ∈ chainTails)

-- The exact command recognizer: one ABORT word, an optional WORK or
-- TRANSACTION modifier, an optional AND [NO] CHAIN clause, and an optional
-- semicolon, with nothing else.
def isAbort : List Token → Bool
  | Token.abortWord :: Token.workWord :: rest => isChainTail rest
  | Token.abortWord :: Token.transactionWord :: rest => isChainTail rest
  | Token.abortWord :: rest => isChainTail rest
  | _ => false

-- The suffix recognizer accepts exactly the documented chain and semicolon
-- forms.
theorem isChainTail_iff (tokens : List Token) :
    isChainTail tokens = true ↔ tokens ∈ chainTails := by
  simp [isChainTail]

-- A recognized ABORT command must start with an unquoted ABORT word.
theorem isAbort_requires_abort_first (tokens : List Token)
    (h : isAbort tokens = true) :
    ∃ rest, tokens = Token.abortWord :: rest := by
  cases tokens with
  | nil => simp [isAbort] at h
  | cons first rest =>
    cases first with
    | abortWord => exact ⟨rest, rfl⟩
    | workWord => simp [isAbort] at h
    | transactionWord => simp [isAbort] at h
    | andWord => simp [isAbort] at h
    | noWord => simp [isAbort] at h
    | chainWord => simp [isAbort] at h
    | semicolon => simp [isAbort] at h
    | quotedAbort => simp [isAbort] at h
    | longerAbort => simp [isAbort] at h
    | stringAbort => simp [isAbort] at h
    | other => simp [isAbort] at h

-- The optional PostgreSQL modifiers and chain clause are accepted.
theorem modifiers_and_chain_are_accepted :
    isAbort [Token.abortWord, Token.transactionWord, Token.andWord,
      Token.noWord, Token.chainWord, Token.semicolon] = true := by
  decide

-- Quoted ABORT, a longer word and a string literal never start a transaction
-- control command, whatever follows them.
theorem lookalike_not_abort (lookalike : Token) (rest : List Token)
    (h : lookalike ≠ Token.abortWord) : isAbort (lookalike :: rest) = false := by
  cases lookalike <;> simp [isAbort] at h ⊢

end PgAbort
