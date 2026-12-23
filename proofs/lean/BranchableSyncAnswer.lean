/-!
The story. A node syncs a branchable collection: it asks each connected peer
for its heads of the collection. Each peer's request ends one way: the peer
answered with some heads (none included), answered with an error instead
(it refused), took the request and never answered, or the request could not
be sent. A reply only counts when it names this request and this collection;
any other reply answers nothing. Once every request has ended, the sync's
result is decided from those answers: Ok when some peer answered with its
heads, otherwise an error naming the case.

What must never happen: an Ok while no peer answered with its heads, an error
while one did, a reply to another request or collection counted as an
answer, or an error naming a case that did not happen (no peer connected
when some were, no request sent when one was, a refusal when none refused,
no reply when every peer was refused or never asked).

Models crates/surfaces/p2p-adapter/src/pinc/branchable_sync.rs (PeerAnswer,
classify, conclude, BranchableSyncError). The tally conclude counts on the
way is only reported, so the model leaves it out.
-/
namespace BranchableSyncAnswer

-- What one connected peer did with the request: `PeerAnswer`.
inductive Answer where
  | heads (count : Nat)      -- it answered with this many heads, maybe none
  | refused (reason : String) -- it answered with an error instead
  | noReply                  -- it took the request and no answer came
  | notSent                  -- the request could not be sent to it
  deriving DecidableEq, Repr

-- Whether an answer is one that makes the sync succeed: heads, however many.
def Answer.answered : Answer → Bool
  | .heads _ => true   -- heads, none included, are an answer
  | _ => false         -- a refusal, a silence or no request are not

-- Whether the request to this peer could not be sent.
def Answer.isNotSent : Answer → Bool
  | .notSent => true   -- it was never sent
  | _ => false         -- it was sent

-- Whether this peer took the request and did not answer it.
def Answer.isNoReply : Answer → Bool
  | .noReply => true   -- it stayed silent
  | _ => false         -- it answered, refused, or was never asked

-- Why a sync failed: `BranchableSyncError`.
inductive Failure where
  | noPeerConnected                            -- nobody to ask
  | noRequestSent (peers : Nat)                -- every request failed to go out
  | noPeerAnswered (noReply notSent : Nat)     -- the asked peers stayed silent
  | refused (reason : String)                  -- every answering peer refused
  deriving DecidableEq, Repr

-- The request this node sent: its message ID and its collection.
structure Request where
  messageId : String     -- the ID signing gave the request
  collectionId : String  -- the collection whose heads it asks for

-- The reply a peer sent back: `BranchableSyncReply`.
structure Reply where
  messageId : String       -- the request ID the reply says it answers
  collectionId : String    -- the collection the reply says it is for
  err : Option String      -- the error it carries instead of heads, if any
  heads : Nat              -- how many heads it carries

-- classify: a reply naming another request or collection answers nothing;
-- otherwise an error reply is a refusal and any other reply gives its heads.
def classify (req : Request) (reply : Reply) : Answer :=
  if reply.messageId ≠ req.messageId ∨ reply.collectionId ≠ req.collectionId then
    .noReply                      -- not a reply to this request
  else
    match reply.err with
    | some reason => .refused reason  -- it refused
    | none => .heads reply.heads      -- it answered with its heads

-- The reason of the first refusal among the answers, as conclude keeps it.
def firstRefusal : List Answer → Option String
  | [] => none                           -- no refusal at all
  | .refused reason :: _ => some reason  -- this one refused first
  | _ :: rest => firstRefusal rest       -- look further on

-- conclude: the sync's result once every request has ended.
def conclude (answers : List Answer) : Except Failure Unit :=
  if answers = [] then .error .noPeerConnected          -- nobody was connected
  else if answers.any Answer.answered then .ok ()       -- some peer answered
  else if answers.all Answer.isNotSent then             -- nothing went out
    .error (.noRequestSent answers.length)
  else
    match firstRefusal answers with
    | some reason => .error (.refused reason)          -- the answering peers refused
    | none =>                                          -- the rest stayed silent
      .error (.noPeerAnswered (answers.countP Answer.isNoReply)
        (answers.countP Answer.isNotSent))

-- A first refusal is one of the answers.
theorem firstRefusal_mem : ∀ (answers : List Answer) (reason : String),
    firstRefusal answers = some reason → Answer.refused reason ∈ answers
  | [], _, h => by simp [firstRefusal] at h               -- none in an empty list
  | .refused r :: _, reason, h => by                     -- found it here
      simp [firstRefusal] at h
      simp [h]
  | .heads _ :: rest, reason, h => by                    -- found it further on
      simp [firstRefusal] at h
      exact List.mem_cons_of_mem _ (firstRefusal_mem rest reason h)
  | .noReply :: rest, reason, h => by                    -- found it further on
      simp [firstRefusal] at h
      exact List.mem_cons_of_mem _ (firstRefusal_mem rest reason h)
  | .notSent :: rest, reason, h => by                    -- found it further on
      simp [firstRefusal] at h
      exact List.mem_cons_of_mem _ (firstRefusal_mem rest reason h)

