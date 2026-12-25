/-!
The story. A node announces committed writes over gossip topics in a pinc
endpoint whose topic table has a configured ceiling (`max_topics`, 1 to 4096).
Three pure rules govern this boundary:
  1. `checkMaxTopics` accepts a limit only when it is in `1..=4096`.
  2. `fanoutLimit` scales unsubscribed publish fanout joins to a quarter of
     `max_topics`, keeping at least 1 hold when `max_topics >= 2` (so waiting
     publishes like KMS still see neighbor joins) and never exceeding 64.
  3. `classifyCollectionOnly` and `classifyDual` classify single-topic and
     dual-topic publish outcomes, preserving a `TopicsFull` refusal whenever
     any attempted topic hits the ceiling, and `CoalescedError` round-trips
     `TopicsFull` without flattening it into a generic error.

What must never happen:
  - an out-of-range topic limit accepted, or an in-range one refused;
  - fanout joins exceeding 64 or exceeding `max_topics / 4` once `max_topics >= 4`;
  - a `TopicsFull` refusal lost in single-topic, dual-topic, or coalesced
    classification;
  - a genuine publish failure classified as `NoSubscribers`.

Rust anchors: `crates/database/pinc/src/config.rs` `PincEndpointConfig::check_max_topics`;
`crates/database/pinc/src/topics.rs` `fanout_limit`;
`crates/database/p2p/src/sync/broadcaster.rs` `classify_collection_only_publish`, `classify_publishes`;
`crates/database/p2p/src/sync/broadcast_coalescer.rs` `CoalescedError`.
-/
namespace BroadcastTopics

-- Pinc's maximum topic table ceiling.
def maxTopicsCeiling : Nat := 4096

-- Maximum publish fanout joins held at once.
def maxFanoutCeiling : Nat := 64

-- Accepts a configured `max_topics` value iff it falls within `1..=4096`.
def checkMaxTopics (count : Nat) : Bool :=
  decide (1 ≤ count ∧ count ≤ maxTopicsCeiling)

-- Publish fanout join budget for an endpoint with `maxTopics` slots.
def fanoutLimit (maxTopics : Nat) : Nat :=
  if maxTopics ≤ 1 then
    0
  else
    min (max (maxTopics / 4) 1) maxFanoutCeiling

-- Outcome of publishing on one transport topic.
inductive TopicOutcome where
  -- Message published to the topic.
  | ok
  -- No peer subscribed to this topic (`InsufficientPeers`).
  | noTopicPeer
  -- Endpoint topic table reached its ceiling (`TopicsFull`).
  | topicsFull
  -- Any other publish failure.
  | otherError
  deriving DecidableEq

-- Result of classifying a broadcast attempt.
inductive Classified where
  -- Every attempted topic succeeded.
  | success
  -- Only the document topic succeeded; `noPeer` says whether the collection
  -- topic failed solely because no peer subscribed.
  | partialDocOnly (noPeer : Bool)
  -- Only the collection topic succeeded; `noPeer` says whether the document
  -- topic failed solely because no peer subscribed.
  | partialColOnly (noPeer : Bool)
  -- No peer subscribed to any attempted topic.
  | noSubscribers
  -- At least one attempted topic hit pinc's topic table ceiling.
  | errTopicsFull
  -- Publish failed for another reason.
  | errTopicPublish
  deriving DecidableEq

-- Classify a collection-only publish (when `publish_document_topics = false`
-- or when `doc_id` is empty).
def classifyCollectionOnly : TopicOutcome → Classified
  | .ok => .success
  | .noTopicPeer => .noSubscribers
  | .topicsFull => .errTopicsFull
  | .otherError => .errTopicPublish

-- Classify a dual-topic publish `(docOutcome, colOutcome)`.
def classifyDual : TopicOutcome → TopicOutcome → Classified
  | .ok, .ok => .success
  | .ok, .topicsFull => .errTopicsFull
  | .ok, .noTopicPeer => .partialDocOnly true
  | .ok, .otherError => .partialDocOnly false
  | .topicsFull, .ok => .errTopicsFull
  | .noTopicPeer, .ok => .partialColOnly true
  | .otherError, .ok => .partialColOnly false
  | .noTopicPeer, .noTopicPeer => .noSubscribers
  | .topicsFull, _ => .errTopicsFull
  | _, .topicsFull => .errTopicsFull
  | _, _ => .errTopicPublish

