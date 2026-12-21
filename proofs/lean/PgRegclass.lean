-- Rust: crates/database/pg-compat/src/bridge/catalog/predicates.rs regclass_of.
-- After binding the comparison, supported text casts and parentheses may
-- wrap a literal. Parsing, type classification and parameters are out of scope.
namespace PgRegclass

inductive Operand where
  | literal (name : String)
  | expression
  | nested (inner : Operand)
  | textCast (inner : Operand)

-- Resolve the literal without folding or reinterpreting its spelling.
def resolve : Operand → Option String
  | .literal name => if name.isEmpty then none else some name
  | .expression => none
  | .nested inner => resolve inner
  | .textCast inner => resolve inner

-- Generate arbitrary sequences of the two accepted wrappers.
def wrap : List Bool → Operand → Operand
  | [], operand => operand
  | true :: rest, operand => .textCast (wrap rest operand)
  | false :: rest, operand => .nested (wrap rest operand)

theorem through_wrappers (steps : List Bool) (operand : Operand) :
    resolve (wrap steps operand) = resolve operand := by
  induction steps with
  | nil => rfl
  | cons step rest ih => cases step <;> simp [wrap, resolve, ih]

theorem preserves_literal (steps : List Bool) (name : String) (h : name.isEmpty = false) :
    resolve (wrap steps (.literal name)) = some name := by
  rw [through_wrappers]
  simp [resolve, h]

theorem rejects_expression (steps : List Bool) :
    resolve (wrap steps .expression) = none := by
  rw [through_wrappers]
  rfl

end PgRegclass
