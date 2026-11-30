/-!
# PeerFifo: the bounded peer sets behind the pinc disconnect gate

The story, in plain words. When a node stops talking to a peer on purpose, or
hears that a peer stopped talking to it, it writes the peer down in a small
table: `blocked` for peers it disconnected itself, `quiet` for peers that
disconnected it. Both tables are the same structure, `PeerFifo`, and all that
matters here is that the table stays small, because the peers that disconnect
are chosen by the network, not by us.

Every peer in the table has a number: the number the table's counter had when
the peer was written down. Each write also goes on the end of a queue, oldest
first, as the pair (peer, number). A peer dropped and written down again has
two queue entries, and only the later one, its latest, counts; the older one
is stale.

A write does two things to keep the table small:
* while more peers are in the table than its capacity allows (`MAX_GATED_PEERS`
  is the usual capacity), it pops queue entries from the front, skipping stale
  ones, and the first live entry it pops takes its peer out of the table. One
  write therefore takes at most one live peer out, and it tells the caller
  which peer that was, so the caller can tell pinc to forget its cached answer;
* when the queue grows past twice the capacity, every stale entry is swept
  out, so the queue only keeps entries of the peers still in the table.

A drop (`remove`) takes the peer out of the table and leaves its queue entry
behind, stale; that is why a popped entry must compare the number before it
removes a peer.

A tiny example, the one this table got wrong before. Capacity 2. Write A,
write B. Now drop B and write C: two peers are in the table, which is the
capacity, so nothing is evicted and A stays. An older version counted the
stale B entry as if it were a live peer and evicted A, dropping a peer it
should have kept. Another example. Peer 1 is dropped (its old entry has
number 0) and written down again (number 1). When the old entry is popped,
peer 1 must stay in the table, because its latest entry is number 1; a pop
that removes by peer alone would wrongly drop it and never report it.

What must never happen:
* more peers in the table than the capacity (`live_bounded`), or a queue
  longer than twice the capacity (`queue_bounded`); the queue's live entries
  never name a peer twice (`liveEntries_peers_nodup`), so counting them counts
  the peers the table names, the `latest.len()` the code compares to the
  capacity;
* a write taking a peer out of the table while the table was not over its
  capacity (`insert_evicts_only_over_capacity`), which is the capacity-2
  A, B, drop B, C case (`evicts_nothing_when_at_capacity`) — the bug
  CodeRabbit found, where a stale entry was counted as a live peer;
* a write taking out anything but the oldest peer still in the table
  (`insert_evicted_is_oldest_live`), and a stale queue entry costing a peer
  (`evicts_oldest_live_after_stale`);
* a stale popped entry taking a peer out of the table
  (`stale_pop_keeps_live`, `trim_stale_removes_nothing`);
* a write reporting one peer as evicted while that peer stayed, or none while
  a peer left (`insert_evicted_left`, `insert_no_evict_keeps_live`); the peer
  reported is exactly the one whose entry left and no other peer is touched
  (`insert_evicted_others_keep`), and that entry was live when it was taken
  out (`insert_evicted_was_live`), which is what lets the caller tell pinc to
  forget that peer's cached answer and no other;
* a peer just written down not being in the table (`insert_contains`);
* writing down a peer already in the table changing anything
  (`insert_present_noop`);
* a dropped peer still being in the table (`remove_not_contains`), or a drop
  of a peer that was not there changing anything (`remove_absent_noop`);
* the table naming a peer entry the queue no longer has, so that entry could
  never leave the table again (`latest_in_order`);
* and a pop that checks only the peer, not the number, dropping a peer written
  down again after a drop, which is why the code compares the number
  (`forget_by_peer_drops_live`).

The small-table promise is kept by every write and every drop
(`sound_insert`, `sound_remove`): from a table inside its capacity with fresh
numbers and no repeated queue entry, both leave one.

The order of writes and drops around the gate is the TLA+ model
`proofs/tla/PincStickyDisconnect.tla`; this file proves the table's own laws
for queues of any length.

Rust anchors: `crates/database/p2p/src/pinc/disconnect_gate.rs`
`PeerFifo::insert` (which returns `Insert { added, evicted }`), `PeerFifo::remove`,
`PeerFifo::contains`, `PeerFifo::evicted`, and `MAX_GATED_PEERS`.
-/

namespace DisconnectGate

-- The table (`PeerFifo::latest`): each peer in it, as the number it was written with.
abbrev Latest := Nat → Option Nat

-- One queue entry (`(peer, number)` in `PeerFifo::order`).
structure Entry where
  -- The peer written down.
  peer : Nat
  -- The number the table's counter had for it.
  number : Nat
deriving DecidableEq

