/-! What a node trusts of another deployment's home, and the name it keeps
that home's client under.

The story: a node decides some policies against another deployment's home.
It is given the home's trust root: the home's genesis identity and the
commitment of its committee of epoch 0. From that root the node builds a
schedule of committees: epoch 0's committee first, then each later epoch's
committee, admitted only when the committee just before it certified it.
Every block of the home is checked against the committee of its epoch.

The node shares one client per home: every policy of the same home goes
through one client, named by the genesis and the commitment written side by
side with a `/` between them.

What must never happen:
- two different homes get the same client name, so one home's client
  answers for the other;
- the schedule skips an epoch, so a committee nobody certified checks
  blocks;
- a block of an epoch with no admitted committee is taken as checked.

Rust owners: crates/engine/vera/src/foreign.rs ForeignHome::deployment,
client_key; crates/engine/vera/src/vera_rs/foreign_home_trust.rs
ForeignHomeTrust::schedule; crates/engine/vera/src/vera_rs/provider/lineage.rs
unproven; vera-light-client FollowedSchedule::refresh_through (install one
committee after another). -/
namespace ForeignHomeTrust

/-! ## The client name -/

/-- One written character of a name: a hex digit (0 to 15) or the `/`
between the two parts. -/
inductive Ch where
  /-- A hex digit. -/
  | digit (d : Fin 16)
  /-- The separator. -/
  | slash
  deriving DecidableEq, Repr

/-- A part of the name: a run of hex digits, as `hex::encode` writes it. -/
def hex (ds : List (Fin 16)) : List Ch :=
  -- Each digit becomes its written character; nothing else is written.
  ds.map Ch.digit

/-- The client name of a home: its genesis, a slash, its commitment. -/
def name (genesis commitment : List (Fin 16)) : List Ch :=
  -- Genesis first, then the separator, then the commitment.
  hex genesis ++ Ch.slash :: hex commitment

/-- A written run of hex digits holds no slash. -/
theorem slash_not_in_hex (ds : List (Fin 16)) : Ch.slash ∉ hex ds := by
  -- Every character of `hex ds` is a digit, and a digit is not a slash.
  intro h
  -- Find the digit that would be the slash.
  simp [hex] at h

/-- Writing digits loses nothing: two runs written alike are the same run. -/
theorem hex_injective {a b : List (Fin 16)} (h : hex a = hex b) : a = b := by
  -- `Ch.digit` is injective, so mapping it over a list is too: compare
  -- the two runs one digit at a time.
  induction a generalizing b with
  | nil =>
    -- An empty run is written as nothing, and only an empty run is.
    cases b with
    | nil => rfl
    | cons y ys => simp [hex] at h
  | cons x xs ih =>
    -- The first digits agree, and so do the rests.
    cases b with
    | nil => simp [hex] at h
    | cons y ys =>
      simp [hex] at h
      obtain ⟨hxy, hrest⟩ := h
      rw [hxy, ih (by simpa [hex] using hrest)]

/-- Splitting a name at its slash: what comes before a slash that is
followed only by digits is the first run, when the first run holds no
slash. -/
theorem split_unique (a c : List (Fin 16)) (b d : List (Fin 16))
    (h : hex a ++ Ch.slash :: hex b = hex c ++ Ch.slash :: hex d) :
    hex a = hex c ∧ hex b = hex d := by
  -- Compare the two names from the front, digit by digit, until a slash.
  induction a generalizing c with
  | nil =>
    -- The first name starts with its slash; so must the second.
    cases c with
    | nil =>
      -- Both start with the slash: the rests are equal.
      simp [hex] at h ⊢
      exact h
    | cons x xs =>
      -- The second would start with a digit where the first has a slash.
      simp [hex] at h
  | cons x xs ih =>
    -- The first name starts with a digit; so must the second.
    cases c with
    | nil =>
      -- The second starts with its slash where the first has a digit.
      simp [hex] at h
    | cons y ys =>
      -- The leading digits agree, and the rests are names of the same shape.
      simp [hex] at h
      obtain ⟨hxy, hrest⟩ := h
      have := ih ys (by simpa [hex] using hrest)
      simp [hex] at this ⊢
      exact ⟨⟨hxy, this.1⟩, this.2⟩

