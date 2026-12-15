/-! A completed whole rooted reply earns one exact probe of its missing frontier.
The evidence belongs to the provider and fetch attempt, never to named haves.
Rust: dag_fetcher.rs poll_fetch_blocks_with_reply and ProviderFetchState. -/
namespace CheckpointProbeBudget
-- The result names whether this request probes and whether evidence remains.
def consume (completed : Bool) : Bool × Bool := (completed, false)
-- An ordinary request without a completed reply never probes.
theorem no_evidence_no_probe : (consume false).1 = false := by
  -- No completion means no permission.
  rfl
-- Every probe spends its permission, so another layer cannot reuse it.
theorem probe_spends_evidence (completed : Bool) : (consume completed).2 = false := by
  -- Both branches reset the completion bit.
  rfl
-- The next request cannot probe again without a new completed rooted reply.
theorem no_repeated_probe (completed : Bool) : (consume (consume completed).2).1 = false := by
  -- Consumption leaves the next request without evidence.
  rfl
end CheckpointProbeBudget
