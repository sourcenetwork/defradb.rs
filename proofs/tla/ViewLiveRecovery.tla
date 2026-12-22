---- MODULE ViewLiveRecovery ----
\* A live view's commit landed, but its reply and cache callback were lost.
\* Its retired durable cleanup record proves the commit. Recovery must reload
\* the catalog before returning, unless that reload itself fails.
\* Rust: txn/registry/views.rs add_view_collections standalone outcome branch.
CONSTANT RequireReload
\* RED skips the reload when no materialized-view action exists.
VARIABLES phase, published, reloadError
\* Phase tracks recovery; published says readers can see the committed view.
vars == <<phase, published, reloadError>>
\* All state participates in the temporal relation.
Init == phase = "landed" /\ published = FALSE /\ reloadError = FALSE
\* A missing cleanup obligation has established the durable outcome.
Recover ==
  /\ phase = "landed" \* Only the landed branch restores this catalog.
  /\ phase' = "returned" \* The original indeterminate error still returns.
  /\ reloadError' \in BOOLEAN \* Reload can independently fail.
  /\ published' = (RequireReload /\ ~reloadError') \* Successful reload publishes.
Next == Recover
\* This recovery has only one external step.
Spec == Init /\ [][Next]_vars
\* A stopped caller may stutter at either end.
INV_LandedVisibleOrReloadFailed == phase = "returned" => (published \/ reloadError)
\* Returning without a reload failure promises a live catalog entry.
====
