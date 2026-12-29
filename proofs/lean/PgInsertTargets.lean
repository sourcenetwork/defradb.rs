/-!
An INSERT gives a name to each value. A second copy of a name would
replace the first value when the row becomes an object. Check the names
before promising a result or building any row.
Rust: crates/database/pg-compat/src/bridge/dml.rs validate_insert_targets.
-/
namespace PgInsertTargets -- Keep this target-list rule separate from other SQL rules.

-- Remember every earlier target; the second occurrence refuses the statement.
def accepts (seen : List String) : List String → Bool
  -- There are no more targets to check.
  | [] => true
  -- Check the next name before adding it to the remembered ones.
  | name :: rest => if name ∈ seen then false else accepts (name :: seen) rest

-- The scan succeeds exactly when the rest is unique and avoids earlier names.
theorem scan (names seen : List String) :
    accepts seen names = true ↔ names.Nodup ∧ ∀ n ∈ names, n ∉ seen := by -- No repeats inside or across lists.
  -- Remove the next target, allowing the remembered set to grow.
  induction names generalizing seen with
  -- No names remain, so neither condition can fail.
  | nil => simp [accepts]
  | cons name rest ih => -- Separate the next name from the remaining columns.
    -- The next name must differ both from earlier and later targets.
    simp only [accepts, List.nodup_cons, List.forall_mem_cons]
    by_cases h : name ∈ seen -- Has this name occurred before?
    -- A repeated target is already enough to refuse the statement.
    · simp [h]
    -- Otherwise the induction step checks the suffix against the new name too.
    · rw [if_neg h, ih]
      constructor -- Show both directions of the equivalence.
      · rintro ⟨unique, fresh⟩ -- A successful suffix avoids the enlarged prefix.
        exact ⟨⟨fun mem => fresh name mem (by simp), unique⟩, -- It cannot repeat the new name,
               h, fun n mem old => fresh n mem (List.mem_cons_of_mem _ old)⟩ -- or any earlier name.
      · rintro ⟨⟨absent, unique⟩, _, fresh⟩ -- Now start from a unique, fresh list.
        refine ⟨unique, fun n mem old => ?_⟩ -- Show no remaining name hits the enlarged prefix.
        -- A collision is either with the new name or with an older one.
        rcases List.mem_cons.mp old with rfl | prior
        · exact absent mem -- The new name does not recur.
        · exact fresh n mem prior -- An earlier name cannot appear in the suffix either.

-- Starting with no previous names checks precisely target uniqueness.
theorem unique_targets (names : List String) : accepts [] names = true ↔ names.Nodup := by
  -- Nothing can collide with the empty prefix.
  simp [scan]

end PgInsertTargets -- End the target-list proof.
