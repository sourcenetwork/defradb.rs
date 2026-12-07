---------------------- MODULE VeraObjectVisibility ----------------------
\* The story. A provider answers whether a document is live, archived,
\* absent under a live policy, or absent because its policy retired. Absent
\* means two different things: a document that was added without an identity
\* and has no owner, or a document whose creator's registration has not
\* reached the provider yet. The provider cannot tell them apart, so the
\* document's first block does: a node in Vera mode signs every block it
\* writes, and the first block of a document added without an identity
\* states, under that signature, that the document has no owner. A node that
\* stores such a block records the statement.
\*
\* A document with the statement is public and stays so: a registration
\* somebody later makes under its id gives it no owner. A document without
\* it that the provider holds no registration for waits: nobody reads it and
\* no merge takes it until its registration lands, and no collection stands
\* in for the owner it will have. A replicated block of a collection under a
\* policy that carries no signature comes from a writer outside Vera mode
\* and is refused for good.
\*
\* One rule decides who governs a change, for the gate that admits a
\* document and for the write check on its updates alike: the document's own
\* live registration when it has one; else, for a document with no owner in
\* a branchable collection whose own registration is live, the collection's;
\* else nobody, and the document with no owner is open to every signed
\* change. An update needs its signer's grant on whichever registration
\* governs it. Archived objects and retired policies pass no gate.
\*
\* Rust: crates/foundation/defra-core/src/block.rs Block::no_owner and
\* Block::states_no_owner; crates/engine/acp/src/unowned.rs UnownedDocuments;
\* crates/engine/acp/src/external.rs ExternalDocumentAcp::stated and
\* document_registration; crates/engine/vera/src/provider.rs
\* ObjectRegistration and VeraProvider::query_object_registration;
\* crates/engine/vera/src/dac.rs VeraDocumentACP::document_registration;
\* crates/engine/acp/src/dac.rs DocumentRegistration;
\* crates/engine/acp/src/read_access.rs DirectChecker::object_access;
\* crates/engine/query/src/txn/context.rs
\* document_registration_with_projection and
\* document_registration_with_prepared_inputs;
\* crates/database/db/src/merge/unsigned.rs refuses_unsigned;
\* crates/database/db/src/merge/merge_handler/composite.rs
\* prepare_composite_merge;
\* crates/database/db/src/merge/acp_merge_handler.rs governed_by, governor,
\* on_protected_update, on_protected_composite and on_encrypted_link.
EXTENDS Naturals

\* ProviderPublic says whether the provider tells a never-registered object
\*   from a closed one, so that one with no owner can be public.
\* Bug plants one bug in a RED config, or is "none".
CONSTANTS ProviderPublic, Bug

\* The provider states the code distinguishes.
Registrations == {"live", "archived", "absent", "retired"}

\* registration: the provider's state for the object, or "none" before one.
\* noOwner: whether the node holds the record that the document's signed
\*   first block states it has no owner.
\* signed: whether the replicated block carries a signature.
\* grantedDoc: whether the block's signer holds the write grant on the
\*   document's own registration.
\* grantedCol: whether the block's signer holds the write grant on the
\*   collection's registration.
\* collectionLive: whether the document sits in a branchable collection whose
\*   own registration is live.
\* readAdmitted: whether the document is public to a read.
\* refused: whether the block was refused for good for carrying no signature.
\* mergeAdmitted: whether the gate that admits the document lets it through.
\* updateAdmitted: whether an update's write check lets it through.
\* decided: whether a provider answer has been classified.
VARIABLES registration, noOwner, signed, grantedDoc, grantedCol,
          collectionLive, readAdmitted, refused, mergeAdmitted,
          updateAdmitted, decided

\* Every variable, for the specification's stuttering steps.
vars == <<registration, noOwner, signed, grantedDoc, grantedCol,
          collectionLive, readAdmitted, refused, mergeAdmitted,
          updateAdmitted, decided>>

\* The states an archive or a retired policy leaves: closed for good.
Closed(state) == state \in {"archived", "retired"}

\* Whether the document has no owner: its first block says so and nothing
\* closed it. A live registration under its id changes nothing, since a
\* document with no owner is never given one. The planted bug lets that
\* registration claim the document.
Unowned(state, stated) ==
  /\ stated
  /\ ProviderPublic
  /\ ~Closed(state)
  /\ ~(Bug = "claimed" /\ state = "live")

