/-!
A view commit lost its reply and callbacks. Recovery learns whether the commit
landed. If it did, a successful reload restores the live catalog before recovery
announces completion. An unsuccessful reload stops recovery without an event.

Rust correspondence: `DB::restore_completed_view_actions` in
`crates/database/db/src/database/action/view_outcome.rs`.
Regression: `external_view_outcome::a_landed_add_view_reports_completion_without_commit_callbacks`.
-/

namespace ViewOutcomeVisibility

-- The helper's result records whether it restored the cache and sent completion.
structure Visibility where
  -- True once the durable catalog is published to live readers.
  cacheRestored : Bool
  -- True once subscribers are told that the action completed.
  completionPresent : Bool

-- Both facts become true only for a landed commit with a successful reload.
def recover (landed reloadSucceeded : Bool) : Visibility :=
  -- Check the outcome first, then the result of loading its catalog.
  if landed && reloadSucceeded then
    -- The cache is restored and completion can now be announced.
    ⟨true, true⟩
  else
    -- No catalog was restored by this call and no completion was announced.
    ⟨false, false⟩

-- If subscribers hear completion, the live cache has already been restored.
theorem eventPresenceImpliesCacheRestored (landed reloadSucceeded : Bool)
    (eventPresent : (recover landed reloadSucceeded).completionPresent = true) :
    (recover landed reloadSucceeded).cacheRestored = true := by
  -- Check each combination; the event premise excludes every unsuccessful one.
  cases landed <;> cases reloadSucceeded <;> simp_all [recover]

-- Recovery never announces a commit that did not land.
theorem nonlandedDoesNotAnnounce (reloadSucceeded : Bool) :
    (recover false reloadSucceeded).completionPresent = false := by
  -- The outcome check stops recovery regardless of the reload result.
  simp [recover]

-- A landed commit whose reload failed still has no completion event.
theorem failedReloadDoesNotAnnounce :
    (recover true false).completionPresent = false := by
  -- The failed reload takes the branch that announces nothing.
  rfl

end ViewOutcomeVisibility
