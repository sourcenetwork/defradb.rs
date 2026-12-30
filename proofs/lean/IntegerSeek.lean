-- Rust: query/src/planner/index_selection/values.rs equality_key and
-- filter_to_scan.rs filter_to_index_scan. Model a finite float by its exact
-- rational value. Membership is the union of the individual equality seeks.
namespace IntegerSeek -- Signed bounds are inclusive below and exclusive above.

def fits (n : Int) : Prop := -(2^63) ≤ n ∧ n < 2^63 -- Both ends have exact float spellings.
instance (n : Int) : Decidable (fits n) := by unfold fits; infer_instance -- Decide integer bounds.

-- A non-integral operand or an out-of-range whole number needs a scan.
def key (num den : Int) : Option Int :=
  if num % den = 0 ∧ fits (num / den) then some (num / den) else none -- Never clamp.

-- Every row equal to the operand in exact arithmetic remains a candidate.
theorem complete (row den : Int) (positive : 0 < den) (valid : fits row) :
    key (row * den) den = some row := by
  simp [key, Int.mul_ediv_cancel row (show den ≠ 0 by omega), valid] -- No loss through rounding.

-- A chosen key must denote the operand itself, not a nearby integer.
theorem sound (num den k : Int) (chosen : key num den = some k) :
    fits k ∧ num = k * den := by
  unfold key at chosen -- Inspect the exactness and range checks.
  split at chosen -- A fallback cannot be a seek.
  · rename_i exactAndFits -- Both checks succeeded.
    have eq := Option.some.inj chosen -- The seek is the quotient.
    subst k -- Relate the quotient to the original operand.
    exact ⟨exactAndFits.2, (Int.ediv_mul_cancel (Int.dvd_of_emod_eq_zero exactAndFits.1)).symm⟩
  · contradiction -- No key was produced here.

-- The membership scan is all-or-nothing, including for a mixed list.
def collect : List (Option Int) → Option (List Int)
  | [] => some [] -- Every member normalized.
  | none :: _ => none -- One unsafe key forces fallback.
  | some k :: tail => (collect tail).map (k :: ·) -- Keep a safe key only with a safe tail.

-- A matching member survives list normalization unless the entire lookup falls back.
theorem member (items : List (Option Int)) (row : Int) (hit : some row ∈ items) :
    collect items = none ∨ ∃ keys, collect items = some keys ∧ row ∈ keys := by
  induction items with -- Analyze each entry of the membership list.
  | nil => contradiction -- The list contains the matching row.
  | cons head tail ih => -- A missing key cancels the whole optimization.
    cases head with
    | none => exact Or.inl rfl -- Full evaluation retains the matching row.
    | some k => -- Keep this key and inspect the suffix.
      cases tailKeys : collect tail with
      | none => simp [collect, tailKeys] -- One member needed a scan.
      | some ks => -- Every member produced an exact seek.
        refine Or.inr ⟨k :: ks, ?_, ?_⟩ -- Exhibit the resulting list.
        · simp [collect, tailKeys] -- List normalization preserves the head.
        · rcases List.mem_cons.mp hit with h | h -- The match may be anywhere.
          · simp [Option.some.inj h] -- It is this head.
          · have kept := ih h -- The induction hypothesis handles the suffix.
            simp [tailKeys] at kept -- The suffix did not fall back.
            exact List.mem_cons_of_mem _ kept -- Prepending retains the match.

end IntegerSeek -- The residual predicate still decides which candidates pass.