-- Cloneable error preserved across coalesced leader and follower callers.
inductive CoalescedError where
  -- Topic table full.
  | topicsFull
  -- Any other publish error.
  | topicPublish
  deriving DecidableEq

-- Map a broadcast error kind into `CoalescedError` and back.
def toCoalesced : Classified → Option CoalescedError
  | .errTopicsFull => some .topicsFull
  | .errTopicPublish => some .topicPublish
  | _ => none

-- Map `CoalescedError` back to the coordinator's error kind.
def fromCoalesced : CoalescedError → Classified
  | .topicsFull => .errTopicsFull
  | .topicPublish => .errTopicPublish

-- Promise: `checkMaxTopics` accepts a limit if and only if it is in `1..=4096`.
theorem checkMaxTopics_iff (n : Nat) :
    checkMaxTopics n = true ↔ 1 ≤ n ∧ n ≤ maxTopicsCeiling := by
  -- Unfold the boolean decision directly to the range predicate.
  simp [checkMaxTopics]

-- Promise: zero is always refused.
theorem checkMaxTopics_zero_refused : checkMaxTopics 0 = false := by
  -- 0 < 1, so the check returns false.
  decide

-- Promise: any limit above 4096 is refused.
theorem checkMaxTopics_above_ceiling_refused (n : Nat) (h : maxTopicsCeiling < n) :
    checkMaxTopics n = false := by
  -- Unfold and discharge by arithmetic contradiction.
  simp [checkMaxTopics]
  omega

-- Promise: fanout joins never exceed the global ceiling of 64.
theorem fanoutLimit_le_ceiling (m : Nat) : fanoutLimit m ≤ maxFanoutCeiling := by
  -- Split on `m <= 1`; both branches stay below 64.
  unfold fanoutLimit
  split <;> omega

-- Promise: for `max_topics >= 4`, fanout joins stay within one quarter of the table.
theorem fanoutLimit_le_quarter (m : Nat) (h : 4 ≤ m) : fanoutLimit m ≤ m / 4 := by
  -- With `m >= 4`, `m / 4 >= 1`, so `min (max (m / 4) 1) 64 <= m / 4`.
  unfold fanoutLimit
  have hnot : ¬ (m ≤ 1) := by omega
  simp [hnot]
  omega

-- Promise: for `max_topics >= 2`, at least one fanout hold is allowed so waiting
-- publishes can still observe neighbor joins.
theorem fanoutLimit_ge_one (m : Nat) (h : 2 ≤ m) : 1 ≤ fanoutLimit m := by
  -- With `m >= 2`, both sides of `min` are at least 1.
  unfold fanoutLimit maxFanoutCeiling
  have hnot : ¬ (m ≤ 1) := by omega
  simp [hnot]
  omega

-- Promise: collection-only classification preserves `TopicsFull`.
theorem collectionOnly_preserves_topicsFull :
    classifyCollectionOnly .topicsFull = .errTopicsFull := by
  -- Direct case reduction.
  rfl

-- Promise: in dual-topic mode, `TopicsFull` on either topic always classifies
-- as `errTopicsFull` instead of being flattened into a string or `TopicPublish`.
theorem dual_preserves_topicsFull_left (c : TopicOutcome) :
    classifyDual .topicsFull c = .errTopicsFull := by
  -- Exhaust every possible collection outcome.
  cases c <;> rfl

-- Promise: `TopicsFull` on the collection topic always classifies as `errTopicsFull`.
theorem dual_preserves_topicsFull_right (d : TopicOutcome) :
    classifyDual d .topicsFull = .errTopicsFull := by
  -- Exhaust every possible document outcome.
  cases d <;> rfl

-- Promise: dual-topic mode reports `NoSubscribers` only when neither topic has a peer.
theorem dual_noSubscribers_iff (d c : TopicOutcome) :
    classifyDual d c = .noSubscribers ↔ d = .noTopicPeer ∧ c = .noTopicPeer := by
  -- Exhaust all 16 pairs of topic outcomes.
  cases d <;> cases c <;> simp [classifyDual]

-- Promise: coalescing round-trips `errTopicsFull` without losing its variant.
theorem coalesced_preserves_topicsFull :
    (toCoalesced .errTopicsFull).map fromCoalesced = some .errTopicsFull := by
  -- Direct reduction through `toCoalesced` and `fromCoalesced`.
  rfl

end BroadcastTopics
