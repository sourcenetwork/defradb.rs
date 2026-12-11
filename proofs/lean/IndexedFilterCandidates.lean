/- An index supplies candidates, but only a mutation's decision should
   validate their compared fields. A matched document is a decision. An
   upsert adding after no match decides on every candidate instead.
   Models QueryRunner::decide_no_match and resolve_filter_to_doc_ids in
   crates/engine/query/src/runner/{filter_index,mutation_inputs}.rs.
   Deletion markers and stored versions remain separate validated reads.
   The field-hint theorems assume no migration writeback; ACP can later
   remove the raw matches without re-running the no-match decision. -/
namespace IndexedFilterCandidates

-- The policy for one candidate, after the entire filter result is known.
structure Decision where
  -- This candidate passed the full filter.
  matched : Bool
  -- At least one candidate passed the full filter.
  anyMatched : Bool
  -- The mutation adds a document if the entire filter matched nothing.
  adds : Bool

-- Match decisions count; an adding upsert also decides on rejected candidates.
def validates (decision : Decision) : Bool :=
  decision.matched || (decision.adds && !decision.anyMatched)

-- A changed compared field aborts precisely when this candidate decides.
def conflicts (decision : Decision) (changed : Bool) : Bool :=
  validates decision && changed

-- Every matched document's compared fields are validated before writing it.
theorem matched_is_validated (anyMatched adds : Bool) :
    validates ⟨true, anyMatched, adds⟩ = true := by
  -- A matched candidate needs no fallback decision.
  simp [validates]

-- An adding upsert validates every candidate when the filter matches nothing.
theorem empty_upsert_is_validated : validates ⟨false, false, true⟩ = true := by
  -- No match activates the upsert's decision read.
  rfl

-- An update or delete does not validate a rejected candidate's field values.
theorem rejected_non_upsert_is_unvalidated (anyMatched : Bool) :
    validates ⟨false, anyMatched, false⟩ = false := by
  -- Neither the matched-document branch nor the adding-upsert branch applies.
  simp [validates]

-- An upsert that matched elsewhere does not decide on this rejected candidate.
theorem matching_upsert_rejects_no_extra_fields :
    validates ⟨false, true, true⟩ = false := by
  -- An existing match prevents the add branch.
  rfl

-- A write to a candidate outside the decision cannot cause a field conflict.
theorem no_extra_field_conflict (decision : Decision) (changed : Bool)
    (unvalidated : validates decision = false) :
    conflicts decision changed = false := by
  -- The unchanged validation set contributes no conflict for this candidate.
  simp [conflicts, unvalidated]

-- Changing a matched document's compared field prevents the mutation's commit.
theorem matched_change_conflicts (anyMatched adds : Bool) :
    conflicts ⟨true, anyMatched, adds⟩ true = true := by
  -- The matched read validates the crossing write.
  simp [conflicts, validates]

-- An adding upsert cannot commit beside a candidate's changed compared field.
theorem empty_upsert_change_conflicts :
    conflicts ⟨false, false, true⟩ true = true := by
  -- The no-match decision validates the candidate before adding.
  rfl

-- The resolver requests the extra read only for an upsert with no raw match,
-- before ACP filters the IDs handed to the mutation.
def needsNoMatchRead (upsert rawMatch : Bool) : Bool :=
  upsert && !rawMatch

-- Removing the raw match from the visible targets does not add a decision read.
theorem hidden_match_skips_no_match_read : needsNoMatchRead true true = false := by
  rfl

-- A genuine no-match upsert still validates the candidate fields it compares.
theorem genuine_no_match_requires_read : needsNoMatchRead true false = true := by
  rfl

end IndexedFilterCandidates
