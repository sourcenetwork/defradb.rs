-- Multiple HTTPS or WSS dials can arrive concurrently before the process has
-- loaded the operating system's root certificates. One background OS thread
-- at a time may read those certificates. A transient spawn failure, a CAS
-- winner that gives the slot back after a panic, and a panicking loader
-- thread all leave the loader empty and retryable; every spawn after the
-- first follows a panic, and once the root store finishes loading, the
-- election flag stays latched so no further thread can ever be spawned.
--
-- This models SystemRootsLoader::get_with, SystemRootsLoader::finish and
-- SystemRootsLoader::fail in crates/building-blocks/net/src/tls.rs over
-- unbounded callers, retries and panics. That each call starts at most one
-- load is checked by proofs/tla/SystemRootsLoader.tla (INV_OneLoadPerCall).

-- The OnceCell either holds nothing yet or holds the finished root store.
inductive RootsCell where
  -- No loader thread has loaded the store yet.
  | empty
  -- A loader thread completed and populated the OnceCell.
  | loaded
  deriving DecidableEq

-- The shared state of SystemRootsLoader across all callers in the process.
structure LoaderState where
  -- Whether the OnceCell holds the finished root store.
  roots : RootsCell
  -- The AtomicBool election flag (`loading`).
  loading : Bool
  -- How many callers currently hold the CAS token between CAS and spawn return.
  spawning : Nat
  -- How many background loader threads are currently executing.
  activeThreads : Nat
  -- How many background loader threads have ever been successfully spawned.
  totalSpawns : Nat
  -- How many background loader threads have panicked (`panics`).
  panics : Nat

-- The initial state of SystemRootsLoader::new before any caller arrives.
def LoaderState.init : LoaderState :=
  { roots := .empty
    loading := false
    spawning := 0
    activeThreads := 0
    totalSpawns := 0
    panics := 0 }

-- Helper returning 1 once the root store has been loaded, and 0 before then.
def rootsCount : RootsCell → Nat
  -- An empty cell holds zero loaded results.
  | .empty => 0
  -- A populated cell holds the one permanent loaded result.
  | .loaded => 1

-- Helper returning 1 when the loading election flag is set, and 0 when clear.
def flagCount : Bool → Nat
  -- A clear flag holds zero tokens.
  | false => 0
  -- A set flag holds the single election token.
  | true => 1

-- One atomic state transition of SystemRootsLoader.
inductive LoaderStep : LoaderState → LoaderState → Prop where
  -- A caller wins loading.compare_exchange(false, true) and enters spawn.
  | casAcquire (s : LoaderState) (h : s.loading = false) :
      LoaderStep s { s with loading := true, spawning := s.spawning + 1 }
  -- The elected caller successfully spawns the background OS loader thread.
  | spawnSucceed (s : LoaderState) (n : Nat) (h : s.spawning = n + 1) :
      LoaderStep s
        { s with
          spawning := n
          activeThreads := s.activeThreads + 1
          totalSpawns := s.totalSpawns + 1 }
  -- Spawning fails transiently: release loading = false and leave roots untouched.
  | spawnFail (s : LoaderState) (n : Nat) (h : s.spawning = n + 1) :
      LoaderStep s { s with spawning := n, loading := false }
  -- The CAS winner sees a panic since its call began: release loading = false
  -- without spawning, leaving roots untouched.
  | giveUp (s : LoaderState) (n : Nat) (h : s.spawning = n + 1) :
      LoaderStep s { s with spawning := n, loading := false }
  -- The background loader thread calls finish(): populate roots and keep loading set.
  | finish (s : LoaderState) (n : Nat) (h : s.activeThreads = n + 1) :
      LoaderStep s { s with activeThreads := n, roots := .loaded }
  -- The background loader thread panics and calls fail(): count the panic,
  -- release loading = false and leave roots untouched.
  | finishPanic (s : LoaderState) (n : Nat) (h : s.activeThreads = n + 1) :
      LoaderStep s { s with activeThreads := n, loading := false, panics := s.panics + 1 }

