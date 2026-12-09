/-!
# ApplicationTopicName: every application topic is encoded under `/defra-app/`

The story, in plain words. An embedder names an application topic such as
`station/up`. The node sends it on the pinc wire under a fixed prefix,
`/defra-app/`. This file proves that the prefix always appears, that the
original application name can be recovered from the wire topic, and that two
different application names never encode to the same wire topic. That no
DefraDB topic starts with the prefix is not proved here: the Rust unit test
`application_topics_are_namespaced_away_from_defradb_topics` checks it for
the document and KMS topics.

What must never happen:
* two different application names become the same wire topic (`wire_injective`);
* a wire topic loses or changes the application name (`wire_recovers_name`);
* an application wire topic is not in the application namespace (`wire_has_prefix`).

Bytes are natural numbers below 256. The Rust anchor is `wire_topic` in
`crates/surfaces/p2p-adapter/src/pinc_peer/application_topics.rs`.
-/

namespace ApplicationTopicName

-- The wire prefix `/defra-app/`, byte by byte.
def appPrefix : List Nat := [47, 100, 101, 102, 114, 97, 45, 97, 112, 112, 47]

-- Encode one application name by putting the fixed prefix before it.
def wire (name : List Nat) : List Nat := appPrefix ++ name

-- Promise: every wire topic starts with the application prefix.
theorem wire_has_prefix (name : List Nat) : ∃ rest, wire name = appPrefix ++ rest := by
  -- The rest is the application name itself.
  exact ⟨name, rfl⟩

-- Promise: dropping the application prefix from a wire topic returns the
-- original application name.
theorem wire_recovers_name (name : List Nat) : (wire name).drop appPrefix.length = name := by
  -- Dropping exactly the prefix's length leaves the appended name.
  simp [wire]

-- Promise: two equal wire topics name the same application topic.
theorem wire_injective (left right : List Nat) (h : wire left = wire right) : left = right := by
  -- Both sides have the same fixed prefix, so it cancels.
  have h' : appPrefix ++ left = appPrefix ++ right := by
    simpa [wire] using h
  exact List.append_cancel_left h'

end ApplicationTopicName
