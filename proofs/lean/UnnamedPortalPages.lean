/-!
A client requests one row at a time from the unnamed portal.
A suspended read or write must resume at the next row, even at the named limit.
Closing or replacing the portal must never pass its rows or count to the next query.

Rust: crates/database/pg-compat/src/wire/connection.rs
`begin_execute`, `end_execute`
-/
namespace UnnamedPortalPages -- A client requests one row at a time from the unnamed portal.

def takePage (seen : Nat) (rest : List Nat) : Nat × List Nat := -- Count one row when one is ready.
  match rest with -- The remaining rows belong to this binding only.
  | [] => (seen, []) -- A final empty fetch keeps the total.
  | _ :: tail => (seen + 1, tail) -- Resume after the row just sent.

-- Two requests cannot replay the first row or skip the second one.
theorem resume (a b : Nat) (tail : List Nat) : -- Start from any two rows and an arbitrary suffix.
    let first := takePage 0 (a :: b :: tail) -- Stop after a.
    first.2 = b :: tail ∧ takePage first.1 first.2 = (2, tail) := by -- Only the suffix remains after b.
  exact ⟨rfl, rfl⟩ -- Each fetch advances by one cell.

-- When the last full page suspended, one more request reports the entire count.
theorem finish (sent : Nat) : takePage sent [] = (sent, []) := by -- Nothing else is read or written.
  rfl -- An empty result cannot add another row.

end UnnamedPortalPages -- Resume the saved stream and count only rows of the current binding.
