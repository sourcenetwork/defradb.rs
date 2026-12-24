-------------------------- MODULE GenesisReadAccess --------------------------
\* The story. A remote author signs the genesis of a document and replicates it
\* to this node, whose document ACP is its own (Local ACP). The host may have
\* asked, for the document's collection, that such a genesis also grants read
\* access: to everyone (a public discovery collection), or to this node when
\* the genesis names this node in an immutable field (an addressed
\* instruction). Only for such an opted-in collection does this node register
\* the document: the first time, it stores the author as owner and the
\* initial reader. A collection the host did not opt in is never registered
\* here: its ownership stays with the node that created it, and no owner or
\* reader tuple gates the replica on this node. Whether a caller can read it is
\* then the collection's own rule, not this one: a branchable collection still
\* checks its access decision for an unregistered document
\* (check_doc_read_access), so "no tuple" is not the same as "public".
\* Afterwards the owner may revoke the reader, and
\* the same genesis may arrive again at any time.
\*
\* What must never happen: an unsigned genesis grants anything; a grant goes
\* to a node the genesis did not address; a collection the host did not opt in
\* grants anything or is registered; a signed genesis of an opted-in
\* collection that does not state it has no owner arrives and leaves no owner;
\* a genesis that arrives again brings back a reader the owner revoked. A signed
\* public genesis must grant its initial reader even when it names no address;
\* an addressed opt-in naming this node must grant it as its initial reader.
\* A signed genesis that states it has no owner registers nobody, so no owner or
\* reader tuple gates the replica here; a branchable collection's own access
\* decision still applies to it.
\*
\* The code: genesis_reader in
\* `crates/database/db/src/merge/merge_handler/genesis_access.rs`; the
\* registration after the opt-in check was deleted (the relationship log alone
\* writes access state), so this model is stale.
\* process_linked_field_blocks is in
\* `crates/database/db/src/merge/merge_handler/composite_fields.rs`.
\* persist_merged_document_unjudged is in
\* `crates/database/db/src/merge/merge_handler/composite_persist.rs`.
\* Only the standard operators on numbers are used.
EXTENDS Naturals

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
CONSTANT Bug

\* signed: the genesis carries a valid signature of its author.
\* address: whom the genesis names in its addressed field.
\* config: what the host asked for this collection.
\* no_owner: the signed genesis states that the document has no owner.
\* registered: this node holds an owner for the document.
\* reader: this node holds the initial reader relationship.
\* revoked: the owner has revoked that reader at least once.
\* arrivals: how often the genesis arrived, bounded to keep the model small.
VARIABLES signed, address, config, no_owner, registered, reader, revoked, arrivals

\* Every variable, for stuttering steps.
vars == <<signed, address, config, no_owner, registered, reader, revoked, arrivals>>

\* Any genesis, any address, any host configuration; nothing is stored yet.
Init == /\ signed \in BOOLEAN
        /\ address \in {"this", "other", "absent"}
        /\ config \in {"public", "addressed", "off"}
        /\ no_owner \in BOOLEAN
        /\ registered = FALSE /\ reader = FALSE /\ revoked = FALSE
        /\ arrivals = 0

\* The genesis names this node in the field the host chose.
\* The "address" bug grants to any address, the "config" bug ignores an
\* opted-out collection that names this node.
Addressed == \/ address = "this"
             \/ Bug = "address"

\* What the genesis asks for, before the first-registration guard:
\* a valid signature (the "unsigned" bug drops it), and the host's choice.
\* The "publicaddr" bug makes a public grant require an address.
\* The "addressedoff" bug makes an addressed opt-in grant nothing.
Grantable == /\ (signed \/ Bug = "unsigned")
             /\ \/ config = "public" /\ (Bug # "publicaddr" \/ address # "absent")
                \/ config = "addressed" /\ Addressed /\ Bug # "addressedoff"
                \/ Bug = "config" /\ config = "off" /\ address = "this"
             \* The "grantnonowner" bug grants a reader to a no-owner genesis.
             /\ (Bug = "grantnonowner" \/ ~no_owner)

\* The guard: grant only while the document is not registered yet, read
\* before registering. The "replay" bug grants on every arrival.
First == ~registered \/ Bug = "replay"

\* Whether this arrival registers the author: a signed genesis of an
\* opted-in collection that does not state it has no owner. The "registeroff"
\* bug registers every signed genesis, opted in or not; the "neverregister"
\* bug registers none; the "ignorenonowner" bug registers a no-owner genesis.
Registers == IF Bug = "registeroff" THEN signed
             ELSE IF Bug = "neverregister" THEN FALSE
             ELSE IF Bug = "ignorenonowner" THEN signed /\ config # "off"
             ELSE signed /\ config # "off" /\ ~no_owner

\* The genesis arrives (again). A signed genesis of an opted-in collection
\* registers its author; the initial reader is granted only by the first
\* registration.
Arrive == /\ arrivals < 3
          /\ arrivals' = arrivals + 1
          /\ registered' = (registered \/ Registers)
          /\ reader' = (reader \/ (First /\ Grantable))
          /\ UNCHANGED <<signed, address, config, no_owner, revoked>>

\* The owner revokes the initial reader.
Revoke == /\ reader
          /\ reader' = FALSE /\ revoked' = TRUE
          /\ UNCHANGED <<signed, address, config, no_owner, registered, arrivals>>

\* Arrivals and revocations interleave in any order.
Next == Arrive \/ Revoke

\* Steps may also wait.
Spec == Init /\ [][Next]_vars

\* Only a validly signed genesis grants read access.
INV_SignedOnly == reader => signed

\* A grant needs the host's opt-in, and an addressed grant names this node.
INV_OptedIn == reader => (config = "public" \/ (config = "addressed" /\ address = "this"))

\* A reader the owner revoked never comes back by a genesis arriving again.
INV_RevocationStands == revoked => ~reader

\* A collection the host did not opt in is never registered on this node: the
\* replica's ownership stays with the node that created it.
INV_OptOutUnregistered == config = "off" => ~registered

\* Once a signed genesis of an opted-in collection that does not state it has
\* no owner arrived, this node holds its owner, which the reader rule and
\* hidden history rest on.
INV_OptInRegistered == (signed /\ config # "off" /\ ~no_owner /\ arrivals > 0) => registered

\* A genesis that states it has no owner never leaves this node holding one.
INV_NoOwnerUnregistered == (no_owner /\ arrivals > 0) => ~registered

\* A public opt-in grants its reader even when the genesis names no address.
INV_PublicGranted == (signed /\ config = "public" /\ ~no_owner /\ arrivals > 0 /\ ~revoked) => reader

\* An addressed opt-in naming this node grants it as the initial reader.
INV_AddressedGranted == (signed /\ config = "addressed" /\ address = "this" /\ ~no_owner /\ arrivals > 0 /\ ~revoked) => reader

\* A genesis that states it has no owner never receives the initial reader
\* tuple: no owner or reader relationship is registered for it, so nothing this
\* model checks gates it. This is about the tuple's absence, not about every
\* caller being able to read it: a branchable collection keeps checking its own
\* access decision for an unregistered document.
INV_NoOwnerNoReader == (no_owner /\ arrivals > 0) => ~reader
=============================================================================