-- With no first refusal, no answer is a refusal.
theorem firstRefusal_none : ∀ (answers : List Answer),
    firstRefusal answers = none → ∀ reason, Answer.refused reason ∉ answers
  | [], _, _ => by simp                                  -- an empty list holds none
  | .refused r :: _, h, _ => by simp [firstRefusal] at h  -- a refusal would be first
  | .heads _ :: rest, h, reason => by                    -- not this one, nor later
      simp [firstRefusal] at h
      simpa using firstRefusal_none rest h reason
  | .noReply :: rest, h, reason => by                    -- not this one, nor later
      simp [firstRefusal] at h
      simpa using firstRefusal_none rest h reason
  | .notSent :: rest, h, reason => by                    -- not this one, nor later
      simp [firstRefusal] at h
      simpa using firstRefusal_none rest h reason

-- Some answer meets `p` when one in the list does.
theorem any_of_mem : ∀ (l : List Answer) (p : Answer → Bool) (a : Answer),
    a ∈ l → p a = true → l.any p = true
  | [], _, _, ha, _ => by cases ha                       -- an empty list holds nothing
  | b :: rest, p, a, ha, hp => by
      rw [List.any_cons]                                 -- the head, or the rest
      cases ha with
      | head => rw [hp, Bool.true_or]                    -- it is the head
      | tail _ ha' => rw [any_of_mem rest p a ha' hp, Bool.or_true]  -- it is further on

-- When no answer meets `p`, none of them does, one by one.
theorem forall_of_any_false : ∀ (l : List Answer) (p : Answer → Bool),
    l.any p = false → ∀ a ∈ l, p a = false
  | [], _, _, _, ha => by cases ha                       -- an empty list holds nothing
  | b :: rest, p, h, a, ha => by
      rw [List.any_cons] at h                            -- the head, or the rest
      cases hb : p b with
      | true => rw [hb, Bool.true_or] at h; cases h      -- the head met it: impossible
      | false =>
        rw [hb, Bool.false_or] at h                      -- so the rest meets it nowhere
        cases ha with
        | head => exact hb                               -- the head does not
        | tail _ ha' => exact forall_of_any_false rest p h a ha'  -- nor any later one

-- When not every answer meets `p`, some answer does not.
theorem exists_of_all_false : ∀ (l : List Answer) (p : Answer → Bool),
    l.all p = false → ∃ a ∈ l, p a = false
  | [], _, h => by cases h                               -- an empty list meets anything
  | b :: rest, p, h => by
      rw [List.all_cons] at h                            -- the head, and the rest
      cases hb : p b with
      | false => exact ⟨b, List.Mem.head _, hb⟩          -- the head does not
      | true =>
        rw [hb, Bool.true_and] at h                      -- the rest does not, somewhere
        obtain ⟨a, ha, hpa⟩ := exists_of_all_false rest p h
        exact ⟨a, List.Mem.tail _ ha, hpa⟩

-- The sync is Ok exactly when some peer answered with its heads.
theorem ok_iff_answered (answers : List Answer) :
    conclude answers = .ok () ↔ answers.any Answer.answered = true := by
  by_cases hEmpty : answers = []
  · subst hEmpty; simp [conclude]                      -- nobody connected: never Ok
  · cases hAny : answers.any Answer.answered with
    | true => simp [conclude, hEmpty, hAny]            -- an answer: Ok
    | false =>                                         -- no answer: always an error
      cases hAll : answers.all Answer.isNotSent with
      | true => simp [conclude, hEmpty, hAny, hAll]    -- nothing sent: an error
      | false =>
        cases hf : firstRefusal answers with           -- refused or silent: an error
        | none => simp [conclude, hEmpty, hAny, hAll, hf]
        | some _ => simp [conclude, hEmpty, hAny, hAll, hf]

-- "No peer connected" is told exactly when no peer was connected.
theorem noPeerConnected_iff (answers : List Answer) :
    conclude answers = .error .noPeerConnected ↔ answers = [] := by
  unfold conclude
  by_cases hEmpty : answers = []
  · simp [hEmpty]                                      -- nobody: that error
  · simp only [hEmpty, if_false]                       -- somebody: another result
    split
    · simp
    · split
      · simp
      · split <;> simp

-- "No request sent" is told only when peers were connected and none was sent.
theorem noRequestSent_means_none_sent (answers : List Answer) (peers : Nat) :
    conclude answers = .error (.noRequestSent peers) →
      answers ≠ [] ∧ answers.all Answer.isNotSent = true ∧ peers = answers.length := by
  intro h
  by_cases hEmpty : answers = []
  · subst hEmpty; simp [conclude] at h                 -- nobody: another error
  · cases hAny : answers.any Answer.answered with
    | true => simp [conclude, hEmpty, hAny] at h       -- an answer: Ok instead
    | false =>
      cases hAll : answers.all Answer.isNotSent with
      | true =>                                        -- nothing sent: this error
        simp [conclude, hEmpty, hAny, hAll] at h
        exact ⟨hEmpty, rfl, h.symm⟩
      | false =>                                       -- something sent: another one
        cases hf : firstRefusal answers with
        | none => simp [conclude, hEmpty, hAny, hAll, hf] at h
        | some _ => simp [conclude, hEmpty, hAny, hAll, hf] at h