\* Whether the document waits for its creator's registration: the provider
\* holds none, and nothing says the document has no owner.
Awaited(state, stated) == state = "absent" /\ ~Unowned(state, stated)

\* Who governs a change to the document. The planted bug lets the
\* collection's registration stand in for a document that waits for its own.
Governor(state, stated, colLive) ==
  IF Closed(state) THEN "closed"
  ELSE IF Unowned(state, stated) THEN (IF colLive THEN "collection" ELSE "nobody")
  ELSE IF state = "live" THEN "document"
  ELSE IF Bug = "collectionforawaited" /\ colLive THEN "collection"
  ELSE "awaited"

\* The read gate: a document is public to a read only when it has no owner.
\* A planted bug may expose archived or retired state, hide a document with
\* no owner, or take one that waits for its registration as public.
ReadAllowed(state, stated) ==
  IF Bug = "archivedpublic" /\ state = "archived" THEN TRUE
  ELSE IF Bug = "retiredpublic" /\ state = "retired" THEN TRUE
  ELSE IF Bug = "absentprivate" THEN FALSE
  ELSE IF Bug = "absentpublic" /\ state = "absent" THEN TRUE
  ELSE Unowned(state, stated)

\* The refusal of an unsigned block. The planted bug lets it go on to the
\* gates.
Refused(isSigned) == ~isSigned /\ Bug # "unsignedadmitted"

\* What the planted bugs wrongly take as public at a merge or write gate: a
\* never-registered document whatever its first block says, or one whose
\* block is unsigned.
WronglyPublic(state, isSigned) ==
  \/ (Bug = "absentpublic" /\ state = "absent")
  \/ (Bug = "unsignedadmitted" /\ ~isSigned /\ state = "absent")

\* The gate that admits a document, reached only by a block that was not
\* refused: it lets through whatever somebody, or nobody, governs, and holds
\* what waits or is closed. A planted bug may refuse a live registration, or
\* expose archived, retired or never-registered state.
MergeAllowed(state, stated, isSigned, colLive) ==
  IF Refused(isSigned) THEN FALSE
  ELSE IF Bug = "liveprivate" /\ state = "live" THEN FALSE
  ELSE IF Bug = "archivedpublic" /\ state = "archived" THEN TRUE
  ELSE IF Bug = "retiredpublic" /\ state = "retired" THEN TRUE
  ELSE \/ Governor(state, stated, colLive) \in {"document", "collection", "nobody"}
       \/ WronglyPublic(state, isSigned)

\* The update write check, reached only by a block that was not refused. It
\* follows the same governor: the signer needs the grant on the document's
\* own registration, or on the collection's when that governs; a document
\* nobody governs takes every signed change; one that waits or is closed
\* takes none. The planted bugs take the collection's registration without
\* asking for the signer's grant on it, or let through an update to a
\* document that waits.
UpdateAllowed(state, stated, isSigned, onDoc, onCol, colLive) ==
  IF Refused(isSigned) THEN FALSE
  ELSE IF WronglyPublic(state, isSigned) THEN TRUE
  ELSE LET governor == Governor(state, stated, colLive) IN
       \/ (governor = "document" /\ onDoc)
       \/ (governor = "collection" /\ (onCol \/ Bug = "updatefallback"))
       \/ governor = "nobody"
       \/ (governor = "awaited" /\ Bug = "updateungoverned")

\* No object has been classified yet.
Init ==
  /\ registration = "none"
  /\ noOwner = FALSE
  /\ signed = FALSE
  /\ grantedDoc = FALSE
  /\ grantedCol = FALSE
  /\ collectionLive = FALSE
  /\ readAdmitted = FALSE
  /\ refused = FALSE
  /\ mergeAdmitted = FALSE
  /\ updateAdmitted = FALSE
  /\ decided = FALSE

