/-!+An external ACP answer belongs to the cleanup marker read by its requesting
transaction. A later attempt uses it only for the same marker. Invalidating
that answer must not erase ownership of an object this request registered.
Rust: `txn/view_acp.rs` `prepare_view_collection_registrations` and
`txn/registry/views.rs` `add_view_collections`.
-/
namespace ViewAcpPreparation
-- A provider answer is reusable only at the marker it was requested for.
def reusable (prepared current : Nat) : Bool := prepared == current
-- A missing object registered now is added to, not substituted for, old ownership.
def remember (owned registeredNow : Bool) : Bool := owned || registeredNow
-- An answer from another marker is rejected.
theorem stale_answer_is_rejected (prepared current : Nat) (changed : prepared ≠ current) :
    reusable prepared current = false := by
  -- Equality is the entire cache-key check, not a schema-only shortcut.
  simp [reusable, changed]
-- A reused answer names exactly the current marker.
theorem reuse_has_current_marker (prepared current : Nat)
    (accepted : reusable prepared current = true) : prepared = current := by
  -- Boolean natural equality reflects equality of those natural values.
  simpa [reusable] using accepted
-- An already owned registration remains owned even when a recheck skips it.
theorem ownership_survives_a_skipped_registration : remember true false = true := by
  -- A skipped registration adds nothing, but removes nothing either.
  rfl
-- Any later registration preserves an object that the request already owns.
theorem ownership_survives_recheck (registeredNow : Bool) :
    remember true registeredNow = true := by
  -- The existing true ownership bit is retained by disjunction.
  cases registeredNow <;> rfl
end ViewAcpPreparation
