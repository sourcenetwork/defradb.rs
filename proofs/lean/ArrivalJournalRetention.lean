-- A collection gives each new name a ticket. A second visit gets no second
-- ticket. A full truncate rules a line under the list without resetting the
-- counter. Old tickets can stay in the name index forever, but must neither
-- hide a returning visitor nor appear on a page, even during cleanup.
-- Rust: crates/database/db/src/event/arrivals.rs (doc_key, record, retire,
-- rows, drop_rows), event/update_retention.rs (drop_through) and
-- collection/ops/truncate/all.rs (truncate_documents).
-- The first visit keeps the historical key, no matter which generation issued it.
-- Full-head cuts use the new cutoff. A partial cut must also retain any
-- returning ticket above it, using the generation saved with that append.
namespace ArrivalJournalRetention -- Keep these ticket rules together.

inductive Key where -- An old store needs no rewrite to join in.
  | legacy (doc : String) -- The original DocID key.
  | current (generation : Nat) (doc : String) -- A different prefix also names the cut.
  deriving DecidableEq -- We can compare keys exactly.

def key (g : Nat) (d : String) : Key := -- Logical key for the retained set.
  if g = 0 then .legacy d else .current g d

-- A first arrival does not depend on the collection's cutoff. Both readers
-- and writers switch keys only when the first ticket has been retired.
def physical (first floor : Nat) (doc : String) : Key :=
  if first ≠ 0 ∧ first ≤ floor then .current floor doc else .legacy doc

-- A partial cut can fall between a returning ticket's generation and its
-- cursor. Both reads and replays must still use the saved generation.
def retainedKey (first floor saved ticket : Nat) (d : String) : Key :=
  if first ≠ 0 ∧ first ≤ floor ∧ saved ≠ 0 ∧ floor < ticket
  then .current saved d else physical first floor d

theorem live_return_survives (first floor saved ticket : Nat) (d : String)
    (seen : first ≠ 0) (old : first ≤ floor) (returned : saved ≠ 0) (live : floor < ticket) :
    retainedKey first floor saved ticket d = .current saved d := by
  simp [retainedKey, seen, old, returned, live]

-- With all tickets at or below the cut the simple selection below suffices.
theorem full_cut_selection (first floor saved ticket : Nat) (d : String) (ended : ticket ≤ floor) :
    retainedKey first floor saved ticket d = physical first floor d := by
  simp [retainedKey, Nat.not_lt.mpr ended]

theorem fresh_crosses_cut (floor next : Nat) (doc : String) (later : floor < next) :
    physical 0 floor doc = physical next floor doc := by
  -- The ticket assigned at commit is still above the cut.
  simp [physical, Nat.not_le.mpr later]

theorem returning_switches (first floor : Nat) (doc : String)
    (present : first ≠ 0) (retired : first ≤ floor) :
    physical first floor doc ≠ physical 0 floor doc := by
  -- The retired once key cannot consume the next arrival.
  simp [physical, present, retired]

-- Two visits share a key exactly when both their generation and DocID agree.
theorem key_identity (g h : Nat) (d e : String) : -- Compare any two generations and names.
    key g d = key h e ↔ g = h ∧ d = e := by -- No earlier generation can block a later one.
  by_cases hg : g = 0 <;> by_cases hh : h = 0 -- Each side may use the historical format.
  · simp [key, hg, hh] -- Two historical keys compare just their names.
  · simp [key, hg, hh, Ne.symm hh] -- A new prefix never matches an old one.
  · simp [key, hg, hh] -- Nor does an old prefix match a new one.
  · simp [key, hg, hh] -- Two new keys compare both fields.

structure Journal where -- The durable numbers used by a page.
  floor : Nat -- Ignore tickets at or below this cut.
  head : Nat -- The last ticket ever handed out.
  once : Key → Nat -- Zero means this key has no ticket.
  saved : String → Nat -- Last generation written with each returning name, or zero.

def Valid (j : Journal) : Prop := -- A ticket belongs to the generation that issued it.
  j.floor ≤ j.head ∧ -- The cut cannot outrun the counter.
  ∀ g d, j.once (key g d) ≠ 0 → -- For any key that is present,
    g < j.once (key g d) ∧ j.once (key g d) ≤ j.head -- its number lies above its cut and below or at the head.

