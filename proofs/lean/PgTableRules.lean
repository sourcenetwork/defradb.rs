/-
The story. A Postgres client makes a table with rules: some columns must have a
value (`NOT NULL`, a primary key) and some columns together must not repeat
(`UNIQUE`, a primary key). Clients then add rows, one statement at a time, and a
statement may add several. The table looks at each row before it stores it, and
stores it only if the row has every value it must have and repeats no key of a
row already there. A NULL is no value and equals nothing, so a key with a NULL
in it repeats nothing.

What must never happen: a stored row lacks a value it must have; two stored rows
share a whole key; a refused statement leaves some of its rows behind; two rows
that differ are taken for the same because their keys read the same as text.

Rust: crates/database/db/src/collection/validation.rs validate_document and
crates/database/db/src/index/manager/unique.rs. Parsing, column types and the
storage of a row are out of scope.
-/
namespace PgTableRules

-- A cell is a value, or NULL.
abbrev Row := List (Option Nat)

-- The cells of a row under a key.
def keyOf (cols : List Nat) (row : Row) : List (Option Nat) :=
  cols.map fun i => row.getD i none

-- Two rows collide on a key when it is equal and has no NULL in it.
def collides (cols : List Nat) (a b : Row) : Bool :=
  keyOf cols a == keyOf cols b && (keyOf cols b).all Option.isSome

-- Every required column has a value.
def hasRequired (required : List Nat) (row : Row) : Bool :=
  required.all fun i => (row.getD i none).isSome

-- A row is admitted when it has its required values and collides with no stored
-- row on any unique key.
def admits (required : List Nat) (uniques : List (List Nat)) (stored : List Row) (row : Row) : Bool :=
  hasRequired required row &&
    uniques.all fun cols => stored.all fun other => !collides cols other row

-- Admit a row, or refuse it and store nothing.
def admit (required : List Nat) (uniques : List (List Nat)) (stored : List Row) (row : Row) :
    Option (List Row) :=
  if admits required uniques stored row then some (row :: stored) else none

-- Admit the rows of one statement in order: every one is stored, or none.
def admitAll (required : List Nat) (uniques : List (List Nat)) :
    List Row → List Row → Option (List Row)
  | stored, [] => some stored
  | stored, row :: rest =>
      match admit required uniques stored row with
      | none => none
      | some stored' => admitAll required uniques stored' rest

-- No two stored rows collide, and each has its required values.
def Sound (required : List Nat) (uniques : List (List Nat)) (stored : List Row) : Prop :=
  (∀ row ∈ stored, hasRequired required row = true) ∧
  List.Pairwise (fun newer older => ∀ cols ∈ uniques, collides cols older newer = false) stored

-- A table with no rows breaks no rule.
theorem empty_sound (required : List Nat) (uniques : List (List Nat)) :
    Sound required uniques [] := by
  simp [Sound]

-- A key with a NULL in it collides with nothing.
theorem null_collides_with_nothing (cols : List Nat) (a b : Row)
    (h : (keyOf cols b).all Option.isSome = false) : collides cols a b = false := by
  simp [collides, h]

-- A table that keeps its rules still keeps them after it admits a row.
theorem admit_keeps_sound (required : List Nat) (uniques : List (List Nat))
    (stored : List Row) (row : Row) (stored' : List Row)
    (sound : Sound required uniques stored)
    (h : admit required uniques stored row = some stored') :
    Sound required uniques stored' := by
  unfold admit at h
  split at h
  · rename_i ok
    cases h
    simp only [admits, Bool.and_eq_true, List.all_eq_true, Bool.not_eq_true'] at ok
    obtain ⟨req, uniq⟩ := ok
    obtain ⟨allReq, pairwise⟩ := sound
    refine ⟨?_, ?_⟩
    · intro r hr
      rcases List.mem_cons.mp hr with rfl | hr
      · exact req
      · exact allReq r hr
    · refine List.Pairwise.cons ?_ pairwise
      intro other hother cols hcols
      exact uniq cols hcols other hother
  · cases h

-- A table that keeps its rules still keeps them after a statement of many rows.
theorem admitAll_keeps_sound (required : List Nat) (uniques : List (List Nat))
    (rows stored : List Row) (stored' : List Row)
    (sound : Sound required uniques stored)
    (h : admitAll required uniques stored rows = some stored') :
    Sound required uniques stored' := by
  induction rows generalizing stored with
  | nil => simp [admitAll] at h; subst h; exact sound
  | cons row rest ih =>
      simp only [admitAll] at h
      cases hadmit : admit required uniques stored row with
      | none => simp [hadmit] at h
      | some next =>
          simp only [hadmit] at h
          exact ih next (admit_keeps_sound required uniques stored row next sound hadmit) h

-- A statement that is not refused stores every one of its rows.
theorem admitAll_stores_every_row (required : List Nat) (uniques : List (List Nat))
    (rows stored stored' : List Row)
    (h : admitAll required uniques stored rows = some stored') :
    stored'.length = stored.length + rows.length := by
  induction rows generalizing stored with
  | nil => simp [admitAll] at h; subst h; simp
  | cons row rest ih =>
      simp only [admitAll] at h
      cases hadmit : admit required uniques stored row with
      | none => simp [hadmit] at h
      | some next =>
          simp only [hadmit] at h
          have := ih next h
          have hlen : next.length = stored.length + 1 := by
            unfold admit at hadmit
            split at hadmit
            · cases hadmit; simp
            · cases hadmit
          simp [hlen] at this ⊢
          omega

-- Two rows collide only when every cell of the key is equal, one cell against its own
-- column: a key is the list of its typed cells, not a text made of them.
theorem collides_only_on_equal_cells (cols : List Nat) (a b : Row)
    (h : collides cols a b = true) :
    ∀ i ∈ cols, a.getD i none = b.getD i none := by
  simp only [collides, Bool.and_eq_true, beq_iff_eq] at h
  obtain ⟨same, _⟩ := h
  unfold keyOf at same
  exact List.map_inj_left.mp same

-- A text that joins the cells cannot stand for the key: two keys that differ share one.
example : ", ".intercalate ["x, y", "z"] = ", ".intercalate ["x", "y, z"] ∧
    (["x, y", "z"] : List String) ≠ ["x", "y, z"] := by
  decide

end PgTableRules