/-- Two homes share a client name only when they are the same home: the
same genesis and the same committee commitment. -/
theorem name_injective {g₁ c₁ g₂ c₂ : List (Fin 16)}
    (h : name g₁ c₁ = name g₂ c₂) : g₁ = g₂ ∧ c₁ = c₂ := by
  -- Split both names at their only slash, then read the digits back.
  obtain ⟨hg, hc⟩ := split_unique g₁ g₂ c₁ c₂ h
  exact ⟨hex_injective hg, hex_injective hc⟩

/-! ## The committee schedule -/

/-- The epochs whose committees the schedule holds, oldest first. -/
abbrev Schedule := List Nat

/-- The schedule the node starts from: epoch 0's committee alone, checked
against the trust root before any read. -/
def start : Schedule := [0]

/-- The newest epoch the schedule holds. -/
def latest (s : Schedule) : Nat :=
  -- The last epoch added; 0 for a schedule that holds only the start.
  s.getLastD 0

/-- Admitting epoch `e`'s committee: the committee of the newest epoch must
have certified it, which it can only do for the very next epoch. Anything
else is refused and the schedule stays as it was. -/
def admit (s : Schedule) (e : Nat) : Schedule :=
  -- Only the epoch right after the newest is taken.
  if e = latest s + 1 then s ++ [e] else s

/-- A schedule holds every epoch from 0 to its newest, each once, in
order. -/
def Contiguous (s : Schedule) : Prop :=
  -- It is exactly the list 0, 1, ..., n.
  s = List.range (latest s + 1)

/-- The start is contiguous. -/
theorem start_contiguous : Contiguous start := by
  -- `[0]` is `range 1`.
  rfl

/-- `range (n + 1)` ends with `n`. -/
theorem latest_range (n : Nat) : latest (List.range (n + 1)) = n := by
  -- The last element of 0..n is n.
  simp [latest, List.range_succ]

/-- Admitting any epoch keeps a contiguous schedule contiguous: the
schedule never skips an epoch and never holds one twice. -/
theorem admit_contiguous (s : Schedule) (e : Nat) (h : Contiguous s) :
    Contiguous (admit s e) := by
  -- Either the epoch is the next one, and the list grows by one in order,
  -- or it is refused and the list is unchanged.
  unfold admit
  split
  · -- The next epoch: `range (n + 1) ++ [n + 1] = range (n + 2)`.
    rename_i he
    unfold Contiguous at h ⊢
    rw [h] at he ⊢
    rw [latest_range] at he
    subst he
    rw [← List.range_succ]
    rw [latest_range]
  · -- Refused: nothing changed.
    exact h

/-- Any sequence of admissions keeps the schedule contiguous. -/
theorem admits_contiguous (es : List Nat) :
    Contiguous (es.foldl admit start) := by
  -- Admit one epoch at a time, starting from the contiguous start.
  suffices ∀ s, Contiguous s → Contiguous (es.foldl admit s) from
    this start start_contiguous
  -- Walk the list of admissions.
  induction es with
  | nil =>
    -- No admission: the schedule is the one we had.
    intro s h
    exact h
  | cons e rest ih =>
    -- One admission keeps it contiguous, then the rest do.
    intro s h
    exact ih (admit s e) (admit_contiguous s e h)

/-! ## Checking a block -/

/-- What checking a block of epoch `e` yields: checked under the schedule,
or unproven, which the node reports as retryably unavailable. -/
inductive Check where
  /-- The committee of the block's epoch is held: the block is checked. -/
  | checked
  /-- No committee of that epoch is held yet. -/
  | unproven
  deriving DecidableEq, Repr

/-- Check a block of epoch `e`: only a held committee checks it. -/
def check (s : Schedule) (e : Nat) : Check :=
  -- A schedule that holds epoch `e` checks it; any other block waits.
  if e ∈ s then .checked else .unproven

/-- A block is checked only when the committee of its epoch is held. -/
theorem checked_only_when_held (s : Schedule) (e : Nat)
    (h : check s e = .checked) : e ∈ s := by
  -- `check` says `checked` only on the branch where `e ∈ s`.
  unfold check at h
  split at h
  · assumption
  · cases h

/-- On a schedule built from the start, a block of an epoch past the
newest admitted is never checked: it is unproven. -/
theorem beyond_latest_unproven (es : List Nat) (e : Nat)
    (h : latest (es.foldl admit start) < e) :
    check (es.foldl admit start) e = .unproven := by
  -- The schedule is 0..n, and `e` is past `n`, so `e` is not held.
  have hc := admits_contiguous es
  unfold check
  split
  · rename_i hmem
    unfold Contiguous at hc
    rw [hc, List.mem_range] at hmem
    omega
  · rfl

end ForeignHomeTrust
