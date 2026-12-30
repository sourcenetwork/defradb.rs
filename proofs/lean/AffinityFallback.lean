-- Rust: crates/foundation/workers/src/topology/linux.rs, topology; topology/mod.rs, fallback.
-- With no sysfs tree, only the affinity mask identifies the CPUs we may use.
namespace AffinityFallback -- Model a single fallback node with one core per CPU.

def cpus (allowed : List Nat) (capacity : Nat) : List Nat := -- A count is not a list of CPU identifiers.
  match allowed with -- Choose the best available source.
  | [] => List.range (max 1 capacity) -- Only an unknown mask needs synthetic numbers.
  | id :: rest => id :: rest -- Preserve every known identifier, including sparse masks.

-- Fallback placement cannot offer a CPU outside a known mask.
theorem safe (id cpu capacity : Nat) (rest : List Nat) -- A nonempty allowed set.
    (member : cpu ∈ cpus (id :: rest) capacity) : cpu ∈ id :: rest := by -- Every seat comes from the input.
  exact member -- The chosen list is the mask itself.

-- Even when capacity is lower than the CPU count, no eligible CPU is renumbered away.
theorem retained (id cpu capacity : Nat) (rest : List Nat) -- Separate numbering from worker count.
    (allowed : cpu ∈ id :: rest) : cpu ∈ cpus (id :: rest) capacity := by -- Custom placement still sees this CPU.
  exact allowed -- Every allowed identifier survives.

-- With no affinity information the fallback supplies at least one core.
theorem synthetic (capacity : Nat) : 0 ∈ cpus [] capacity := by -- CPU zero exists in the synthetic range.
  exact List.mem_range.mpr (Nat.lt_of_lt_of_le (Nat.zero_lt_succ 0) (Nat.le_max_left 1 capacity)) -- Its length is positive.

end AffinityFallback -- Linux fixtures also check custom and spread plans.
