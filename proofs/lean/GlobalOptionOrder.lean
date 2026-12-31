/-!
An operator passes one global option twice and may place a command between the values.
The last explicit value must win, never a default or the earlier value. Moving a flag must not
cause a conflict. Lists must still accumulate and duplicate local flags must still conflict.

Rust: crates/entry-points/cli/src/cli.rs
`global_precedence`, `Cli`
-/
namespace GlobalOptionOrder -- An operator passes one global option twice and may place a command between the values.

def selected (fallback : Nat) (before after : Option Nat) : Nat := -- Keep each command level’s last value.
  after.getD (before.getD fallback) -- A later explicit value outranks the earlier level and the environment.

-- Moving the command between two values cannot change the winner.
theorem placement (env x y : Nat) : selected env (some x) (some y) = selected env (some y) none ∧ -- Split or before.
    selected env (some x) (some y) = selected env none (some y) := by -- Split or after.
  exact ⟨rfl, rfl⟩ -- The final explicit value is y in all three cases.

-- An environment setting is used only in the absence of a flag.
theorem fallback (env x : Nat) : selected env none none = env ∧ selected env (some x) none = x := by -- Compare omitted and explicit options.
  exact ⟨rfl, rfl⟩ -- An omitted option at the child level does not rewrite the parent.

end GlobalOptionOrder -- Only global single-value arguments use the last explicit value.
