/-!
A client binds another statement to a portal name it already uses.
A duplicate named Bind must report 42P03, never replace the result or reset its saved count.
The client must not receive a second completion or run later work before Sync. Closing a name
must allow reuse, and the unnamed portal must still accept a replacement.

Rust: crates/database/pg-compat/src/wire/connection.rs
`check_bind`
-/
namespace PortalRebind -- A client binds another statement to a portal name it already uses.

def bind (named : Bool) (existing : Option Nat) (next : Nat) : Bool × Option Nat := -- Return acceptance and selected query.
  if named && existing.isSome then (false, existing) else (true, some next) -- Only live names can conflict.

-- A duplicate cannot change the selected query.
theorem duplicate (old next : Nat) : bind true (some old) next = (false, some old) := by -- Observe the refusal and the stored query.
  rfl -- Preserve the original binding.

-- A closed name is free for a new result.
theorem closed (next : Nat) : bind true none next = (true, some next) := by -- Close removes the binding first.
  rfl -- An absent name has no conflict.

-- The unnamed slot always accepts the latest result.
theorem unnamed (old : Option Nat) (next : Nat) : bind false old next = (true, some next) := by -- A prior unnamed result may exist.
  rfl -- The conflict rule applies only to names.

end PortalRebind -- Only a free name or the unnamed slot can accept a replacement.
