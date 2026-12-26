/-! A rooted reply that lands the root earns one exact probe of its missing
frontier. Evidence is keyed by provider, spent only for that provider, and
discarded when a new fetch attempt begins. Named haves never grant evidence.
Rust: dag_fetcher.rs poll_fetch_blocks_with_reply and ProviderFetchState. -/
namespace CheckpointProbeBudget
-- DynTransport::block_sync_success_is_durable forwards the concrete guarantee.
def landingDelay (durable : Bool) (grace : Nat) := if durable then 0 else grace
-- A positive grace in poll_fetch_blocks_with_reply is skipped exactly for durable replies.
theorem skips_grace (durable : Bool) (grace : Nat) (positive : grace ≠ 0) :
    landingDelay durable grace = 0 ↔ durable = true := by
  cases durable <;> simp [landingDelay, positive] -- Check both transport guarantees.
-- Provider identifiers are compared by equality.
abbrev Provider := Nat
-- One request may probe when its provider has rooted-reply evidence; probing
-- removes only this provider's entry, leaving every other provider's entry.
def consume (provider : Provider) (rooted : List Provider) : Bool × List Provider :=
  (provider ∈ rooted, rooted.filter (fun other => other ≠ provider))
-- A new fetch attempt starts with no provider evidence.
def beginAttempt (_rooted : List Provider) : List Provider :=
  []
-- A provider without rooted-reply evidence may not probe.
theorem no_evidence_no_probe (provider : Provider) :
    (consume provider []).1 = false := by
  -- The empty evidence set has no matching provider.
  rfl
-- Permission requires evidence for exactly the probing provider.
theorem probe_requires_matching_provider (provider : Provider) (rooted : List Provider) :
    (consume provider rooted).1 = true ↔ provider ∈ rooted := by
  -- The allowed bit is membership itself.
  simp [consume]
-- Probing spends only the current provider's evidence.
theorem probe_spends_only_its_provider (provider other : Provider) (rooted : List Provider) :
    other ∈ (consume provider rooted).2 ↔ other ∈ rooted ∧ other ≠ provider := by
  -- Filtering removes exactly the probing provider.
  simp [consume, List.mem_filter, and_comm]
-- The current provider cannot probe twice on the same evidence.
theorem no_repeated_probe (provider : Provider) (rooted : List Provider) :
    (consume provider (consume provider rooted).2).1 = false := by
  -- The first probe removed this provider's evidence.
  simp [consume]
-- Starting a new attempt discards every provider's old evidence.
theorem attempt_reset_spends_evidence (provider : Provider) (rooted : List Provider) :
    provider ∉ beginAttempt rooted := by
  -- A reset attempt keeps no entries.
  simp [beginAttempt]
end CheckpointProbeBudget
