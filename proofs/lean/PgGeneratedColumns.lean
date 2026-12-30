/-!
A client declares an identity or a computed PostgreSQL column.
The bridge cannot generate its value, so it must not promise the rule or publish any keys.
An ordinary column remains writable.

Rust: crates/database/pg-compat/src/bridge/ddl.rs
`translate_create_table`, `translate_alter_table`, `reject_generated_column`
-/
namespace PgGeneratedColumns -- A client declares an identity or a computed PostgreSQL column.

inductive Rule where -- How the client expects a column to get its value.
  | plain -- The client supplies the value.
  | always -- The database must supply the identity.
  | byDefault -- The database supplies an omitted identity.
  | computed -- The database must evaluate an expression.

def ordinary : Rule → Bool -- Only ordinary fields have the requested semantics today.
  | .plain => true -- No generation rule is needed.
  | _ => false -- All generation rules require refusal.

def allowed (columns : List Rule) : Bool := columns.all ordinary -- Validate the complete statement before publishing keys.

-- A generated field anywhere in the list prevents all effects, even after ordinary columns.
theorem blocked (before after : List Rule) (r : Rule) (h : r ≠ .plain) : -- Put an unsupported rule between any two groups.
    allowed (before ++ r :: after) = false := by -- The whole definition must be refused.
  cases r <;> simp_all [allowed, ordinary, List.all_append] -- None of the three generated forms can pass.

-- The same columns without generation remain usable.
theorem plain : allowed [.plain, .plain] = true := by -- A two-field control table needs no rules.
  rfl -- Both ordinary fields pass.

end PgGeneratedColumns -- Only ordinary columns may be installed.
