/-!
# PurgedRegister

The story: beside each document a node keeps one register per field, holding
the value of the newest write it merged and that write's priority. The next
merge of the field is decided against the register: the higher priority wins.
A register lives under the key `/data/<version>/<document>/<field>`.

Purging a document deletes everything the node stores for it. A peer may then
offer the document again, perhaps with only its first write.

What must never happen: a register survives the purge and beats the history
offered next, so the document comes back with a value from before the purge.
Nor may the purge delete a register of another document.

Rust owners: crates/engine/storage/src/keys/crdt.rs
`CRDTValueKey::document_prefix` and `CRDTValueKey::version_prefix`;
crates/database/db/src/collection/ops/mod.rs `delete_registers`, called by
purge.rs `DB::purge_rows` and truncate/all.rs `DB::truncate_chunk_in`, whose
last step `DB::truncate_metadata_in` sweeps every version;
crates/database/db/src/merge/merge_handler/field_state.rs `Register`.
-/

namespace PurgedRegister

-- A register: the priority of the newest write and its value.
structure Reg where
  priority : Nat
  value : Nat
deriving DecidableEq

-- A field never written, or whose register was deleted, starts at priority 0.
def empty : Reg := ⟨0, 0⟩

-- Merging a write: the higher priority wins. (Ties are decided by the value in
-- the code; no write below has the priority of the register it meets.)
def merge (held incoming : Reg) : Reg :=
  if held.priority < incoming.priority then incoming else held

-- After the purge deleted the register, the write offered next is the value.
theorem resync_after_delete_takes_the_offer (incoming : Reg)
    -- Every real write has a priority of at least 1.
    (written : 0 < incoming.priority) :
    merge empty incoming = incoming := by
  simp [merge, empty, written]

-- The bug this prevents: a surviving register beats an earlier write.
theorem surviving_register_wins (held incoming : Reg)
    -- The peer offers a write older than the one the register remembers.
    (older : incoming.priority < held.priority) :
    merge held incoming = held := by
  -- The held priority is not below the incoming one.
  have notBelow : ¬ held.priority < incoming.priority := by omega
  simp [merge, notBelow]

-- A key's part after the version: the document, a slash, then the field.
-- Characters stand for bytes and `'/'` for the separator.
def key (doc field : List Char) : List Char := doc ++ '/' :: field

-- What the purge deletes for one document: every key with this beginning.
def documentPrefix (doc : List Char) : List Char := doc ++ ['/']

-- Every register of the purged document is deleted, whatever its field, its
-- priority key included, since that key only adds text at the end.
theorem own_registers_are_covered (doc field : List Char) :
    documentPrefix doc <+: key doc field :=
  -- The rest of the key after the prefix is the field.
  ⟨field, by simp [documentPrefix, key]⟩

-- No register of another document is deleted, even one whose ID begins with
-- the purged ID: a document ID holds no slash.
theorem other_documents_are_untouched :
    ∀ (doc other field : List Char), '/' ∉ doc → '/' ∉ other →
      documentPrefix doc <+: key other field → doc = other
  -- Both IDs end here, so they are equal.
  | [], [], _, _, _, _ => rfl
  -- The prefix wants a slash where the other ID has a character of its own.
  | [], c :: _, _, _, clean, covered => by
      simp [documentPrefix, key, List.cons_prefix_cons] at covered
      simp [← covered] at clean
  -- The other ID ended, so the purged ID would hold the slash.
  | c :: _, [], _, clean, _, covered => by
      simp [documentPrefix, key, List.cons_prefix_cons] at covered
      simp [covered.1] at clean
  -- The first characters agree; the same question remains for the rest.
  | c :: doc, d :: other, field, cleanDoc, cleanOther, covered => by
      simp [documentPrefix, key, List.cons_prefix_cons] at covered
      simp at cleanDoc cleanOther
      have rest := other_documents_are_untouched doc other field
        cleanDoc.2 cleanOther.2 (by simpa [documentPrefix, key] using covered.2)
      rw [covered.1, rest]

#print axioms PurgedRegister.resync_after_delete_takes_the_offer
#print axioms PurgedRegister.surviving_register_wins
#print axioms PurgedRegister.own_registers_are_covered
#print axioms PurgedRegister.other_documents_are_untouched

end PurgedRegister
