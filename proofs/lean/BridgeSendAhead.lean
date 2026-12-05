/-!
# BridgeSendAhead: a stream half's unanswered writes stay bounded

The story, in plain words. A handler writes through a send half whose pump runs
on the endpoint thread. To avoid waiting for the endpoint after every write, a
handler's write returns once queued while at most `SEND_QUEUE` ops and
`HANDLER_SEND_AHEAD` bytes are unanswered. Before queuing another op the half
reads answers until the op count has room; before returning it reads answers
until the byte count is within its limit. An opener's byte limit is zero, so
each opener write waits for its own answer.

What must never happen:
* the recorded ahead count differs from the sum of unanswered write sizes;
* a run leaves more than `SEND_QUEUE` unanswered ops;
* a run returns with more than the byte limit unanswered;
* an answer leaves the remaining queue outside either bound.

Rust anchors: `ProtocolSendStream::run`, `finish_ops`, `flush`, and `answer` in
`crates/database/pinc/src/protocol_stream.rs`. The temporal failure paths are
modeled by `proofs/tla/BridgeSendAhead.tla`; this file proves the queue
arithmetic those paths share.
-/

namespace BridgeSendAhead

/-- One send half's unanswered ops, oldest first, and their byte total. -/
structure State where
  /-- The bytes of every op whose answer has not been read, oldest first. -/
  unanswered : List Nat
  /-- The sum of `unanswered`. -/
  ahead : Nat
  /-- The tracked total is always the queue's sum. -/
  ahead_eq_sum : ahead = unanswered.sum

/-- Read answers until the next op fits within `queue` unanswered ops. -/
def settleCount (queue : Nat) : List Nat -> List Nat
  -- An empty queue already has room.
  | [] => []
  -- A queue under the limit is the result.
  | x :: xs => if (x :: xs).length < queue then x :: xs else settleCount queue xs

/-- Read answers until the unanswered bytes fit within `limit`. -/
def settleBytes (limit : Nat) : List Nat -> List Nat
  -- An empty queue is within every byte limit.
  | [] => []
  -- A queue within the limit is the result.
  | x :: xs => if (x :: xs).sum <= limit then x :: xs else settleBytes limit xs

/-- Read the oldest answer, if any, and recompute the remaining byte total. -/
def answer (s : State) : Option State :=
  -- No op waits for an answer.
  match s.unanswered with
  | [] => none
  -- The front op leaves; the rest carry a fresh total.
  | _ :: rest => some { unanswered := rest, ahead := rest.sum, ahead_eq_sum := rfl }

/-- Queue one write and leave once the byte total is within `limit`. -/
def run (s : State) (bytes queue limit : Nat) : State :=
  -- First make room for the op, then append it and read answers until the bytes fit.
  let unanswered := settleBytes limit (settleCount queue s.unanswered ++ [bytes])
  -- The new state records exactly the bytes still unanswered.
  { unanswered := unanswered, ahead := unanswered.sum, ahead_eq_sum := rfl }

/-- An answer leaves a queue no longer than the one it started with. -/
theorem settleCount_length_le (queue : Nat) (q : List Nat) : (settleCount queue q).length <= q.length := by
  -- Follow the recursion: either the queue is returned, or one entry was read.
  induction q with
  | nil => simp [settleCount]
  | cons x xs ih =>
    simp only [settleCount]
    split
    · simp
    · simp only [List.length_cons]
      omega

/-- Reading answers cannot increase the unanswered byte total. -/
theorem settleCount_sum_le (queue : Nat) (q : List Nat) : (settleCount queue q).sum <= q.sum := by
  -- Follow the recursion as for the length bound.
  induction q with
  | nil => simp [settleCount]
  | cons x xs ih =>
    simp only [settleCount]
    split
    · simp
    · simp only [List.sum_cons] at ih ⊢
      omega