def publish (j : Journal) (snapshot : Nat) : Journal :=
  { j with floor := max j.floor snapshot } -- A delayed cut never moves the line back.

def retire (j : Journal) : Journal := publish j j.head -- Full cut with no intervening arrival.

def selected (j : Journal) (d : String) : Key :=
  retainedKey (j.once (.legacy d)) j.floor (j.saved d) (j.once (key (j.saved d) d)) d

-- A returning document's ticket issued during marking remains the lookup result after publication.
theorem partial_cut_lookup (j : Journal) (d : String) (snapshot : Nat)
    (seen : j.once (.legacy d) ≠ 0) (old : j.once (.legacy d) ≤ j.floor)
    (returned : j.saved d ≠ 0) (live : max j.floor snapshot < j.once (key (j.saved d) d)) :
    selected (publish j snapshot) d = key (j.saved d) d := by
  simp only [selected, publish]
  rw [live_return_survives _ _ _ _ _ seen (Nat.le_trans old (Nat.le_max_left _ snapshot)) returned live]
  simp [key, returned]

def append (j : Journal) (d : String) : Journal :=
  let dest := physical (j.once (.legacy d)) j.floor d -- A live pointer would have stopped the append.
  { j with head := j.head + 1,
           saved := fun e => if (j.once (.legacy d) ≠ 0 ∧ j.once (.legacy d) ≤ j.floor) ∧ e = d
                             then j.floor else j.saved e, -- Only returning names need a pointer.
           once := fun other => if other = dest then j.head + 1 else j.once other }

def record (j : Journal) (d : String) : Journal :=
  if j.once (selected j d) ≠ 0 then j else append j d

-- A first arrival leaves the pointer alone, even after a previous truncate.
theorem first_no_pointer (j : Journal) (d : String) (fresh : j.once (.legacy d) = 0) :
    (record j d).saved d = j.saved d := by
  simp [record, selected, retainedKey, physical, append, fresh]

-- Replaying a live return after publishing the snapshot changes nothing.
theorem partial_cut_replay (j : Journal) (d : String) (snapshot : Nat)
    (seen : j.once (.legacy d) ≠ 0) (old : j.once (.legacy d) ≤ j.floor)
    (returned : j.saved d ≠ 0) (live : max j.floor snapshot < j.once (key (j.saved d) d)) :
    record (publish j snapshot) d = publish j snapshot := by
  unfold record
  rw [partial_cut_lookup j d snapshot seen old returned live]
  exact if_pos (Nat.ne_of_gt (Nat.lt_of_le_of_lt (Nat.zero_le _) live))

-- Writing a fresh legacy ticket keeps it above the cut. A returning visit
-- writes only the generation key, leaving the retired legacy ticket alone.
theorem append_selected (j : Journal) (ok : Valid j) (d : String) :
    selected (append j d) d = physical (j.once (.legacy d)) j.floor d := by
  have later : j.floor < j.head + 1 := Nat.lt_succ_of_le ok.1
  by_cases old : j.once (.legacy d) ≠ 0 ∧ j.once (.legacy d) ≤ j.floor
  · have positive : j.floor ≠ 0 := by omega
    simp [selected, append, physical, retainedKey, old, positive, key, later]
  · simp [selected, append, physical, retainedKey, old, Nat.not_le.mpr later]

-- Any collected head preserves the bounds, even when another writer advanced the head.
theorem publish_valid (j : Journal) (ok : Valid j) (snapshot : Nat) (captured : snapshot ≤ j.head) :
    Valid (publish j snapshot) :=
  ⟨Nat.max_le.mpr ⟨ok.1, captured⟩, ok.2⟩

-- A full cut is the special case where the captured head still equals the live head.
theorem retire_valid (j : Journal) (ok : Valid j) : Valid (retire j) :=
  publish_valid j ok j.head (Nat.le_refl _)