\* Classify one provider answer, for a document whose first block states it
\* has no owner or not, and a block that is signed or not, whose signer
\* holds each grant or not. Only a signed block has a signer.
Decide(state, stated, isSigned, onDoc, onCol, colLive) ==
  /\ registration' = state
  /\ noOwner' = stated
  /\ signed' = isSigned
  /\ grantedDoc' = (isSigned /\ onDoc)
  /\ grantedCol' = (isSigned /\ onCol)
  /\ collectionLive' = colLive
  /\ readAdmitted' = ReadAllowed(state, stated)
  /\ refused' = Refused(isSigned)
  /\ mergeAdmitted' = MergeAllowed(state, stated, isSigned, colLive)
  /\ updateAdmitted' = UpdateAllowed(state, stated, isSigned, isSigned /\ onDoc,
                                     isSigned /\ onCol, colLive)
  /\ decided' = TRUE

\* Any provider answer, first block, block and signer may be the one
\* classified. The creator's registration landing is the provider's answer
\* moving from absent to live, which the next classification sees.
Next == \E state \in Registrations, stated \in BOOLEAN, isSigned \in BOOLEAN,
           onDoc \in BOOLEAN, onCol \in BOOLEAN, colLive \in BOOLEAN:
          Decide(state, stated, isSigned, onDoc, onCol, colLive)

\* The state machine repeatedly classifies provider answers.
Spec == Init /\ [][Next]_vars

\* Every variable stays in its domain.
INV_TypeOK ==
  /\ registration \in Registrations \cup {"none"}
  /\ noOwner \in BOOLEAN
  /\ signed \in BOOLEAN
  /\ grantedDoc \in BOOLEAN
  /\ grantedCol \in BOOLEAN
  /\ collectionLive \in BOOLEAN
  /\ readAdmitted \in BOOLEAN
  /\ refused \in BOOLEAN
  /\ mergeAdmitted \in BOOLEAN
  /\ updateAdmitted \in BOOLEAN
  /\ decided \in BOOLEAN

\* A read is public only for a document whose first block states it has no
\* owner and that nothing closed.
INV_PublicOnlyStated ==
  decided => (readAdmitted => noOwner /\ ~Closed(registration))

\* A document with no owner is readable when the provider can tell it from
\* a closed one.
INV_UnownedReadable ==
  decided => (ProviderPublic /\ noOwner /\ ~Closed(registration) => readAdmitted)

\* Archived objects and retired policies pass no gate.
INV_ClosedStatesDenied ==
  decided => (Closed(registration) =>
                ~readAdmitted /\ ~mergeAdmitted /\ ~updateAdmitted)

\* A signed block of a document with a live registration of its own passes
\* the gate that admits it.
INV_LiveMerges ==
  decided => (registration = "live" /\ signed /\ ~noOwner => mergeAdmitted)

\* An unsigned block is refused and passes no merge or write gate, whatever
\* the provider answers: it is never admitted as possibly public.
INV_UnsignedRefused ==
  decided => (~signed => refused /\ ~mergeAdmitted /\ ~updateAdmitted)

\* Registration lag: a document the provider holds no registration for,
\* whose first block does not state it has no owner, is not public to a read
\* and passes no merge or write gate, whatever its collection holds.
INV_AwaitedWaits ==
  decided => (registration = "absent" /\ ~noOwner =>
                ~readAdmitted /\ ~mergeAdmitted /\ ~updateAdmitted)

\* A signed block of a document with no owner passes the gate that admits
\* it, whatever registration the provider holds under its id.
INV_UnownedMerges ==
  decided => (ProviderPublic /\ noOwner /\ ~Closed(registration) /\ signed
                => mergeAdmitted)

\* A document with no owner is never given one: with no registered
\* collection it takes every signed change, even when somebody registered
\* its id and the signer holds no grant there.
INV_UnownedNeverOwned ==
  decided => (ProviderPublic /\ noOwner /\ ~Closed(registration) /\ signed
                /\ ~collectionLive => updateAdmitted)

\* An update passes its write check on the document's own live registration
\* and its signer's grant there when the document has one; else, for a
\* document with no owner, on its collection's live registration and the
\* signer's grant there; and with neither registration only when the
\* document has no owner at all.
INV_UpdateNeedsOwnRegistration ==
  decided => (updateAdmitted =>
    \/ (registration = "live" /\ ~noOwner /\ grantedDoc)
    \/ (noOwner /\ ~Closed(registration) /\ collectionLive /\ grantedCol)
    \/ (noOwner /\ ~Closed(registration) /\ ~collectionLive))

=============================================================================
