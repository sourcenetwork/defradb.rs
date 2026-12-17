-- A client can put cast-like text inside a comment or a literal. Rust checks
-- adjacent SQL tokens, never bytes inside a token. Each window reports whether
-- it is a double colon and an unquoted regclass word. Non-matches must not
-- shorten the prefix. Tokenization and operand parsing are outside this model.
-- Rust: crates/database/pg-compat/src/handler/mod.rs extract_regclass_table.
namespace PgRegclass

-- Each possible window start has one yes/no answer. Stop at the first yes.
def locate : List Bool → Nat
  | [] => 0 -- No more candidate positions.
  | true :: _ => 0 -- The marker starts here.
  | false :: rest => 1 + locate rest -- Try the next window.

-- The first matching window starts exactly after the preceding non-matches.
theorem first_marker {α : Type} (before : List α) (rest : List Bool) :
    locate (before.map (fun _ => false) ++ true :: rest) = before.length := by
  induction before with
  | nil => rfl -- The very first window matches.
  | cons _ tail ih => simp [locate, ih, Nat.add_comm] -- Skip a non-match.

-- Cutting the original input at that window preserves its entire prefix.
theorem keeps_prefix {α : Type} (before after : List α) (rest : List Bool) :
    (before ++ after).take (locate (before.map (fun _ => false) ++ true :: rest)) = before := by
  rw [first_marker] -- The cut is the number of preceding non-matches.
  simp -- Taking exactly that many elements preserves the prefix.

end PgRegclass
