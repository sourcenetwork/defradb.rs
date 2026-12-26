-- A fetch quantum may stop productive work, never a silent first rotation.
-- Rust: dag_fetcher.rs fetch_dag_attempt and poll_fetch_blocks_rotating.
namespace DagFetchFirstProgress
-- The two guards use the same elapsed-time and observed-progress decision.
def shouldPreempt (spent progressed : Bool) : Bool := spent && progressed
-- Promise: no elapsed time can preempt an attempt that fetched nothing.
theorem no_progress_keeps_rotating (spent : Bool) :
    shouldPreempt spent false = false := by cases spent <;> rfl
-- Promise: productive work yields exactly when its quantum has elapsed.
theorem productive_yields_at_quantum (spent : Bool) :
    shouldPreempt spent true = spent := by cases spent <;> rfl
-- Promise: every quantum preemption has observed real progress.
theorem preemption_requires_progress (spent progressed : Bool)
    (h : shouldPreempt spent progressed = true) : progressed = true := by
  cases progressed <;> cases spent <;> simp_all [shouldPreempt]
-- End of the first-progress guard's laws.
end DagFetchFirstProgress
