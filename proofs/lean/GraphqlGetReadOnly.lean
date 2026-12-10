/-!
# GraphqlGetReadOnly — a GraphQL GET refuses every mutation it could run

The story. A client sends a GraphQL document to `GET /graphql`, maybe with an
`operationName`. Before anything runs, the node's GET handler asks whether
the document could run a mutation (`selects_mutation`): with no
`operationName`, whether it holds any mutation; with one, whether a mutation
carries that name. If so the handler refuses the request. Otherwise the
executor reads the same text and picks the operations to run
(`parse_request_document`): all of them with no `operationName`, else those
the name names, failing when two operations come with no name or when it
would mix queries and mutations.

Who acts: the check and the executor, each reading the same text with the
same parser. Nothing here is temporal: the stop, the bare 503 and the
client's resend are the TLA+ model `proofs/tla/GraphqlGetReadOnly.tla`.

What must never happen:
* the executor runs a mutation the check let through;
* the check refuses a document the executor answers with reads alone.

The laws below show the check counts exactly the mutations the executor's
pick holds, so the first never happens and neither does the second. Text the
check's parser cannot read is let through, so the laws hold because the
check reads with the executor's parser; the last section shows what a
different parser, and the two other wrong checks, let happen.

Rust anchors: `crates/surfaces/http/src/handlers/graphql/query.rs`
`selects_mutation`, `graphql_get`;
`crates/engine/query/src/query_parse/parser.rs` `parse_document`,
`parse_request_document`.
-/

namespace GraphqlGetReadOnly

/-! ## 1. Documents -/

/-- What an operation does: read (a query, or a bare selection set) or
write (a mutation). -/
inductive Kind where
  -- a query, or a bare `{ ... }` selection set
  | query
  -- a mutation
  | mutation
  deriving DecidableEq

/-- One operation of a parsed document: its kind and its name, if any.
Names are numbers here: the check and the executor only compare them. -/
structure Op where
  -- what the operation does
  kind : Kind
  -- its name, or none for an anonymous operation
  name : Option Nat
  deriving DecidableEq

/-- The operation writes: it is a mutation. -/
def isMutation (op : Op) : Bool :=
  -- compare the kind with mutation
  op.kind == .mutation

/-- The operation reads: it is a query. -/
def isQuery (op : Op) : Bool :=
  -- compare the kind with query
  op.kind == .query

/-- Whether `operationName` picks operation `op`: every operation when no
name is given, else the operations carrying that name (an anonymous one
never). -/
def named (opName : Option Nat) (op : Op) : Bool :=
  -- look at the operationName
  match opName with
  -- no name given: every operation
  | none => true
  -- a name given: the operations that carry it
  | some n => op.name == some n

/-! ## 2. The check and the executor on a parsed document -/

/-- `selects_mutation` on a parsed document: some operation is a mutation
and `operationName` is absent or names it
(`operation_name.is_none_or(|name| mutation.name.as_deref() == Some(name))`). -/
def selectsMutation (doc : List Op) (opName : Option Nat) : Bool :=
  -- any operation that is a mutation the name picks
  doc.any fun op => isMutation op && named opName op

/-- The operations the executor considers: every operation with no
`operationName`, else those the name names (`parse_request_document`
skips the rest). -/
def selected (doc : List Op) (opName : Option Nat) : List Op :=
  -- keep the operations the name picks
  doc.filter (named opName)

/-- The executor answers an error and runs nothing: two or more operations
with no `operationName`, or queries and mutations picked together. -/
def fails (doc : List Op) (opName : Option Nat) : Bool :=
  -- more than one operation and no name to pick one
  (opName.isNone && 1 < doc.length) ||
    -- a mutation and a query picked together
    ((selected doc opName).any isMutation && (selected doc opName).any isQuery)

/-- The executor runs a mutation: it does not fail and picks one. -/
def runsMutation (doc : List Op) (opName : Option Nat) : Bool :=
  -- no failure, and some picked operation writes
  !fails doc opName && (selected doc opName).any isMutation

/-- The executor answers with reads alone: it does not fail and picks no
mutation (a name that picks nothing answers empty data). -/
def readsOnly (doc : List Op) (opName : Option Nat) : Bool :=
  -- no failure, and no picked operation writes
  !fails doc opName && !(selected doc opName).any isMutation

/-! ## 3. The check counts exactly what the executor picks -/

/-- The check refuses exactly when the executor's pick holds a mutation. -/
theorem check_is_the_executors_pick (doc : List Op) (opName : Option Nat) :
    selectsMutation doc opName = (selected doc opName).any isMutation := by
  -- one operation at a time
  induction doc with
  -- no operation: neither holds a mutation
  | nil => rfl
  -- an operation in front of the rest
  | cons op rest ih =>
    -- unfold both sides one step
    simp only [selectsMutation, selected, List.any_cons, List.filter_cons] at ih ⊢
    -- either the name picks the operation or it does not
    cases h : named opName op <;> simp [ih]

/-- Every mutation the executor would run is one the check refuses. -/
theorem every_mutation_it_runs_is_refused (doc : List Op) (opName : Option Nat)
    (h : runsMutation doc opName = true) :
    selectsMutation doc opName = true := by
  -- running a mutation means the pick holds one
  simp only [runsMutation, Bool.and_eq_true] at h
  -- and the check is the pick
  rw [check_is_the_executors_pick]
  -- the second half of the hypothesis
  exact h.2