/-- The count wait leaves room for one more op. -/
theorem settleCount_length_lt (queue : Nat) (hqueue : 0 < queue) (q : List Nat) :
    (settleCount queue q).length < queue := by
  -- An empty queue is below every positive limit; a nonempty one follows the recursion.
  induction q with
  | nil => simpa [settleCount] using hqueue
  | cons x xs ih =>
    simp only [settleCount]
    split
    · assumption
    · exact ih

/-- Reading answers for bytes cannot increase the queue length. -/
theorem settleBytes_length_le (limit : Nat) (q : List Nat) : (settleBytes limit q).length <= q.length := by
  -- Follow the recursion.
  induction q with
  | nil => simp [settleBytes]
  | cons x xs ih =>
    simp only [settleBytes]
    split
    · simp
    · simp only [List.length_cons]
      omega

/-- The byte wait returns within its limit. -/
theorem settleBytes_sum_le_limit (limit : Nat) (q : List Nat) : (settleBytes limit q).sum <= limit := by
  -- Follow the recursion; the stopping branch is exactly the bound.
  induction q with
  | nil => simp [settleBytes]
  | cons x xs ih =>
    simp only [settleBytes]
    split
    · assumption
    · exact ih

/-- Every answer leaves `ahead` equal to the remaining unanswered sum. -/
theorem answer_keeps_ahead (s : State) (s' : State) (h : answer s = some s') :
    s'.ahead = s'.unanswered.sum := by
  -- Unfold the answer and inspect the queue.
  unfold answer at h
  split at h
  · cases h
  · cases h
    rfl

/-- Every run leaves `ahead` equal to the remaining unanswered sum. -/
theorem run_keeps_ahead (s : State) (bytes queue limit : Nat) :
    (run s bytes queue limit).ahead = (run s bytes queue limit).unanswered.sum := by
  -- The run constructs its state from the final queue's sum.
  rfl

/-- An answer keeps a bounded op count bounded. -/
theorem answer_count_bounded (queue : Nat) (s : State) (s' : State)
    (hbound : s.unanswered.length <= queue) (h : answer s = some s') :
    s'.unanswered.length <= queue := by
  -- An answer only removes the front op.
  cases hq : s.unanswered with
  | nil => simp [answer, hq] at h
  | cons x xs =>
    simp [answer, hq] at h
    cases h
    simp only [List.length_cons]
    simp only [hq, List.length_cons] at hbound
    omega

/-- An answer keeps a bounded byte total bounded. -/
theorem answer_bytes_bounded (limit : Nat) (s : State) (s' : State)
    (hbound : s.ahead <= limit) (h : answer s = some s') : s'.ahead <= limit := by
  -- The remaining sum is at most the total before the answer.
  cases hq : s.unanswered with
  | nil => simp [answer, hq] at h
  | cons x xs =>
    simp [answer, hq] at h
    cases h
    change xs.sum <= limit
    rw [s.ahead_eq_sum, hq, List.sum_cons] at hbound
    omega

/-- A run leaves at most `SEND_QUEUE` unanswered ops. -/
theorem run_count_bounded (queue : Nat) (hqueue : 0 < queue) (s : State)
    (bytes limit : Nat) : (run s bytes queue limit).unanswered.length <= queue := by
  -- The count wait leaves room for one op; the byte wait only removes ops.
  unfold run
  have hcount := settleCount_length_lt queue hqueue s.unanswered
  have hqueued : (settleCount queue s.unanswered ++ [bytes]).length <= queue := by
    simp
    omega
  calc
    (settleBytes limit (settleCount queue s.unanswered ++ [bytes])).length
        <= (settleCount queue s.unanswered ++ [bytes]).length := settleBytes_length_le limit _
    _ <= queue := hqueued

/-- A run returns with at most its byte limit unanswered. -/
theorem run_bytes_bounded (s : State) (bytes queue limit : Nat) :
    (run s bytes queue limit).ahead <= limit := by
  -- The final state's byte total is the byte wait's result.
  unfold run
  exact settleBytes_sum_le_limit limit _

end BridgeSendAhead