-- Reflexive-transitive reachability from LoaderState.init.
inductive Reachable : LoaderState → Prop where
  -- The initial state is reachable in zero steps.
  | init : Reachable LoaderState.init
  -- Any state reached by one LoaderStep from a reachable state is reachable.
  | step {s s' : LoaderState} : Reachable s → LoaderStep s s' → Reachable s'

-- Conservation invariant tying the election flag, live owners, roots cell,
-- panics and cumulative thread spawn count together.
def Valid (s : LoaderState) : Prop :=
  -- The single election token is held by at most one of: a mid-spawn caller,
  -- a running loader thread, or the permanently populated roots cell.
  s.spawning + s.activeThreads + rootsCount s.roots = flagCount s.loading
  ∧
  -- Every successful thread spawn is still running, finished, or panicked.
  s.totalSpawns = s.activeThreads + rootsCount s.roots + s.panics

-- The initial state satisfies the conservation invariant.
theorem valid_init : Valid LoaderState.init := by
  -- Both sides of both equations reduce directly to 0 = 0.
  constructor <;> rfl

-- A boolean flag count is always 0 or 1.
theorem flagCount_le_one (b : Bool) : flagCount b ≤ 1 := by
  -- Check both boolean values.
  cases b <;> decide

-- Every LoaderStep preserves the conservation invariant.
theorem valid_step {s s' : LoaderState} (hv : Valid s) (hs : LoaderStep s s') : Valid s' := by
  -- Unpack the two conservation equations for state s.
  obtain ⟨hToken, hSpawns⟩ := hv
  -- The flag holds at most one token.
  have hFlag := flagCount_le_one s.loading
  -- Check each of the six atomic protocol transitions.
  cases hs with
  | casAcquire hFalse =>
    -- When loading is false, flagCount is 0, so spawning, activeThreads, and roots are all 0.
    simp only [hFalse, flagCount] at hToken
    -- Setting loading = true and incrementing spawning by 1 keeps both equations balanced.
    constructor
    · simp only [flagCount]; omega
    · exact hSpawns
  | spawnSucceed n hSpawn =>
    -- Moving the token from spawning to activeThreads increments totalSpawns by 1.
    constructor <;> (dsimp only; omega)
  | spawnFail n hSpawn =>
    -- Because spawning = n + 1 and flagCount <= 1, n = 0, activeThreads = 0, and roots = empty.
    -- Clearing loading to false drops both sides of the token equation from 1 to 0.
    constructor
    · simp only [flagCount]; omega
    · exact hSpawns
  | giveUp n hSpawn =>
    -- The same token release as spawnFail: nothing was spawned.
    constructor
    · simp only [flagCount]; omega
    · exact hSpawns
  | finish n hActive =>
    -- Because activeThreads = n + 1 and flagCount <= 1, n = 0, spawning = 0, and roots = empty.
    have hEmpty : rootsCount s.roots = 0 := by omega
    -- Moving the token from activeThreads to roots = loaded keeps loading = true and totalSpawns unchanged.
    constructor
    · simp only [rootsCount]; omega
    · simp only [rootsCount]; omega
  | finishPanic n hActive =>
    -- Because activeThreads = n + 1 and flagCount <= 1, n = 0, spawning = 0, and roots = empty.
    have hEmpty : rootsCount s.roots = 0 := by omega
    -- The token leaves with the thread and the flag clears; the spawn moves to panics.
    constructor
    · simp only [flagCount]; omega
    · dsimp only; omega

-- Every reachable state of SystemRootsLoader satisfies the conservation invariant.
theorem valid_reachable {s : LoaderState} (hr : Reachable s) : Valid s := by
  -- Induct on the sequence of steps from the initial state.
  induction hr with
  | init => exact valid_init
  | step _ hs ih => exact valid_step ih hs

-- Promise: across unbounded callers and retries, one loader thread runs at a time.
theorem one_loader_at_a_time {s : LoaderState} (hr : Reachable s) : s.activeThreads ≤ 1 := by
  -- The token equation bounds activeThreads by the flag count.
  obtain ⟨hToken, _⟩ := valid_reachable hr
  have hFlag := flagCount_le_one s.loading
  omega

-- Promise: every spawn after the first follows a panic, so a successful load
-- is never followed by another thread and a failed one is retried at most once
-- per panic.
theorem totalSpawns_le_panics_succ {s : LoaderState} (hr : Reachable s) :
    s.totalSpawns ≤ s.panics + 1 := by
  -- Use the conservation equations on any reachable state.
  obtain ⟨hToken, hSpawns⟩ := valid_reachable hr
  -- Because flagCount is at most 1, activeThreads + rootsCount is at most 1.
  have hFlag := flagCount_le_one s.loading
  -- Therefore totalSpawns = activeThreads + rootsCount + panics <= panics + 1.
  omega

-- Promise: whenever loading is true, an active owner or loaded root store backs it.
theorem loading_backed_by_owner_or_roots {s : LoaderState} (hr : Reachable s)
    (hLoading : s.loading = true) :
    s.spawning > 0 ∨ s.activeThreads > 0 ∨ s.roots = .loaded := by
  -- Use the token conservation equation when flagCount s.loading = 1.
  obtain ⟨hToken, _⟩ := valid_reachable hr
  simp only [hLoading, flagCount] at hToken
  -- Split on whether the roots cell is empty or already loaded.
  cases hRoots : s.roots with
  | loaded => exact Or.inr (Or.inr rfl)
  | empty =>
    -- With roots empty, spawning + activeThreads = 1, so one of them is positive.
    simp only [hRoots, rootsCount] at hToken
    omega

-- Promise: a transient spawn failure never caches a result and always reopens loading for retry.
theorem spawn_fail_leaves_empty_and_retryable {s : LoaderState} (hr : Reachable s)
    (n : Nat) (hSpawn : s.spawning = n + 1) :
    s.roots = .empty ∧ ({ s with spawning := n, loading := false } : LoaderState).loading = false := by
  -- From the token equation, spawning >= 1 forces rootsCount s.roots = 0.
  obtain ⟨hToken, _⟩ := valid_reachable hr
  have hFlag := flagCount_le_one s.loading
  -- Split on s.roots to rule out the loaded case.
  cases hRoots : s.roots with
  | empty => exact ⟨rfl, rfl⟩
  | loaded =>
    -- Having both spawning >= 1 and roots = loaded would make the sum >= 2, impossible.
    simp only [hRoots, rootsCount] at hToken
    omega

-- Promise: a loader panic never caches a result and always reopens loading for retry.
theorem panic_leaves_empty_and_retryable {s : LoaderState} (hr : Reachable s)
    (n : Nat) (hActive : s.activeThreads = n + 1) :
    s.roots = .empty ∧
      ({ s with activeThreads := n, loading := false, panics := s.panics + 1 } : LoaderState).roots
        = .empty ∧
      ({ s with activeThreads := n, loading := false, panics := s.panics + 1 } : LoaderState).loading
        = false := by
  -- From the token equation, a running thread forces rootsCount s.roots = 0.
  obtain ⟨hToken, _⟩ := valid_reachable hr
  have hFlag := flagCount_le_one s.loading
  -- Split on s.roots to rule out the loaded case.
  cases hRoots : s.roots with
  | empty => exact ⟨rfl, rfl, rfl⟩
  | loaded =>
    -- A running thread and a loaded cell would hold two tokens, impossible.
    simp only [hRoots, rootsCount] at hToken
    omega

-- Promise: once roots is loaded, no subsequent step can clear roots, clear loading, or spawn again.
theorem loaded_stays_loaded_and_latched {s s' : LoaderState} (hr : Reachable s)
    (hLoaded : s.roots = .loaded) (hs : LoaderStep s s') :
    s'.roots = .loaded ∧ s'.loading = true ∧ s'.totalSpawns = s.totalSpawns := by
  -- From the token equation with roots = loaded, loading must be true and spawning = activeThreads = 0.
  obtain ⟨hToken, _⟩ := valid_reachable hr
  simp only [hLoaded, rootsCount] at hToken
  have hFlag := flagCount_le_one s.loading
  -- Therefore no step is even enabled from a loaded state, so the postcondition holds vacuously.
  cases hs with
  | casAcquire hFalse =>
    -- loading cannot be false when rootsCount = 1.
    simp only [hFalse, flagCount] at hToken
    omega
  | spawnSucceed n hSpawn =>
    -- spawning cannot be n + 1 when rootsCount = 1 and flagCount <= 1.
    omega
  | spawnFail n hSpawn =>
    -- spawning cannot be n + 1 when rootsCount = 1 and flagCount <= 1.
    omega
  | giveUp n hSpawn =>
    -- spawning cannot be n + 1 when rootsCount = 1 and flagCount <= 1.
    omega
  | finish n hActive =>
    -- activeThreads cannot be n + 1 when rootsCount = 1 and flagCount <= 1.
    omega
  | finishPanic n hActive =>
    -- activeThreads cannot be n + 1 when rootsCount = 1 and flagCount <= 1.
    omega