/-- A document the check refuses is never one the executor answers with
reads alone. -/
theorem a_refused_get_would_not_read (doc : List Op) (opName : Option Nat)
    (h : selectsMutation doc opName = true) :
    readsOnly doc opName = false := by
  -- the check is the pick, so the pick holds a mutation
  rw [check_is_the_executors_pick] at h
  -- then reading alone is ruled out
  simp [readsOnly, h]

/-- A document the executor answers with reads alone passes the check: the
query an `operationName` picks out of a document that also holds a
mutation still runs. -/
theorem a_read_is_never_refused (doc : List Op) (opName : Option Nat)
    (h : readsOnly doc opName = true) :
    selectsMutation doc opName = false := by
  -- either the check refuses or it does not
  cases hs : selectsMutation doc opName with
  -- it does not: done
  | false => rfl
  -- it does: then the document would not read alone
  | true => simp [a_refused_get_would_not_read doc opName hs] at h

/-! ## 4. Text, read with one parser -/

/-- Both the check and the executor read the text with the same parser,
`graphql_parser::parse_query`: some document, or none when it fails. -/
abbrev Parser := String → Option (List Op)

/-- The handler's check on the text: refuse when the parser reads a
document that selects a mutation; text it cannot read is let through. -/
def check (parse : Parser) (text : String) (opName : Option Nat) : Bool :=
  -- look at what the parser reads
  match parse text with
  -- unreadable: let through
  | none => false
  -- a document: refuse when it selects a mutation
  | some doc => selectsMutation doc opName

/-- The executor on the text: it runs a mutation only when its parser reads
a document and it would run one there. -/
def executorWrites (parse : Parser) (text : String) (opName : Option Nat) :
    Bool :=
  -- look at what the parser reads
  match parse text with
  -- unreadable: an error, nothing runs
  | none => false
  -- a document: whether a mutation runs
  | some doc => runsMutation doc opName

/-- The executor answers the text with reads alone. -/
def executorReads (parse : Parser) (text : String) (opName : Option Nat) :
    Bool :=
  -- look at what the parser reads
  match parse text with
  -- unreadable: an error, not an answer
  | none => false
  -- a document: whether it reads alone
  | some doc => readsOnly doc opName

/-- A GET the check lets through writes nothing, whatever its text. -/
theorem a_get_never_writes (parse : Parser) (text : String)
    (opName : Option Nat) (h : check parse text opName = false) :
    executorWrites parse text opName = false := by
  -- look at what the shared parser reads
  cases hp : parse text with
  -- unreadable: the executor runs nothing either
  | none => simp [executorWrites, hp]
  -- a document: the check let it through, so it runs no mutation
  | some doc =>
    -- the check on that document said no
    simp only [check, hp] at h
    -- either the executor runs a mutation or it does not
    cases hr : runsMutation doc opName with
    -- it does not: done
    | false => simp [executorWrites, hp, hr]
    -- it does: then the check would have refused
    | true => simp [every_mutation_it_runs_is_refused doc opName hr] at h

/-- A GET the executor answers with reads alone is let through. -/
theorem a_read_get_is_answered (parse : Parser) (text : String)
    (opName : Option Nat) (h : executorReads parse text opName = true) :
    check parse text opName = false := by
  -- look at what the shared parser reads
  cases hp : parse text with
  -- unreadable: no read to answer
  | none => simp [executorReads, hp] at h
  -- a document that reads alone passes the check
  | some doc =>
    -- the executor's answer on that document reads alone
    simp only [executorReads, hp] at h
    -- so the check on it says no
    simp [check, hp, a_read_is_never_refused doc opName h]

/-! ## 5. What each wrong check lets happen -/

/-- `mutation { add_User(...) }` sent alone with no `operationName`. -/
def lone : List Op :=
  -- one anonymous mutation
  [⟨.mutation, none⟩]

/-- `query Read { ... } mutation Write { ... }`, `Read` = 1, `Write` = 2. -/
def mixed : List Op :=
  -- a named query, then a named mutation
  [⟨.query, some 1⟩, ⟨.mutation, some 2⟩]

/-- No check at all (Go, and main before #3828): the executor runs the lone
mutation. -/
theorem unchecked_get_writes : runsMutation lone none = true := by
  -- compute
  decide

/-- A check written with `is_some_and` in place of `is_none_or`: with no
`operationName` it counts no mutation. -/
def selectsNamedOnly (doc : List Op) (opName : Option Nat) : Bool :=
  -- a mutation, and a name that is given and matches
  doc.any fun op => isMutation op && opName.isSome && op.name == opName

/-- RED witness: that check lets the lone mutation through, and it runs. -/
theorem named_only_lets_a_mutation_run :
    selectsNamedOnly lone none = false ∧ runsMutation lone none = true := by
  -- compute both
  decide

/-- A check that counts every mutation and ignores `operationName`. -/
def selectsAnyMutation (doc : List Op) (_opName : Option Nat) : Bool :=
  -- any mutation at all
  doc.any isMutation

/-- RED witness: that check refuses `Read` picked out of the mixed
document, which the executor answers with the query alone. -/
theorem any_mutation_refuses_a_read :
    selectsAnyMutation mixed (some 1) = true ∧ readsOnly mixed (some 1) = true := by
  -- compute both
  decide

/-- RED witness: a check whose parser fails on text the executor's parser
reads lets that text's mutation run. -/
theorem another_parser_lets_a_mutation_run :
    check (fun _ => none) "mutation { add_User }" none = false ∧
      executorWrites (fun _ => some lone) "mutation { add_User }" none = true := by
  -- compute both
  decide

end GraphqlGetReadOnly