-- A refusal is told only when some peer refused and none answered with heads.
theorem refused_means_a_refusal (answers : List Answer) (reason : String) :
    conclude answers = .error (.refused reason) →
      Answer.refused reason ∈ answers ∧ answers.any Answer.answered = false := by
  intro h
  by_cases hEmpty : answers = []
  · subst hEmpty; simp [conclude] at h                 -- nobody: another error
  · cases hAny : answers.any Answer.answered with
    | true => simp [conclude, hEmpty, hAny] at h       -- an answer: Ok instead
    | false =>
      cases hAll : answers.all Answer.isNotSent with
      | true => simp [conclude, hEmpty, hAny, hAll] at h  -- nothing sent: another error
      | false =>
        cases hf : firstRefusal answers with
        | none => simp [conclude, hEmpty, hAny, hAll, hf] at h  -- silent: another error
        | some first =>                                -- the first refusal is told
          simp [conclude, hEmpty, hAny, hAll, hf] at h
          rw [← h]
          exact ⟨firstRefusal_mem answers first hf, rfl⟩

-- An answer that is none of heads, a refusal, or "not sent" is a silence.
theorem silent_of_not_others (a : Answer)
    (hAns : a.answered = false) (hSent : a.isNotSent = false)
    (hRef : ∀ reason, a ≠ .refused reason) : a.isNoReply = true := by
  cases a with
  | heads _ => simp [Answer.answered] at hAns          -- heads are an answer
  | refused r => exact absurd rfl (hRef r)             -- a refusal is excluded
  | noReply => rfl                                     -- a silence, as promised
  | notSent => simp [Answer.isNotSent] at hSent        -- "not sent" is excluded

-- "No peer answered" is told only when some peer took the request and stayed
-- silent, and none answered with heads.
theorem noPeerAnswered_means_a_silent_peer (answers : List Answer) (silent unsent : Nat) :
    conclude answers = .error (.noPeerAnswered silent unsent) →
      answers.any Answer.isNoReply = true ∧ answers.any Answer.answered = false := by
  intro h
  by_cases hEmpty : answers = []
  · subst hEmpty; simp [conclude] at h                 -- nobody: another error
  · cases hAny : answers.any Answer.answered with
    | true => simp [conclude, hEmpty, hAny] at h       -- an answer: Ok instead
    | false =>
      cases hAll : answers.all Answer.isNotSent with
      | true => simp [conclude, hEmpty, hAny, hAll] at h  -- nothing sent: another error
      | false =>
        cases hf : firstRefusal answers with
        | some _ => simp [conclude, hEmpty, hAny, hAll, hf] at h  -- a refusal instead
        | none =>                                      -- no refusal, no heads, one sent
          refine ⟨?_, rfl⟩
          -- the answer that was sent is neither heads nor a refusal: a silence
          obtain ⟨a, hMem, hSent⟩ := exists_of_all_false answers Answer.isNotSent hAll
          have hAns := forall_of_any_false answers Answer.answered hAny a hMem
          have hRef : ∀ reason, a ≠ .refused reason := by
            intro reason hEq
            exact firstRefusal_none answers hf reason (hEq ▸ hMem)
          exact any_of_mem answers Answer.isNoReply a hMem
            (silent_of_not_others a hAns hSent hRef)

-- A reply that names another request or another collection answers nothing.
theorem unrelated_reply_answers_nothing (req : Request) (reply : Reply)
    (h : reply.messageId ≠ req.messageId ∨ reply.collectionId ≠ req.collectionId) :
    classify req reply = .noReply := by
  simp [classify, h]

-- An error reply is never an answer, so it cannot make the sync Ok.
theorem refusal_is_not_an_answer (req : Request) (reply : Reply) (reason : String)
    (h : reply.err = some reason) : (classify req reply).answered = false := by
  unfold classify
  split
  · rfl                                              -- unrelated: no answer
  · simp [h, Answer.answered]                        -- a refusal: no answer

-- A sync whose every reply is for another request or collection fails.
theorem unrelated_replies_fail (req : Request) (replies : List Reply)
    (h : ∀ reply ∈ replies,
      reply.messageId ≠ req.messageId ∨ reply.collectionId ≠ req.collectionId) :
    conclude (replies.map (classify req)) ≠ .ok () := by
  intro hOk
  have hAns := (ok_iff_answered _).mp hOk              -- Ok would need an answer
  obtain ⟨answer, hMem, hAnswered⟩ := List.any_eq_true.mp hAns  -- take that answer
  obtain ⟨reply, hReply, hEq⟩ := List.mem_map.mp hMem  -- it came from some reply
  rw [← hEq, unrelated_reply_answers_nothing req reply (h reply hReply)] at hAnswered
  cases hAnswered                                      -- a silence answers nothing

end BranchableSyncAnswer