-- Appending preserves the bounds on all tickets, old and new alike.
theorem record_valid (j : Journal) (ok : Valid j) (d : String) : Valid (record j d) := by -- One arbitrary visit.
  simp only [record] -- Show the duplicate check.
  split -- Was this key already present?
  · exact ok -- A duplicate changes nothing.
  · refine ⟨Nat.le.step ok.1, ?_⟩ -- The line still lies below the new head.
    intro g e -- Pick any key, even a historical one.
    simp only [append] -- Read the new index at that key.
    split -- Was that the key just written?
    · rename_i same -- The new ticket's key matches.
      have := ok.1
      unfold physical at same
      split at same
      · by_cases zero : g = 0
        · simp [key, zero] at same
        · simp [key, zero] at same
          omega
      · by_cases zero : g = 0
        · omega
        · simp [key, zero] at same
    · intro present -- The ticket already existed.
      exact ⟨(ok.2 g e present).1, Nat.le.step (ok.2 g e present).2⟩ -- The upper bound only grew.

-- Replaying the same arrival cannot move the head or change any ticket.
theorem replay (j : Journal) (ok : Valid j) (d : String) :
    record (record j d) d = record j d := by
  by_cases present : j.once (selected j d) ≠ 0
  · simp [record, present]
  · simp only [record, if_neg present, append_selected j ok d]
    simp [append]

-- After a full truncate no name points to an old ticket in the current generation.
theorem retired_lookup (j : Journal) (ok : Valid j) (d : String) : -- Pick even a name already on disk.
    (retire j).once (selected (retire j) d) = 0 := by
  have ticket : j.once (key (j.saved d) d) ≤ j.head := by
    by_cases absent : j.once (key (j.saved d) d) = 0
    · simp [absent]
    · exact (ok.2 _ _ absent).2
  simp only [retire, publish, selected, Nat.max_eq_right ok.1, full_cut_selection _ _ _ _ _ ticket]
  by_cases missing : j.once (.legacy d) = 0
  · simp [physical, missing]
  · have bounds := ok.2 0 d (by simpa [key] using missing)
    simp [key] at bounds
    have fresh : j.once (key j.head d) = 0 := by
      apply Classical.byContradiction
      intro present
      have := ok.2 j.head d present
      omega
    have positive : j.head ≠ 0 := by omega
    simpa [physical, missing, bounds.2, key, positive] using fresh

-- The same DocID can return, and both the head and its lookup get exactly the next ticket.
theorem recreated (j : Journal) (ok : Valid j) (d : String) : -- No assumption about how often d arrived before.
    let next := record (retire j) d -- The first commit after the cut.
    next.head = j.head + 1 ∧ next.once (selected next d) = j.head + 1 := by
  simp only [record, retired_lookup j ok d, ne_eq, not_true_eq_false, if_false,
    append_selected (retire j) (retire_valid j ok) d]
  simp [append, retire, publish]

def nextCursor (j : Journal) (after limit : Nat) : Nat := -- For a reader at or below the head,
  min j.head (max after j.floor + limit) -- skip old tickets before applying the limit.

-- An old checkpoint immediately catches up when the entire list has been retired.
theorem empty_page (j : Journal) (after limit : Nat) : -- Any page size works.
    nextCursor (retire j) after limit = j.head := by -- The cursor still reaches the old head.
  simp only [nextCursor, retire, publish] -- The floor is at least the old head.
  omega -- The head is the smaller bound.

-- Starting on either side of the cut returns precisely the next kept tickets that fit.
theorem page_window (j : Journal) (after limit p : Nat) : -- Test membership for any ticket p.
    (max after j.floor < p ∧ p ≤ nextCursor j after limit) ↔ -- The interval the page reads
    (after < p ∧ j.floor < p ∧ p ≤ j.head ∧ p - max after j.floor ≤ limit) := by -- counts only surviving tickets.
  unfold nextCursor -- Open the upper bound.
  omega -- Compare the two endpoints.

-- A cleaner that saved an earlier cut never erases a later ticket, even with a huge slice.
theorem cleanup_preserves_new (first width cut p : Nat) (later : cut < p) : -- A writer arrived after the snapshot.
    ¬ (first ≤ p ∧ p ≤ min cut (first + width - 1)) := by -- The ticket lies outside this slice.
  omega -- The saved cut is always an upper bound.

end ArrivalJournalRetention -- End of the ticket rules.
