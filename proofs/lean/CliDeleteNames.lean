/-!
A CLI user can select collections for deletion with repeated name flags
or one positional list. The client must never discard a flag, split one
operation, change active-only mode or send a request for missing or mixed
name sources.

Rust: crates/entry-points/cli/src/commands/client/collection/mod.rs
`CollectionDeleteArgs`, `CollectionArgs::execute`
-/
namespace CliDeleteNames -- A CLI user can select collections for deletion with repeated name flags

def dispatch (flags positional : List Nat) (active : Bool) : Option (List Nat × Bool) := -- Lists retain the original input order.
  match flags, positional with -- Exactly one source may supply names.
  | [], [] => none -- Refuse a missing target.
  | [], names | names, [] => some (names, active) -- Use a single request for the entire list.
  | _, _ => none -- Never guess when both sources are present.

-- A populated flag list must have the same effect as the matching positional list.
theorem flags (x : Nat) (xs : List Nat) (active : Bool) : -- Compare any number of names and either active mode.
    dispatch (x::xs) [] active = dispatch [] (x::xs) active := rfl -- The request preserves the list and mode.

-- The client must never delete an arbitrary subset when two sources disagree.
theorem mixed (x y : Nat) (xs ys : List Nat) (active : Bool) : -- Each source has at least one name.
    dispatch (x::xs) (y::ys) active = none := rfl -- No request can be built.

-- An empty invocation has no deletion target.
theorem missing (active : Bool) : dispatch [] [] active = none := rfl -- Both modes require a name.

end CliDeleteNames -- A single source supplies all names for one ordered deletion request.