-- The whole table: the peers, the queue (oldest first), the next number to hand
-- out, the capacity, and how many peers have left to make room
-- (`PeerFifo`'s `latest`, `order`, `next`, `capacity` and `evicted` fields).
structure Fifo where
  -- Each peer in the table, with its latest number.
  latest : Latest
  -- Every write still kept, oldest first.
  order : List Entry
  -- The number the next write gets.
  next : Nat
  -- The most peers the table may name (`MAX_GATED_PEERS`).
  capacity : Nat
  -- How many peers have been dropped to make room.
  evicted : Nat

-- What a write reports (`PeerFifo::Insert`): the table after it, whether the
-- peer was new, and the peer it took out of the table, if any.
structure Inserted where
  -- The table after the write.
  fifo : Fifo
  -- Did the peer get written down (it was not there already)?
  added : Bool
  -- Which peer left the table to make room, if one did.
  evicted : Option Nat

-- `contains`: is the peer in the table?
def contains (s : Fifo) (p : Nat) : Bool :=
  -- A peer is in the table exactly when it has a number.
  (s.latest p).isSome

-- `set`: write a peer down with a number, leaving every other peer alone.
def set (l : Latest) (p n : Nat) : Latest :=
  -- That peer gets the number; every other peer keeps its own.
  fun x => if x = p then some n else l x

-- Dropping a peer: take it out of the table.
def unset (l : Latest) (p : Nat) : Latest :=
  -- That peer loses its number; every other peer keeps its own.
  fun x => if x = p then none else l x

-- Is this queue entry the peer's latest entry?
def isLive (l : Latest) (e : Entry) : Bool :=
  -- It counts only while the table still names the peer with this very number.
  match l e.peer with
  | none => false
  | some n => e.number == n

-- The queue entries that still count, oldest first.
def liveEntries (l : Latest) (q : List Entry) : List Entry :=
  -- Keep exactly the entries the table still names.
  q.filter (isLive l)

-- How many peers the table names, counted along the queue.
def liveCount (l : Latest) (q : List Entry) : Nat :=
  -- One live entry per peer still in the table.
  (liveEntries l q).length

-- Popping one entry: drop its peer only if the entry is still that peer's latest.
def popEntry (l : Latest) (e : Entry) : Latest :=
  -- Compare the number, not just the peer.
  if isLive l e then unset l e.peer else l

-- What the pop loop leaves behind: the table, the queue, the live entries it
-- took out (oldest first), and how many entries it popped.
structure Trimmed where
  -- The table after the pops.
  latest : Latest
  -- The queue after the pops, oldest first.
  order : List Entry
  -- The live entries the pops took out of the table, oldest first.
  removed : List Entry
  -- How many queue entries the pops dropped, live or stale.
  popped : Nat

-- The pop loop (`PeerFifo::insert`'s `while let ... pop_front`): while the
-- table names more peers than the capacity, pop the oldest entry; a stale one
-- is dropped and the loop goes on, and the first live one takes its peer out
-- of the table and ends the loop (at most one peer leaves per write).
def trim (cap : Nat) : List Entry → Latest → Trimmed
  -- An empty queue has nothing to pop.
  | [], l => ⟨l, [], [], 0⟩
  -- The oldest entry pops first.
  | e :: es, l =>
    if cap < liveCount l (e :: es) then
      if isLive l e then
        -- A live entry: its peer leaves the table, and the loop stops.
        ⟨unset l e.peer, es, [e], 1⟩
      else
        -- A stale entry: drop it and look at the next.
        let r := trim cap es l
        ⟨r.latest, r.order, r.removed, r.popped + 1⟩
    else ⟨l, e :: es, [], 0⟩

-- Sweeping stale entries: when the queue is longer than twice the capacity,
-- keep only the live entries.
def compact (cap : Nat) (s : Fifo) : Fifo :=
  if 2 * cap < s.order.length then
    -- Everything stale goes; every peer still named keeps its entry.
    { s with order := liveEntries s.latest s.order }
  else s

-- The queue after the new entry is pushed: what the pop loop then sees.
def pushed (p : Nat) (s : Fifo) : List Entry :=
  -- The newest entry goes on the end.
  s.order ++ [⟨p, s.next⟩]

-- The pop loop over the pushed queue, with the new peer in the table.
def popped (p : Nat) (s : Fifo) : Trimmed :=
  -- The new peer's entry is last, so pops reach it only after every older one.
  trim s.capacity (pushed p s) (set s.latest p s.next)

-- The table after the pops, before the sweep: the new peer is written down and
-- its number spent, and each live peer the pops took out is counted.
def trimmed (p : Nat) (s : Fifo) : Fifo :=
  -- The pops' table and queue, one more number handed out, the evictions counted.
  { latest := (popped p s).latest,
    order := (popped p s).order,
    next := s.next + 1,
    capacity := s.capacity,
    evicted := s.evicted + (popped p s).removed.length }

-- `insert` on a peer that is not in the table yet: write it down, take the
-- oldest live peer out while the table is over its capacity, then sweep.
def insertNew (p : Nat) (s : Fifo) : Inserted :=
  -- The pops, then the sweep, and the popped peer reported to the caller.
  { fifo := compact s.capacity (trimmed p s),
    added := true,
    evicted := (popped p s).removed.head?.map (fun e => e.peer) }

-- `insert`: write a peer down unless it is already there.
def insert (p : Nat) (s : Fifo) : Inserted :=
  if s.latest p = none then
    -- A new peer is written down and may push the oldest live peer out.
    insertNew p s
  -- A peer already in the table keeps its entry and nothing changes.
  else ⟨s, false, none⟩

-- `remove`: drop a peer from the table; its queue entry stays behind, stale.
def remove (p : Nat) (s : Fifo) : Fifo :=
  -- Only the table changes.
  { s with latest := unset s.latest p }

-- The counter only grows, so every queued number is below the next one.
def Fresh (s : Fifo) : Prop :=
  -- No queued entry carries the number the next write will get.
  ∀ e ∈ s.order, e.number < s.next

-- No entry sits in the queue twice.
def Unique (s : Fifo) : Prop :=
  -- The queue is a list without repeats.
  s.order.Nodup

-- Every peer the table names has its own entry in the queue.
def LatestInOrder (l : Latest) (q : List Entry) : Prop :=
  -- For each peer the table holds, the queue has that very entry.
  ∀ p n, l p = some n → (⟨p, n⟩ : Entry) ∈ q

-- What the caller's word `capacity` asks of a table before a write: at least
-- one place, no more peers than places, at most twice as many queue entries,
-- fresh numbers, and no entry twice.
structure Sound (s : Fifo) : Prop where
  -- There is room for at least one peer (`with_capacity` forces capacity ≥ 1).
  positive : 1 ≤ s.capacity
  -- The table never names more peers than its capacity.
  liveLe : liveCount s.latest s.order ≤ s.capacity
  -- The queue keeps at most two entries per place.
  queueLe : s.order.length ≤ 2 * s.capacity
  -- Every queued number was handed out already.
  fresh : Fresh s
  -- No entry sits in the queue twice.
  unique : Unique s

/-! ## Reading the queue: what is live, what is not -/

-- A single entry is live exactly when the table names its number.
theorem isLive_eq (l : Latest) (e : Entry) :
    isLive l e = true ↔ l e.peer = some e.number := by
  -- Read the number the table has, if any.
  unfold isLive
  cases hl : l e.peer with
  | none => simp [hl]
  | some n =>
    -- The numbers compare equal exactly when they are the same.
    show (e.number == n) = true ↔ some n = some e.number
    rw [beq_iff_eq, Option.some.injEq]
    exact eq_comm

-- A live entry's number is the table's answer for its peer.
theorem isLive_some (l : Latest) (e : Entry) (h : isLive l e = true) :
    l e.peer = some e.number :=
  -- The only way the check passes.
  (isLive_eq l e).mp h


theorem isLive_true (l : Latest) (e : Entry) (h : l e.peer = some e.number) :
    isLive l e = true :=
  -- The check compares that very number.
  (isLive_eq l e).mpr h

-- An entry the table no longer names (or names with another number) is stale.
theorem isLive_false (l : Latest) (e : Entry) (h : l e.peer ≠ some e.number) :
    isLive l e = false := by
  -- Read the number the table has and compare.
  unfold isLive
  cases hl : l e.peer with
  | none => rfl
  | some n =>
    have hne : e.number ≠ n := by
      intro hh
      exact h (by rw [hl, hh])
    simp [hl, beq_iff_eq, hne]

-- A queue entry is live exactly when it is queued and the table names its number.
theorem mem_liveEntries (l : Latest) (q : List Entry) (e : Entry) :
    e ∈ liveEntries l q ↔ e ∈ q ∧ l e.peer = some e.number := by
  -- Keep the entries the table names, nothing else.
  unfold liveEntries
  rw [List.mem_filter]
  constructor
  · rintro ⟨hm, hl⟩
    exact ⟨hm, isLive_some l e hl⟩
  · rintro ⟨hm, hl⟩
    exact ⟨hm, isLive_true l e hl⟩

-- A live head joins the live entries; a stale head does not.
theorem liveEntries_cons_live (l : Latest) (e : Entry) (es : List Entry)
    (h : isLive l e = true) :
    liveEntries l (e :: es) = e :: liveEntries l es := by
  -- The head is kept and the rest is filtered as before.
  simp [liveEntries, List.filter_cons, h]

-- A stale head leaves only the rest.
theorem liveEntries_cons_stale (l : Latest) (e : Entry) (es : List Entry)
    (h : isLive l e = false) :
    liveEntries l (e :: es) = liveEntries l es := by
  -- The head is dropped and the rest is filtered as before.
  simp [liveEntries, List.filter_cons, h]

-- Two queues written one after the other keep their live entries in the same order.
theorem liveEntries_append (l : Latest) (q r : List Entry) :
    liveEntries l (q ++ r) = liveEntries l q ++ liveEntries l r := by
  -- Filtering a joined queue filters both parts.
  simp [liveEntries, List.filter_append]

-- Filtering the live entries again keeps them all.
theorem liveEntries_idem (l : Latest) (q : List Entry) :
    liveEntries l (liveEntries l q) = liveEntries l q := by
  -- Every kept entry is still live.
  unfold liveEntries
  rw [List.filter_filter]
  apply List.filter_congr
  intro x _
  by_cases h : isLive l x = true <;> simp [h]

-- A pop can only lose entries, never gain them: its liveness implies the old one's.
theorem isLive_popEntry_imp (l : Latest) (e : Entry) (x : Entry) :
    isLive (popEntry l e) x = true → isLive l x = true := by
  -- A live pop unsets one peer; every other entry is untouched.
  unfold popEntry
  split
  · rename_i hlive
    intro h
    by_cases hpe : x.peer = e.peer
    · -- The popped peer can no longer be live.
      have hnone : (unset l e.peer) x.peer = none := by simp [unset, hpe]
      unfold isLive at h
      rw [hnone] at h
      simp at h
    · have hsame : (unset l e.peer) x.peer = l x.peer := by simp [unset, hpe]
      unfold isLive at h ⊢
      rw [hsame] at h
      exact h
  · intro h
    exact h

-- Dropping a peer can only make an entry stale.
theorem isLive_unset_imp (l : Latest) (p : Nat) (x : Entry) :
    isLive (unset l p) x = true → isLive l x = true := by
  -- Only the dropped peer's own entry stops counting.
  intro h
  by_cases hpe : x.peer = p
  · have hnone : (unset l p) x.peer = none := by simp [unset, hpe]
    unfold isLive at h
    rw [hnone] at h
    simp at h
  · have hsame : (unset l p) x.peer = l x.peer := by simp [unset, hpe]
    unfold isLive at h ⊢
    rw [hsame] at h
    exact h

-- Dropping one live entry's peer leaves another entry's liveness alone.
theorem isLive_unset_of_ne (l : Latest) (e x : Entry) (hl : isLive l e = true)
    (hne : x ≠ e) : isLive (unset l e.peer) x = isLive l x := by
  -- Two live entries with the same peer have the same number, hence are the
  -- same entry, so `x` is another peer and the drop never touches it.
  have heSome := isLive_some l e hl
  by_cases hx : isLive l x = true
  · have hxSome := isLive_some l x hx
    have hpx : x.peer ≠ e.peer := by
      intro h
      have hxSome' : l e.peer = some x.number := by
        rw [h] at hxSome
        exact hxSome
      rw [heSome] at hxSome'
      have hnum : e.number = x.number := Option.some.inj hxSome'
      exact hne (by cases x; cases e; simp_all)
    have hsame : (unset l e.peer) x.peer = l x.peer := by simp [unset, hpx]
    rw [hx]
    exact isLive_true _ x (by rw [hsame]; exact hxSome)
  · have hxf : isLive l x = false := by
      cases hh : isLive l x with
      | false => rfl
      | true => exact absurd hh hx
    rw [hxf]
    cases hh : isLive (unset l e.peer) x with
    | false => rfl
    | true =>
      -- A drop can only make an entry stale, never live.
      exact absurd (isLive_unset_imp l e.peer x hh) (by rw [hxf]; simp)

-- Dropping a peer never makes the table bigger.
theorem liveCount_unset_le (l : Latest) (q : List Entry) (p : Nat) :
    liveCount (unset l p) q ≤ liveCount l q := by
  -- One entry at a time.
  induction q with
  | nil => simp [liveCount, liveEntries]
  | cons e es ih =>
    unfold liveCount at ih ⊢
    by_cases h1 : isLive (unset l p) e = true
    · have h2 : isLive l e = true := isLive_unset_imp l p e h1
      rw [liveEntries_cons_live _ e es h1, liveEntries_cons_live _ e es h2]
      simp only [List.length_cons]
      omega
    · have h1' : isLive (unset l p) e = false := by
        cases hh : isLive (unset l p) e with
        | false => rfl
        | true => exact absurd hh h1
      rw [liveEntries_cons_stale _ e es h1']
      by_cases h2 : isLive l e = true
      · rw [liveEntries_cons_live _ e es h2]
        simp only [List.length_cons]
        omega
      · have h2' : isLive l e = false := by
          cases hh : isLive l e with
          | false => rfl
          | true => exact absurd hh h2
        rw [liveEntries_cons_stale _ e es h2']
        exact ih

-- Writing a peer down with a fresh number does not change the other entries' liveness.
theorem isLive_set_of_mem (s : Fifo) (p : Nat) (hnone : s.latest p = none) (hfresh : Fresh s)
    (x : Entry) (hx : x ∈ s.order) :
    isLive (set s.latest p s.next) x = isLive s.latest x := by
  -- A queued entry of the new peer would carry a number below the new one, so
  -- it is stale both before and after; every other peer is untouched.
  unfold isLive
  by_cases hpe : x.peer = p
  · have hxnum : x.number ≠ s.next := by
      have hlt := hfresh x hx
      simp only at hlt
      omega
    rw [hpe, hnone]
    simp [set, hxnum, beq_iff_eq]
  · simp [set, hpe]

-- Two live queue entries of the same peer are the same entry.
theorem isLive_eq_of_same_peer (l : Latest) (x e : Entry)
    (hx : isLive l x = true) (he : isLive l e = true) (hp : x.peer = e.peer) : x = e := by
  -- The table names one number per peer, so both entries carry that number.
  have h1 := isLive_some l x hx
  have h2 := isLive_some l e he
  rw [hp, h2] at h1
  have hnum : x.number = e.number := (Option.some.inj h1).symm
  cases x
  cases e
  simp_all

-- The live entries name each peer at most once, so counting them counts the
-- peers in the table (`latest.len()` in the code).
theorem liveEntries_peers_nodup (l : Latest) (q : List Entry) (hnd : q.Nodup) :
    ((liveEntries l q).map (fun e => e.peer)).Nodup := by
  -- One entry at a time: a live head's peer is not the peer of a later live one.
  induction q with
  | nil => simp [liveEntries]
  | cons e es ih =>
    have hes : es.Nodup := hnd.tail
    have he : e ∉ es := (List.nodup_cons.mp hnd).1
    by_cases hl : isLive l e = true
    · rw [liveEntries_cons_live l e es hl]
      simp only [List.map_cons, List.nodup_cons]
      refine ⟨?_, ih hes⟩
      intro hmem
      rcases List.mem_map.mp hmem with ⟨x, hx, hxp⟩
      have hxes : x ∈ es := (List.mem_filter.mp (show x ∈ es.filter (isLive l) from hx)).1
      have hxne : x ≠ e := by
        intro h
        exact he (h ▸ hxes)
      exact hxne (isLive_eq_of_same_peer l x e (isLive_true l x (by
        exact (mem_liveEntries l es x).mp ((by
          simpa [liveEntries] using hx) : x ∈ liveEntries l es) |>.2)) hl hxp)
    · -- A stale head is not counted, so the rest decides.
      have hl' : isLive l e = false := by
        cases hh : isLive l e with
        | false => rfl
        | true => exact absurd hh hl
      rw [liveEntries_cons_stale l e es hl']
      exact ih hes

-- The queue's live entries are the same before and after writing a new peer.
theorem liveEntries_set_order (s : Fifo) (p : Nat) (hnone : s.latest p = none)
    (hfresh : Fresh s) :
    liveEntries (set s.latest p s.next) s.order = liveEntries s.latest s.order := by
  -- Entry by entry.
  unfold liveEntries
  apply List.filter_congr
  intro x hx
  exact isLive_set_of_mem s p hnone hfresh x hx

-- Writing a new peer down adds exactly one live entry to the queue.
theorem liveCount_set_pushed (s : Fifo) (p : Nat) (hnone : s.latest p = none)
    (hfresh : Fresh s) :
    liveCount (set s.latest p s.next) (pushed p s) = liveCount s.latest s.order + 1 := by
  -- The old entries keep their liveness; the new entry is live.
  have hl : isLive (set s.latest p s.next) ⟨p, s.next⟩ = true := by
    apply isLive_true
    simp [set]
  unfold liveCount pushed
  rw [liveEntries_append, liveEntries_cons_live _ _ [] hl,
    liveEntries_set_order s p hnone hfresh]
  simp [liveEntries]

/-! ## The pop loop -/

-- Dropping a live entry's peer leaves the rest of the queue counted as before.
theorem liveEntries_unset_of_nodup (l : Latest) (e : Entry) (es : List Entry)
    (he : e ∉ es) (hl : isLive l e = true) :
    liveEntries (unset l e.peer) es = liveEntries l es := by
  -- No other entry of the queue is this very entry.
  unfold liveEntries
  apply List.filter_congr
  intro x hx
  have hne : x ≠ e := by
    intro h
    exact he (h ▸ hx)
  exact isLive_unset_of_ne l e x hl hne

-- A live head adds one to the count; a stale head adds nothing.
theorem liveCount_cons_live (l : Latest) (e : Entry) (es : List Entry)
    (h : isLive l e = true) : liveCount l (e :: es) = liveCount l es + 1 := by
  -- The head is kept and the rest is counted as before.
  unfold liveCount
  rw [liveEntries_cons_live l e es h]
  simp

-- A stale head adds nothing to the count.
theorem liveCount_cons_stale (l : Latest) (e : Entry) (es : List Entry)
    (h : isLive l e = false) : liveCount l (e :: es) = liveCount l es := by
  -- The head is dropped and the rest is counted as before.
  unfold liveCount
  rw [liveEntries_cons_stale l e es h]

-- The loop stops only once the table names no more peers than the capacity,
-- as long as it was at most one peer over when the loop began.
theorem trim_liveCount_le (cap : Nat) (q : List Entry) (l : Latest) (hnd : q.Nodup)
    (h : liveCount l q ≤ cap + 1) :
    liveCount (trim cap q l).latest (trim cap q l).order ≤ cap := by
  -- One entry at a time: a stale head changes nothing and the next step sees
  -- the same count; a live head is the one peer over the limit, it leaves, and
  -- the loop stops there.
  induction q generalizing l with
  | nil =>
    have hz : liveCount l [] = 0 := by simp [liveCount, liveEntries]
    simp [trim, hz]
  | cons e es ih =>
    have hes : es.Nodup := hnd.tail
    have he : e ∉ es := (List.nodup_cons.mp hnd).1
    simp only [trim]
    split
    · by_cases hl : isLive l e = true
      · -- The live head is the one peer over: it leaves and the loop stops.
        have hcnt := liveCount_cons_live l e es hl
        have hgone : liveCount (unset l e.peer) es = liveCount l es := by
          unfold liveCount
          rw [liveEntries_unset_of_nodup l e es he hl]
        simp only [if_pos hl, hgone]
        omega
      · -- A stale head costs nothing, and the next step sees the same count.
        have hl' : isLive l e = false := by
          cases hh : isLive l e with
          | false => rfl
          | true => exact absurd hh hl
        have hcnt := liveCount_cons_stale l e es hl'
        simp only [if_neg hl]
        exact ih l hes (by omega)
    · rename_i hnot
      exact Nat.le_of_not_lt hnot

-- A queue whose live entries already fit is left exactly as it is.
theorem trim_le_cap (cap : Nat) (q : List Entry) (l : Latest)
    (h : liveCount l q ≤ cap) :
    trim cap q l = ⟨l, q, [], 0⟩ := by
  -- Case on the queue so the loop can unfold.
  cases q with
  | nil => simp [trim]
  | cons e es =>
    have hlen : ¬ cap < liveCount l (e :: es) := by omega
    simp [trim, hlen]

-- Popping never makes the queue longer.
theorem trim_length_le (cap : Nat) (q : List Entry) (l : Latest) :
    (trim cap q l).order.length ≤ q.length := by
  -- Pops only shorten the queue from the front.
  induction q generalizing l with
  | nil => simp [trim]
  | cons e es ih =>
    simp only [trim]
    split
    · split
      · simp
      · have := ih l
        simp only [List.length_cons]
        omega
    · simp

-- Popping by peer alone, forgetting the number, is the bug this file exists for.
def popByPeer (l : Latest) (e : Entry) : Latest :=
  -- Drops the peer even if this entry was replaced since.
  unset l e.peer

-- What the loop leaves in the table is what is left after unsetting exactly
-- the live entries it took out.
theorem trim_latest (cap : Nat) (q : List Entry) (l : Latest) :
    (trim cap q l).latest =
      (trim cap q l).removed.foldl (fun l e => unset l e.peer) l := by
  -- One entry at a time: a live pop unsets its peer, a stale pop changes nothing.
  induction q generalizing l with
  | nil => simp [trim]
  | cons e es ih =>
    simp only [trim]
    split
    · split
      · -- A live head is unset, exactly as the fold's first step does.
        rfl
      · -- A stale head leaves the table and keeps walking.
        exact ih l
    · rfl

-- The loop takes at most one live peer out: it stops at the first live entry.
theorem trim_removed_le_one (cap : Nat) (q : List Entry) (l : Latest) :
    (trim cap q l).removed.length ≤ 1 := by
  -- A live head is the single removal; a stale head adds nothing.
  induction q generalizing l with
  | nil => simp [trim]
  | cons e es ih =>
    simp only [trim]
    split
    · split
      · simp
      · exact ih l
    · simp

-- The peer the loop takes out is the oldest peer still in the table.
theorem trim_removed_head (cap : Nat) (q : List Entry) (l : Latest) (hnd : q.Nodup)
    (h : (trim cap q l).removed ≠ []) :
    (trim cap q l).removed.head? = (liveEntries l q).head? := by
  -- The first live entry the loop meets is the front of the queue's live entries.
  induction q generalizing l with
  | nil => simp [trim] at h
  | cons e es ih =>
    have hes : es.Nodup := hnd.tail
    have he : e ∉ es := (List.nodup_cons.mp hnd).1
    by_cases hpop : cap < liveCount l (e :: es)
    · by_cases hl : isLive l e = true
      · -- A live head is the removal, and it is the first live entry.
        have hz : trim cap (e :: es) l = ⟨unset l e.peer, es, [e], 1⟩ := by
          simp [trim, hpop, hl]
        rw [hz, liveEntries_cons_live l e es hl]
        rfl
      · -- A stale head is dropped, so the loop walks on and the head is not live.
        have hl' : isLive l e = false := by
          cases hh : isLive l e with
          | false => rfl
          | true => exact absurd hh hl
        have hz : trim cap (e :: es) l =
            ⟨(trim cap es l).latest, (trim cap es l).order, (trim cap es l).removed,
              (trim cap es l).popped + 1⟩ := by
          simp [trim, hpop, hl]
        rw [hz] at h ⊢
        rw [liveEntries_cons_stale l e es hl']
        exact ih l hes h
    · -- Nothing pops, so nothing was taken out.
      have hz : trim cap (e :: es) l = ⟨l, e :: es, [], 0⟩ := by simp [trim, hpop]
      rw [hz] at h
      simp at h

-- Every entry the pops take out was live when it was taken out, never stale.
theorem trim_removed_live (cap : Nat) (q : List Entry) (l : Latest) :
    ∀ e ∈ (trim cap q l).removed, isLive l e = true := by
  -- One entry at a time: only a live head is ever recorded as removed.
  induction q generalizing l with
  | nil => simp [trim]
  | cons e es ih =>
    intro x hx
    by_cases hpop : cap < liveCount l (e :: es)
    · by_cases hlive : isLive l e = true
      · -- The removed entry is the live head itself.
        have hz : trim cap (e :: es) l = ⟨unset l e.peer, es, [e], 1⟩ := by
          simp [trim, hpop, hlive]
        rw [hz, List.mem_singleton] at hx
        subst hx
        exact hlive
      · -- A stale head records nothing, and the rest is walked as before.
        have hstale : isLive l e = false := by
          cases hh : isLive l e with
          | false => rfl
          | true => exact absurd hh hlive
        have hz : trim cap (e :: es) l =
            ⟨(trim cap es l).latest, (trim cap es l).order, (trim cap es l).removed,
              (trim cap es l).popped + 1⟩ := by
          simp [trim, hpop, hstale]
        rw [hz] at hx
        exact ih l x hx
    · have hz : trim cap (e :: es) l = ⟨l, e :: es, [], 0⟩ := by simp [trim, hpop]
      rw [hz] at hx
      simp at hx

-- A pop of a stale entry leaves the table exactly as it was.
theorem stale_pop_keeps_live (l : Latest) (e : Entry) (h : isLive l e = false) :
    popEntry l e = l := by
  -- The number check fails, so nothing is removed.
  simp [popEntry, h]

-- When the loop took no live entry out, it left the table alone (it may still
-- have dropped stale entries from the queue).
theorem trim_stale_removes_nothing (cap : Nat) (q : List Entry) (l : Latest)
    (h : (trim cap q l).removed = []) :
    (trim cap q l).latest = l := by
  -- Unsetting nothing changes nothing.
  rw [trim_latest, h]
  rfl

-- A write of a peer that is not there yet keeps that peer: the loop stops at
-- the first live entry, and this peer's own entry is the last one.
theorem trim_keeps_back (cap : Nat) (q1 : List Entry) (l : Latest) (p n : Nat)
    (hcap : 1 ≤ cap) (hl : l p = some n)
    (hno : ∀ x ∈ q1, ¬(x.peer = p ∧ x.number = n)) :
    (trim cap (q1 ++ [⟨p, n⟩]) l).latest p = some n := by
  -- One entry at a time: no older entry is this peer's latest one, so the loop
  -- never removes the peer, and it stops with at least this one entry left.
  induction q1 generalizing l with
  | nil =>
    have hfit : ¬ cap < liveCount l ([⟨p, n⟩] : List Entry) := by
      have hone : liveCount l ([⟨p, n⟩] : List Entry) = 1 := by
        unfold liveCount
        rw [liveEntries_cons_live l ⟨p, n⟩ [] (isLive_true l ⟨p, n⟩ hl)]
        simp [liveEntries]
      omega
    have hstop := trim_le_cap cap ([⟨p, n⟩] : List Entry) l (Nat.le_of_not_lt hfit)
    simp only [List.nil_append]
    rw [hstop]
    simpa using hl
  | cons e es ih =>
    have hno' : ∀ x ∈ es, ¬(x.peer = p ∧ x.number = n) :=
      fun x hx => hno x (List.mem_cons_of_mem e hx)
    have hkeep : popEntry l e p = l p := by
      by_cases hsame : e.peer = p
      · -- A live entry of this peer would be its newest one, later in the queue.
        have hstale : isLive l e = false := by
          apply isLive_false
          rw [hsame, hl]
          intro hh
          have hnum : n = e.number := Option.some.inj hh
          exact hno e (List.mem_cons_self ..) ⟨hsame.symm ▸ rfl, hnum.symm⟩
        simp [popEntry, hstale]
      · unfold popEntry
        split
        · show (unset l e.peer) p = l p
          have hpne : ¬ p = e.peer := fun hpp => hsame hpp.symm
          simp [unset, hpne]
        · rfl
    simp only [List.cons_append]
    by_cases hpop : cap < liveCount l (e :: (es ++ [⟨p, n⟩]))
    · by_cases hlive : isLive l e = true
      · -- The loop stops here; the head is not `p`'s newest entry, so `p` stays.
        have hz : trim cap (e :: (es ++ [⟨p, n⟩])) l = ⟨unset l e.peer, es ++ [⟨p, n⟩], [e], 1⟩ := by
          simp [trim, hpop, hlive]
        rw [hz]
        by_cases hsame : e.peer = p
        · -- A live entry of this peer would be its newest one, later in the queue.
          have hsome := isLive_some l e hlive
          rw [hsame, hl] at hsome
          have hnum : n = e.number := Option.some.inj hsome
          exact absurd (show e.peer = p ∧ e.number = n from ⟨hsame, hnum.symm⟩)
            ((hno e (List.mem_cons_self ..)) : ¬(e.peer = p ∧ e.number = n))
        · show (unset l e.peer) p = some n
          have hpne : ¬ p = e.peer := fun hpp => hsame hpp.symm
          simp [unset, hpne, hl]
      · -- A stale head: the loop goes on with the same table for `p`.
        have hstale : isLive l e = false := by
          cases hh : isLive l e with
          | false => rfl
          | true => exact absurd hh hlive
        have hz : trim cap (e :: (es ++ [⟨p, n⟩])) l =
            ⟨(trim cap (es ++ [⟨p, n⟩]) l).latest,
              (trim cap (es ++ [⟨p, n⟩]) l).order,
              (trim cap (es ++ [⟨p, n⟩]) l).removed,
              (trim cap (es ++ [⟨p, n⟩]) l).popped + 1⟩ := by
          simp [trim, hpop, hstale]
        rw [hz]
        exact ih l hl hno'
    · -- Nothing pops, so the table is untouched and it already has the peer.
      have hz : trim cap (e :: (es ++ [⟨p, n⟩])) l = ⟨l, e :: (es ++ [⟨p, n⟩]), [], 0⟩ := by
        simp [trim, hpop]
      rw [hz]
      exact hl

-- The newest entry stays in the queue as well, while there is room for one peer.
theorem trim_keeps_back_mem (cap : Nat) (q1 : List Entry) (l : Latest) (p n : Nat)
    (hcap : 1 ≤ cap) (hl : l p = some n) :
    (⟨p, n⟩ : Entry) ∈ (trim cap (q1 ++ [⟨p, n⟩]) l).order := by
  -- A live head stops the loop with the rest of the queue kept whole, and a
  -- stale head walks on; either way the newest entry is still there.
  induction q1 generalizing l with
  | nil =>
    -- With one entry, the only live one is the newest one, so a pop stops there.
    have hlive : isLive l ⟨p, n⟩ = true := isLive_true l ⟨p, n⟩ hl
    simp only [List.nil_append, trim, if_pos hlive]
    split
    · -- With room for one peer, the single live entry is never popped.
      have hone : liveCount l ([⟨p, n⟩] : List Entry) = 1 := by
        unfold liveCount
        rw [liveEntries_cons_live l ⟨p, n⟩ [] hlive]
        simp [liveEntries]
      omega
    · exact List.mem_singleton_self _
  | cons e es ih =>
    simp only [List.cons_append]
    by_cases hpop : cap < liveCount l (e :: (es ++ [⟨p, n⟩]))
    · by_cases hlive : isLive l e = true
      · -- A live head keeps the rest of the queue whole.
        have hz : trim cap (e :: (es ++ [⟨p, n⟩])) l =
            ⟨unset l e.peer, es ++ [⟨p, n⟩], [e], 1⟩ := by
          simp [trim, hpop, hlive]
        rw [hz]
        simp
      · -- A stale head: the loop walks on to the rest of the queue.
        have hstale : isLive l e = false := by
          cases hh : isLive l e with
          | false => rfl
          | true => exact absurd hh hlive
        have hz : trim cap (e :: (es ++ [⟨p, n⟩])) l =
            ⟨(trim cap (es ++ [⟨p, n⟩]) l).latest,
              (trim cap (es ++ [⟨p, n⟩]) l).order,
              (trim cap (es ++ [⟨p, n⟩]) l).removed,
              (trim cap (es ++ [⟨p, n⟩]) l).popped + 1⟩ := by
          simp [trim, hpop, hstale]
        rw [hz]
        exact ih l hl
    · -- Nothing pops, so the queue keeps the new entry.
      have hz : trim cap (e :: (es ++ [⟨p, n⟩])) l = ⟨l, e :: (es ++ [⟨p, n⟩]), [], 0⟩ := by
        simp [trim, hpop]
      rw [hz]
      simp

/-! ## Sweeping stale entries -/

-- Sweeping never changes the capacity.
theorem compact_capacity (cap : Nat) (s : Fifo) : (compact cap s).capacity = s.capacity := by
  -- Only the queue changes.
  unfold compact
  split <;> rfl

-- Sweeping never changes which peers the table names.
theorem compact_latest (cap : Nat) (s : Fifo) : (compact cap s).latest = s.latest := by
  -- Only the queue changes.
  unfold compact
  split <;> rfl

-- Sweeping never changes how many peers the table names.
theorem compact_liveCount (cap : Nat) (s : Fifo) :
    liveCount (compact cap s).latest (compact cap s).order =
      liveCount s.latest s.order := by
  -- After the sweep every kept entry is live, so filtering again keeps them all.
  unfold compact
  split
  · simp only [liveCount, liveEntries_idem]
  · rfl

-- A swept queue is never longer than twice the capacity, given a table inside
-- its capacity and a queue at most one entry over twice the capacity.
theorem compact_order_le (cap : Nat) (s : Fifo)
    (hlive : liveCount s.latest s.order ≤ cap) :
    (compact cap s).order.length ≤ 2 * cap := by
  -- Either the queue is swept down to its live entries, at most one per place,
  -- or it was already short enough.
  unfold compact
  split
  · rename_i hsweep
    have hle : (liveEntries s.latest s.order).length ≤ cap := by
      simpa [liveCount] using hlive
    show (liveEntries s.latest s.order).length ≤ 2 * cap
    omega
  · rename_i hnosweep
    omega

-- Sweeping stale entries keeps the table inside the queue.
theorem compact_in (cap : Nat) (s : Fifo) (H : LatestInOrder s.latest s.order) :
    LatestInOrder (compact cap s).latest (compact cap s).order := by
  -- Every live peer's entry is live, hence kept.
  intro p n h
  rw [compact_latest] at h
  have horder : (compact cap s).order =
      if 2 * cap < s.order.length then liveEntries s.latest s.order else s.order := by
    unfold compact
    split <;> rfl
  rw [horder]
  split
  · exact (mem_liveEntries s.latest s.order ⟨p, n⟩).mpr ⟨H p n h, h⟩
  · exact H p n h

/-! ## Writes and drops -/

-- Queueing an entry the queue does not have keeps the queue free of repeats.
theorem nodup_append_one (q : List Entry) (e : Entry) (hnd : q.Nodup) (hnew : e ∉ q) :
    (q ++ [e]).Nodup := by
  -- One entry at a time: the head is not the new entry nor any later one.
  induction q with
  | nil => simp
  | cons b bs ih =>
    rw [List.cons_append, List.nodup_cons]
    have hb : b ∉ bs := (List.nodup_cons.mp hnd).1
    have hbs : bs.Nodup := (List.nodup_cons.mp hnd).2
    have hnew' : e ∉ bs := fun h => hnew (by simp [h])
    refine ⟨?_, ih hbs hnew'⟩
    intro hmem
    rcases List.mem_append.mp hmem with h1 | h1
    · exact hb h1
    · simp only [List.mem_singleton] at h1
      exact hnew (by simp [h1, List.mem_cons_self])

-- Writing a peer down and queueing it keeps the table inside the queue.
theorem set_in (l : Latest) (q : List Entry) (p n : Nat) (H : LatestInOrder l q) :
    LatestInOrder (set l p n) (q ++ [⟨p, n⟩]) := by
  intro x m h
  -- Either the new peer, queued at the back, or an old one, queued already.
  unfold set at h
  split at h
  · rename_i hx
    subst hx
    simp only [Option.some.injEq] at h
    subst h
    simp
  · exact List.mem_append_left _ (H x m h)

-- Popping the head keeps every table entry inside the rest of the queue.
theorem popEntry_in_cons (l : Latest) (e : Entry) (es : List Entry)
    (H : LatestInOrder l (e :: es)) : LatestInOrder (popEntry l e) es := by
  intro p m hx
  -- It was in the queue before, and not as the popped entry.
  have his := isLive_popEntry_imp l e ⟨p, m⟩ ((isLive_eq (popEntry l e) ⟨p, m⟩).mpr hx)
  rcases List.mem_cons.mp (H p m (isLive_some l ⟨p, m⟩ his)) with heq | hmem
  · -- The popped entry itself cannot still be live: its own number was unset.
    rw [← heq] at hx
    have hpop : popEntry l (⟨p, m⟩ : Entry) = unset l p := by
      unfold popEntry
      rw [if_pos his]
    rw [hpop] at hx
    simp [unset] at hx
  · exact hmem

-- A live pop's drop keeps every remaining table entry inside the rest of the queue.
theorem unset_in_cons (l : Latest) (e : Entry) (es : List Entry)
    (H : LatestInOrder l (e :: es)) : LatestInOrder (unset l e.peer) es := by
  intro x n hx
  -- The table still names `x`, and `x` is not the popped entry's peer.
  have hlx : l x = some n := by
    unfold unset at hx
    split at hx
    · exact absurd hx (by simp)
    · exact hx
  have hpx : x ≠ e.peer := by
    intro h
    rw [h] at hx
    simp [unset] at hx
  rcases List.mem_cons.mp (H x n hlx) with heq | hmem
  · -- That would make `x` the popped entry's peer.
    exact absurd (by rw [← heq]) hpx
  · exact hmem

-- Making room keeps the table inside the queue.
theorem trim_in (cap : Nat) (q : List Entry) (l : Latest) (H : LatestInOrder l q) :
    LatestInOrder (trim cap q l).latest (trim cap q l).order := by
  -- One popped entry at a time.
  induction q generalizing l with
  | nil => simpa [trim] using H
  | cons e es ih =>
    simp only [trim]
    split
    · split
      · -- A live head's peer leaves the table; the rest of the queue keeps the others.
        exact unset_in_cons l e es H
      · -- A stale head leaves the table alone.
        have hstale : popEntry l e = l := by
          by_cases hl : isLive l e = true
          · exact absurd hl ‹¬isLive l e = true›
          · have hl' : isLive l e = false := by
              cases hh : isLive l e with
              | false => rfl
              | true => exact absurd hh hl
            exact stale_pop_keeps_live l e hl'
        rw [← hstale]
        exact ih (popEntry l e) (popEntry_in_cons l e es H)
    · exact H

-- A write of a peer that is not there yet makes sure the peer is in the table
-- and in the queue, when there is room for one peer.
theorem insertNew_keeps (p : Nat) (s : Fifo) (hcap : 1 ≤ s.capacity)
    (hfresh : Fresh s) :
    (insertNew p s).fifo.latest p = some s.next ∧
    (⟨p, s.next⟩ : Entry) ∈ (insertNew p s).fifo.order := by
  -- The pops never take the newest entry's peer, and the sweep keeps live entries.
  have hno : ∀ x ∈ s.order, ¬(x.peer = p ∧ x.number = s.next) := by
    intro x hx hpair
    have := hfresh x hx
    omega
  have hl : set s.latest p s.next p = some s.next := by simp [set]
  have hkept := trim_keeps_back s.capacity s.order (set s.latest p s.next) p s.next
    hcap hl hno
  have hmem := trim_keeps_back_mem s.capacity s.order (set s.latest p s.next) p s.next
    hcap hl
  refine ⟨?_, ?_⟩
  · -- Sweeping keeps the table.
    simp only [insertNew, compact_latest]
    exact hkept
  · -- Sweeping keeps the live entry, which is the newest one.
    simp only [insertNew, compact]
    split
    · apply (mem_liveEntries _ _ ⟨p, s.next⟩).mpr
      exact ⟨hmem, hkept⟩
    · exact hmem

-- Promise: a peer just written down is in the table, as long as there is room for one.
theorem insert_contains (p : Nat) (s : Fifo) (hnone : s.latest p = none)
    (hcap : 1 ≤ s.capacity) (hfresh : Fresh s) :
    (insert p s).added = true ∧ contains (insert p s).fifo p = true := by
  -- A new peer is written down and, with room for one, never popped out.
  have hk := insertNew_keeps p s hcap hfresh
  constructor
  · simp [insert, hnone, insertNew]
  · simp only [insert, if_pos hnone, contains]
    rw [hk.1]
    rfl

-- Promise: writing down a peer that is already there changes nothing.
theorem insert_present_noop (p n : Nat) (s : Fifo) (h : s.latest p = some n) :
    (insert p s).fifo = s ∧ (insert p s).added = false ∧ (insert p s).evicted = none := by
  -- The presence test sees a number, so the write returns the table unchanged.
  simp [insert, h]

-- Promise: a dropped peer is not in the table.
theorem remove_not_contains (p : Nat) (s : Fifo) : contains (remove p s) p = false := by
  -- The drop clears exactly that peer's number.
  simp [contains, remove, unset]

-- A write at or below the capacity takes no peer out of the table.
theorem insert_no_evict (p : Nat) (s : Fifo) (hnone : s.latest p = none)
    (hfit : liveCount (set s.latest p s.next) (pushed p s) ≤ s.capacity) :
    (insert p s).evicted = none := by
  -- The pop loop leaves a table that fits alone, so nothing is reported.
  have htrim := trim_le_cap s.capacity _ _ hfit
  simp [insert, if_pos hnone, insertNew, popped, htrim]

-- Promise: dropping a peer that is not in the table changes nothing (the code
-- returns `false` and the caller skips telling pinc).
theorem remove_absent_noop (p : Nat) (s : Fifo) (h : s.latest p = none) :
    remove p s = s := by
  -- There is no entry to clear, so every field stays as it was.
  have hfun : unset s.latest p = s.latest := by
    funext x
    by_cases hx : x = p
    · rw [hx, h]
      simp [unset]
    · simp [unset, hx]
  cases s
  simp only [remove, hfun]

-- Promise: a peer a write takes out had its own entry in the table at the
-- moment it was taken out: an entry left stale by a drop is never the one
-- that costs a peer.
theorem insert_evicted_was_live (p : Nat) (s : Fifo) (q : Nat)
    (h : (insert p s).evicted = some q) : ∃ n, set s.latest p s.next q = some n := by
  -- A peer already in the table reports nothing, so a new peer was written down.
  by_cases hnone : s.latest p = none
  · rw [insert, if_pos hnone] at h
    simp only [insertNew, popped] at h
    cases hr : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed with
    | nil => simp [hr] at h
    | cons e es =>
      simp only [hr, List.head?_cons] at h
      have hq : e.peer = q := by
        simpa using h
      have hlive := trim_removed_live s.capacity (pushed p s) (set s.latest p s.next)
        e (by rw [hr]; exact List.mem_cons_self ..)
      rw [← hq]
      exact ⟨e.number, isLive_some _ e hlive⟩
  · simp [insert, hnone] at h

-- Promise: a write takes a peer out of the table only when it named more peers
-- than the capacity.
theorem insert_evicts_only_over_capacity (p : Nat) (s : Fifo) (q : Nat)
    (h : (insert p s).evicted = some q) :
    s.capacity < liveCount (set s.latest p s.next) (pushed p s) := by
  -- An eviction means the pop loop ran, which it does only over the capacity.
  by_cases hlt : s.capacity < liveCount (set s.latest p s.next) (pushed p s)
  · exact hlt
  · have hfit : liveCount (set s.latest p s.next) (pushed p s) ≤ s.capacity :=
      Nat.le_of_not_lt hlt
    by_cases hnone : s.latest p = none
    · rw [insert_no_evict p s hnone hfit] at h
      simp at h
    · -- A peer already in the table reports nothing.
      simp [insert, hnone] at h

-- Swapping the number a peer's entry carries for another number that the
-- queue never uses leaves the peer's liveness alone.
theorem foldl_unset_none (es : List Entry) (l : Latest) (q : Nat) (h : l q = none) :
    es.foldl (fun l e => unset l e.peer) l q = none := by
  -- A run of unsets keeps a peer that is already gone gone.
  induction es generalizing l with
  | nil => exact h
  | cons e es ih =>
    apply ih
    by_cases hpe : e.peer = q
    · simp [unset, hpe]
    · simp [unset, hpe, h]

-- The peer of the first removed live entry has left the table.
theorem trim_removed_head_gone (cap : Nat) (q : List Entry) (l : Latest) (e : Entry)
    (es : List Entry) (hr : (trim cap q l).removed = e :: es) :
    (trim cap q l).latest e.peer = none := by
  -- The run of unsets starts with this peer's own unset, and keeps it gone.
  rw [trim_latest, hr, List.foldl_cons]
  exact foldl_unset_none es (unset l e.peer) e.peer (by simp [unset])

-- The peer a write reports as evicted has left the table.
theorem insert_evicted_left (p : Nat) (s : Fifo) (q : Nat)
    (h : (insert p s).evicted = some q) : (insert p s).fifo.latest q = none := by
  -- A peer already in the table reports nothing, so a new peer was written down.
  by_cases hnone : s.latest p = none
  · rw [insert, if_pos hnone] at h ⊢
    -- The report names the peer of the first removed live entry, and that
    -- entry's unset reached the table.
    simp only [insertNew, popped, compact_latest] at h ⊢
    cases hr : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed with
    | nil => simp [hr] at h
    | cons e es =>
      simp only [hr, List.head?_cons] at h
      have hq : e.peer = q := by
        simpa using h
      rw [← hq]
      exact trim_removed_head_gone s.capacity (pushed p s) (set s.latest p s.next) e es hr
  · simp [insert, hnone] at h

-- The peer a write reports as evicted lost its entry, and every other peer
-- except the one just written keeps exactly what the write set: the report
-- names the one peer that left, so the caller knows whose cached answer to
-- forget and no other.
theorem insert_evicted_others_keep (p x : Nat) (s : Fifo) (q : Nat)
    (h : (insert p s).evicted = some q) (hx : x ≠ q) :
    (insert p s).fifo.latest x = set s.latest p s.next x := by
  -- The pops took out exactly one live entry, so the table is the old table
  -- with one peer unset, and `x` is neither that peer nor the new one.
  by_cases hnone : s.latest p = none
  · rw [insert, if_pos hnone] at h ⊢
    simp only [insertNew, popped] at h ⊢
    have hrem : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed ≠ [] := by
      intro hemp
      rw [hemp] at h
      simp at h
    -- The removed entry is the reported peer's.
    cases hr : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed with
    | nil => exact absurd hr hrem
    | cons e es =>
      simp only [hr, List.head?_cons] at h
      have hq : e.peer = q := by
        simpa using h
      have hes : es = [] := by
        have hlen : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed.length ≤ 1 :=
          trim_removed_le_one s.capacity (pushed p s) (set s.latest p s.next)
        rw [hr] at hlen
        simp only [List.length_cons] at hlen
        exact List.eq_nil_of_length_eq_zero (by omega)
      subst hes
      show (compact s.capacity (trimmed p s)).latest x = set s.latest p s.next x
      rw [compact_latest]
      show (trim s.capacity (pushed p s) (set s.latest p s.next)).latest x =
        set s.latest p s.next x
      rw [trim_latest, hr, List.foldl_cons, hq]
      show List.foldl (fun l (e : Entry) => unset l e.peer) (unset (set s.latest p s.next) q) [] x =
        set s.latest p s.next x
      simp only [List.foldl_nil]
      show (if x = q then none else set s.latest p s.next x) = set s.latest p s.next x
      rw [if_neg hx]
  · -- A peer already in the table: the write changed nothing, and the report is empty.
    cases hh : s.latest p with
    | none => exact absurd hh hnone
    | some n => simp [insert, hh] at h

-- A write that reports no eviction leaves every old peer exactly as the write
-- set it: only the new peer was added and nothing was taken out.
theorem insert_no_evict_keeps_live (p : Nat) (s : Fifo) (hnone : s.latest p = none)
    (h : (insert p s).evicted = none) :
    (insert p s).fifo.latest = set s.latest p s.next := by
  -- No live entry was popped, so the pop loop left the table alone.
  have htrim : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed = [] := by
    rw [insert, if_pos hnone] at h
    simp only [insertNew, popped] at h
    cases hr : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed with
    | nil => rfl
    | cons e es => simp [hr] at h
  -- The pops took nothing out, so all they did was drop stale queue entries.
  have hlast : (trim s.capacity (pushed p s) (set s.latest p s.next)).latest =
      set s.latest p s.next :=
    trim_stale_removes_nothing s.capacity (pushed p s) (set s.latest p s.next) htrim
  funext x
  rw [insert, if_pos hnone]
  simp only [insertNew]
  show (compact s.capacity (trimmed p s)).latest x = set s.latest p s.next x
  rw [compact_latest]
  show (trimmed p s).latest x = set s.latest p s.next x
  simp only [trimmed, popped]
  rw [hlast]

-- The peer a write reports as evicted is the oldest peer still in the table.
theorem insert_evicted_is_oldest_live (p : Nat) (s : Fifo) (q : Nat)
    (hnone : s.latest p = none) (hfresh : Fresh s)
    (hnd : s.order.Nodup) (hlive : liveCount s.latest s.order ≤ s.capacity)
    (h : (insert p s).evicted = some q) :
    ∃ n, (liveEntries (set s.latest p s.next) (pushed p s)).head? = some (⟨q, n⟩ : Entry) := by
  -- After the push the table names one peer too many, so exactly one live
  -- entry leaves, and it is the oldest live one.
  have hcount := liveCount_set_pushed s p hnone hfresh
  have hnd' : (pushed p s).Nodup := by
    unfold pushed
    apply nodup_append_one
    · exact hnd
    · intro hmem
      have hlt := hfresh ⟨p, s.next⟩ hmem
      simp only at hlt
      omega
  have hle : liveCount (set s.latest p s.next) (pushed p s) ≤ s.capacity + 1 := by omega
  have hle1 : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed.length ≤ 1 :=
    trim_removed_le_one s.capacity (pushed p s) (set s.latest p s.next)
  rw [insert, if_pos hnone] at h
  simp only [insertNew] at h
  have hne : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed ≠ [] := by
    intro hemp
    have : (popped p s).removed = [] := by
      simp only [popped, hemp]
    rw [this] at h
    simp at h
  have hhead := trim_removed_head s.capacity (pushed p s) (set s.latest p s.next) hnd' hne
  cases hr : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed with
  | nil => exact absurd hr hne
  | cons e es =>
    have hes : es = [] := by
      have hlen := hle1
      rw [hr] at hlen
      simp only [List.length_cons] at hlen
      exact List.eq_nil_of_length_eq_zero (by omega)
    subst hes
    simp only [popped, hr, List.head?_cons] at h
    have hq : e.peer = q := by
      simpa using h
    -- The removed entry is the head of the live entries, and its peer is `q`.
    refine ⟨e.number, ?_⟩
    have hheadq : (trim s.capacity (pushed p s) (set s.latest p s.next)).removed.head? = some e := by
      rw [hr]
      rfl
    rw [← hhead, hheadq]
    cases e with
    | mk peer num => simp_all

-- The pushed queue has no repeats and no entry with the new number, given a
-- sound table.
theorem pushed_nodup (p : Nat) (s : Fifo) (hs : Sound s) : (pushed p s).Nodup := by
  -- The new entry's number was never handed out before.
  unfold pushed
  apply nodup_append_one
  · exact hs.unique
  · intro hmem
    have hlt := hs.fresh ⟨p, s.next⟩ hmem
    simp only at hlt
    omega

-- After the push the table is at most one peer over its capacity.
theorem pushed_liveCount_le (p : Nat) (s : Fifo) (hnone : s.latest p = none) (hfresh : Fresh s)
    (hlive : liveCount s.latest s.order ≤ s.capacity) :
    liveCount (set s.latest p s.next) (pushed p s) ≤ s.capacity + 1 := by
  -- The push adds exactly one peer.
  rw [liveCount_set_pushed s p hnone hfresh]
  omega

-- Promise: after a write the table never names more peers than the capacity.
theorem live_bounded (p : Nat) (s : Fifo) (hs : Sound s) :
    liveCount (insert p s).fifo.latest (insert p s).fifo.order ≤ (insert p s).fifo.capacity := by
  -- A write either changes nothing, or takes out the one peer over the limit.
  unfold insert
  split
  · rename_i hnone
    have hle := pushed_liveCount_le p s hnone hs.fresh hs.liveLe
    have htrim : liveCount (trimmed p s).latest (trimmed p s).order ≤ s.capacity := by
      simpa [trimmed] using
        trim_liveCount_le s.capacity (pushed p s) (set s.latest p s.next)
          (pushed_nodup p s hs) hle
    simp only [insertNew]
    show liveCount (compact s.capacity (trimmed p s)).latest
        (compact s.capacity (trimmed p s)).order ≤ (compact s.capacity (trimmed p s)).capacity
    rw [compact_liveCount, compact_capacity]
    exact htrim
  · -- A peer already in the table: nothing changes.
    exact hs.liveLe

-- Promise: after a write the queue never holds more than two entries per place.
theorem queue_bounded (p : Nat) (s : Fifo) (hs : Sound s) :
    (insert p s).fifo.order.length ≤ 2 * (insert p s).fifo.capacity := by
  -- The push adds one entry, the pops only shorten, and the sweep leaves at
  -- most one live entry per place.
  unfold insert
  split
  · rename_i hnone
    have hle := pushed_liveCount_le p s hnone hs.fresh hs.liveLe
    have htrim : liveCount (trimmed p s).latest (trimmed p s).order ≤ s.capacity := by
      simpa [trimmed] using
        trim_liveCount_le s.capacity (pushed p s) (set s.latest p s.next)
          (pushed_nodup p s hs) hle
    have hshort : (trimmed p s).order.length ≤ (pushed p s).length := by
      simpa [trimmed] using trim_length_le s.capacity (pushed p s) (set s.latest p s.next)
    have hcap : (pushed p s).length = s.order.length + 1 := by simp [pushed]
    have hlong : (trimmed p s).order.length ≤ 2 * s.capacity + 1 := by
      have hq := hs.queueLe
      omega
    simp only [insertNew]
    show (compact s.capacity (trimmed p s)).order.length ≤
      2 * (compact s.capacity (trimmed p s)).capacity
    rw [compact_capacity]
    exact compact_order_le s.capacity (trimmed p s) htrim
  · -- A peer already in the table: nothing changes.
    exact hs.queueLe

-- Promise: after a write the table stays small in both ways at once.
theorem fifo_bounded (p : Nat) (s : Fifo) (hs : Sound s) :
    liveCount (insert p s).fifo.latest (insert p s).fifo.order ≤ (insert p s).fifo.capacity ∧
    (insert p s).fifo.order.length ≤ 2 * (insert p s).fifo.capacity :=
  -- The two bounds above.
  ⟨live_bounded p s hs, queue_bounded p s hs⟩

-- Promise: a drop leaves the table inside its capacity bounds.
theorem remove_bounded (p : Nat) (s : Fifo) (hs : Sound s) :
    liveCount (remove p s).latest (remove p s).order ≤ (remove p s).capacity ∧
    (remove p s).order.length ≤ 2 * (remove p s).capacity := by
  -- Only the peer's own entry leaves the table; the queue is untouched.
  constructor
  · show liveCount (unset s.latest p) s.order ≤ s.capacity
    exact Nat.le_trans (liveCount_unset_le s.latest s.order p) hs.liveLe
  · exact hs.queueLe

-- Promise: dropping a peer keeps every other table entry inside the queue.
theorem remove_in (p : Nat) (s : Fifo) (H : LatestInOrder s.latest s.order) :
    LatestInOrder (remove p s).latest (remove p s).order := by
  intro x n hx
  -- Only the dropped peer loses its entry; every other entry was queued already.
  simp only [remove] at hx ⊢
  unfold unset at hx
  split at hx
  · simp at hx
  · exact H x n hx

-- Promise: a write keeps every table entry inside the queue.
theorem insert_in (p : Nat) (s : Fifo) (H : LatestInOrder s.latest s.order) :
    LatestInOrder (insert p s).fifo.latest (insert p s).fifo.order := by
  -- Queue the new entry, pop with the table kept inside the queue, then sweep.
  unfold insert
  split
  · simp only [insertNew]
    exact compact_in s.capacity _ (trim_in s.capacity _ _ (set_in s.latest s.order p s.next H))
  · exact H

-- Everything the pops keep was queued before.
theorem trim_order_mem (cap : Nat) (q : List Entry) (l : Latest) (x : Entry)
    (h : x ∈ (trim cap q l).order) : x ∈ q := by
  -- Pops only shorten the queue from the front.
  induction q generalizing l with
  | nil => simp [trim] at h
  | cons e es ih =>
    simp only [trim] at h
    split at h
    · split at h
      · exact List.mem_cons_of_mem e h
      · exact List.mem_cons_of_mem e (ih l h)
    · exact h

-- Everything the sweep keeps was queued before.
theorem compact_order_mem (cap : Nat) (s : Fifo) (x : Entry)
    (h : x ∈ (compact cap s).order) : x ∈ s.order := by
  -- The sweep only drops entries.
  unfold compact at h
  split at h
  · exact (mem_liveEntries s.latest s.order x).mp h |>.1
  · exact h

-- A write leaves the capacity as it was.
theorem insert_capacity (p : Nat) (s : Fifo) : (insert p s).fifo.capacity = s.capacity := by
  -- A write never changes the capacity.
  unfold insert
  split
  · simp only [insertNew, compact_capacity, trimmed]
  · rfl

-- A write of a new peer spends one number.
theorem insertNew_next (p : Nat) (s : Fifo) : (insertNew p s).fifo.next = s.next + 1 := by
  -- The new entry's number is the one being handed out.
  have : (trimmed p s).next = s.next + 1 := rfl
  rw [insertNew]
  simp only [compact, this]
  split <;> rfl

-- A write keeps the numbers fresh: the new entry gets the number being spent,
-- and every kept entry is below it.
theorem insert_fresh (p : Nat) (s : Fifo) (h : Fresh s) : Fresh (insert p s).fifo := by
  intro x hx
  by_cases hnone : s.latest p = none
  · -- A new peer: the queue only keeps older entries plus the new one.
    have hmem := compact_order_mem s.capacity (trimmed p s) x (by simpa [insert, hnone] using hx)
    have htrim : x ∈ pushed p s := by
      apply trim_order_mem s.capacity (pushed p s) (set s.latest p s.next) x
      simpa [trimmed] using hmem
    rw [insert, if_pos hnone, insertNew_next]
    simp only [pushed, List.mem_append, List.mem_singleton] at htrim
    rcases htrim with hin | heq
    · have := h x hin
      omega
    · subst heq
      simp
  · -- A peer already in the table: nothing changes.
    cases hh : s.latest p with
    | none => exact absurd hh hnone
    | some n =>
      simp [insert, hh] at hx ⊢
      exact h x hx

-- Everything the pops keep is a part of the queue, in order.
theorem trim_order_sublist (cap : Nat) (q : List Entry) (l : Latest) :
    (trim cap q l).order.Sublist q := by
  -- Pops only drop entries from the front.
  induction q generalizing l with
  | nil => simp [trim]
  | cons e es ih =>
    simp only [trim]
    split
    · split
      · -- A live head: the rest of the queue is kept whole.
        exact List.Sublist.cons e (List.Sublist.refl es)
      · exact List.Sublist.cons e (ih l)
    · exact List.Sublist.refl _

-- Everything the sweep keeps is a part of the queue, in order.
theorem compact_order_sublist (cap : Nat) (s : Fifo) :
    (compact cap s).order.Sublist s.order := by
  -- The sweep only drops entries.
  unfold compact
  split
  · show (liveEntries s.latest s.order).Sublist s.order
    exact List.filter_sublist s.order
  · exact List.Sublist.refl _

-- A write keeps the queue free of repeats: the new entry carries a number no
-- queued entry has, and pops and the sweep only drop entries.
theorem insert_unique (p : Nat) (s : Fifo) (h : Unique s) (hfresh : Fresh s) :
    Unique (insert p s).fifo := by
  by_cases hnone : s.latest p = none
  · have hnd : s.order.Nodup := h
    have hnotmem : (⟨p, s.next⟩ : Entry) ∉ s.order := by
      intro hmem
      have hlt := hfresh ⟨p, s.next⟩ hmem
      simp only at hlt
      omega
    have hpushed : (pushed p s).Nodup := nodup_append_one s.order ⟨p, s.next⟩ hnd hnotmem
    have htrimmed : (trimmed p s).order.Nodup :=
      (trim_order_sublist s.capacity (pushed p s) (set s.latest p s.next)).nodup hpushed
    show Unique (insert p s).fifo
    simp only [insert, if_pos hnone, insertNew, Unique]
    exact (compact_order_sublist s.capacity (trimmed p s)).nodup htrimmed
  · -- A peer already in the table: nothing changes.
    cases hh : s.latest p with
    | none => exact absurd hh hnone
    | some n => simpa [Unique, insert, hh] using h

-- A drop leaves the queue alone, so it keeps it free of repeats.
theorem remove_unique (p : Nat) (s : Fifo) (h : Unique s) : Unique (remove p s) := by
  -- Only the table changes.
  simpa [Unique, remove] using h

-- A drop leaves the numbers fresh: the queue and the counter are unchanged.
theorem remove_fresh (p : Nat) (s : Fifo) (h : Fresh s) : Fresh (remove p s) := by
  -- Only the table changes.
  simpa [Fresh, remove] using h

-- Promise: a write and a drop both keep the table inside the queue.
theorem latest_in_order (p : Nat) (s : Fifo) (H : LatestInOrder s.latest s.order) :
    LatestInOrder (insert p s).fifo.latest (insert p s).fifo.order ∧
    LatestInOrder (remove p s).latest (remove p s).order :=
  -- Writes and drops each keep it.
  ⟨insert_in p s H, remove_in p s H⟩

-- Promise: a write leaves the table sound: still small, still fresh, still
-- without repeats, and its capacity unchanged.
theorem sound_insert (p : Nat) (s : Fifo) (hs : Sound s) : Sound (insert p s).fifo where
  -- A write never changes the capacity.
  positive := by rw [insert_capacity]; exact hs.positive
  -- The pops and the sweep leave the table small.
  liveLe := live_bounded p s hs
  -- The pops and the sweep leave the queue short.
  queueLe := queue_bounded p s hs
  -- The new entry takes the number being spent; older numbers stay below it.
  fresh := insert_fresh p s hs.fresh
  -- The new entry's number is in no queued entry, so no entry repeats.
  unique := insert_unique p s hs.unique hs.fresh

-- Promise: a drop leaves the table sound.
theorem sound_remove (p : Nat) (s : Fifo) (hs : Sound s) : Sound (remove p s) where
  -- A drop never changes the capacity.
  positive := hs.positive
  -- A drop only loses a peer.
  liveLe := (remove_bounded p s hs).1
  -- A drop leaves the queue alone.
  queueLe := (remove_bounded p s hs).2
  -- A drop leaves the counter and the queue alone.
  fresh := remove_fresh p s hs.fresh
  -- A drop leaves the queue alone.
  unique := remove_unique p s hs.unique

/-! ## The capacity-2 cases this table must get right -/

-- An empty table of capacity 2.
def empty2 : Fifo :=
  -- No peer, no queue entry, the first number is 0.
  ⟨fun _ => none, [], 0, 2, 0⟩

-- Peer 0 (A) and peer 1 (B) written down in a table of capacity 2.
def ab : Fifo :=
  -- Write A, then B.
  (insert 1 (insert 0 empty2).fifo).fifo

-- The same table after dropping B and writing C (peer 2).
def abcb : Inserted :=
  -- Drop B, then write C.
  insert 2 (remove 1 ab)

-- Promise: the reported bug does not happen. With capacity 2, after writing A,
-- writing B, dropping B and writing C, the table held two peers (A and C),
-- which is the capacity, so nothing was evicted, A is still there, and no
-- eviction was ever counted.
theorem evicts_nothing_when_at_capacity :
    abcb.evicted = none ∧ contains abcb.fifo 0 = true ∧ contains abcb.fifo 2 = true ∧
    abcb.fifo.evicted = 0 := by
  -- Both sides compute.
  decide

-- With capacity 2, writing A, B, dropping A, then writing C and D: the queue's
-- stale A entry is popped without an eviction, and only then B, the oldest
-- live peer, leaves. B is reported, and C and D stay.
def abcd : Inserted :=
  -- Drop A, write C, write D.
  let s := (insert 2 (insert 1 (remove 0 ab)).fifo).fifo
  insert 3 s

-- Promise: a stale entry never evicts a live peer. The oldest live peer (B)
-- is the one reported and removed, while C and D stay in the table, and the
-- stale A entry cost nothing.
theorem evicts_oldest_live_after_stale :
    abcd.evicted = some 1 ∧ contains abcd.fifo 0 = false ∧
    contains abcd.fifo 1 = false ∧ contains abcd.fifo 2 = true ∧
    contains abcd.fifo 3 = true ∧ abcd.fifo.evicted = 1 := by
  -- Both sides compute.
  decide

-- Promise: popping by peer alone drops a peer written down again after a drop,
-- and the number-checking pop keeps it.
-- Peer 1 was dropped (old entry number 0) and written down again (number 1).
theorem forget_by_peer_drops_live :
    popByPeer (fun p => if p = 1 then some 1 else none) ⟨1, 0⟩ 1 = none ∧
    popEntry (fun p => if p = 1 then some 1 else none) ⟨1, 0⟩ 1 = some 1 := by
  -- Both sides compute: the second pop sees the entry as stale.
  decide

end DisconnectGate
