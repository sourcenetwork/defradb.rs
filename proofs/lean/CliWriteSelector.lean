/-!
A CLI user targets a document update or deletion by ID or by a filter.
The client must never silently pick a winner or send a request with both selectors in either order.
It must never write without a selector or substitute a different target when just one is supplied.

Rust: crates/entry-points/cli/src/commands/client/document.rs
`DocumentUpdateArgs`, `DocumentDeleteArgs`
-/
namespace CliWriteSelector -- A CLI user targets a document update or deletion by ID or by a filter.

inductive Action where -- Identify what the CLI can send or explain.
  | byId | byFilter | missing | conflict -- Only the first two are requests.

def choose : Bool → Bool → Action -- The option order does not affect presence.
  | true, true => .conflict -- Two targets are ambiguous.
  | true, false => .byId -- The ID alone names a document.
  | false, true => .byFilter -- A filter alone names the matching rows.
  | false, false => .missing -- There is no implicit target.

-- A mixed pair reports a conflict instead of dispatching a write.
theorem conflict : choose true true = .conflict := rfl -- Neither selector wins.

-- Both valid commands preserve their single supplied selector.
theorem single : choose true false = .byId ∧ choose false true = .byFilter := ⟨rfl, rfl⟩ -- Neither valid command is blocked.

-- No target cannot mean every document.
theorem missing : choose false false = .missing := rfl -- Explain the missing argument instead.

end CliWriteSelector -- Only unambiguous write selectors produce a request.
