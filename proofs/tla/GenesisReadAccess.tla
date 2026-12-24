-------------------------- MODULE GenesisReadAccess --------------------------
\* The story. A remote author signs the genesis of a document and replicates it
\* to a Local ACP node. A signed genesis that does not state it has no owner
\* registers its signer as the document's owner on this node, whether or not
\* the host opted the collection into genesis read access. The opt-in decides
\* only whether the first registration also grants an initial reader: everyone
\* for a public collection, or this node when the genesis names it in an
\* immutable field. A collection the host did not opt in therefore still has
\* an owner and is private to that owner; it is not public by absence.
\*
\* What must never happen: an unsigned genesis registers or grants anything; a
\* reader grant goes to a node the genesis did not address; a signed protected
\* genesis arrives and leaves no owner; a genesis that states it has no owner
\* registers anyone; a replay restores a revoked reader; a non-owner write is
\* applied to a registered protected document.
\*
\* The code: genesis_reader and register_signed_genesis in
\* `crates/database/db/src/merge/merge_handler/genesis_access.rs`; the default
\* registration in persist_merged_document in
\* `crates/database/db/src/merge/merge_handler/composite_persist.rs`; the write
\* check in `crates/database/db/src/merge/acp_merge_handler.rs`.
\* Only the standard operators on numbers are used.
EXTENDS Naturals

\* Bug names the one guard a RED configuration breaks; "none" breaks nothing.
CONSTANT Bug

\* The two possible later writers: the genesis author or another actor.
Writers == {"author", "other"}

\* signed: the genesis carries a valid signature of its author.
\* address: whom the genesis names in its addressed field.
\* config: what the host asked for this collection's initial reader.
\* no_owner: the signed genesis states that the document has no owner.
\* registered: this node holds an owner for the document.
\* reader: this node holds the initial reader relationship.
\* revoked: the owner has revoked that reader at least once.
\* arrivals: how often the genesis arrived, bounded to keep the model small.
\* writer: who attempts a later write.
\* write_attempted: whether that write was attempted.
\* waiting: whether that write is waiting for its document's genesis.
\* write_applied: whether the attempted later write was applied.
\* held: the node stored the genesis before it had a provider to register with.
VARIABLES signed, address, config, no_owner, registered, reader, revoked, arrivals, writer, write_attempted, waiting, write_applied, held

\* Every variable, for stuttering steps.
vars == <<signed, address, config, no_owner, registered, reader, revoked, arrivals, writer, write_attempted, waiting, write_applied, held>>

\* Any genesis, any address, any host configuration; nothing is stored yet.
Init == /\ signed \in BOOLEAN
        /\ address \in {"this", "other", "absent"}
        /\ config \in {"public", "addressed", "off"}
        /\ no_owner \in BOOLEAN
        /\ registered = FALSE /\ reader = FALSE /\ revoked = FALSE
        /\ arrivals = 0
        /\ writer = "author" /\ write_attempted = FALSE /\ waiting = FALSE /\ write_applied = FALSE
        /\ held \in BOOLEAN

\* The genesis names this node in the field the host chose.
\* The "address" bug grants to any address.
Addressed == \/ address = "this"
             \/ Bug = "address"

\* What the genesis asks for, before the first-registration guard:
\* a valid signature (the "unsigned" bug drops it), and the host's choice.
\* The "publicaddr" bug makes a public grant require an address.
\* The "addressedoff" bug makes an addressed opt-in grant nothing.
\* The "config" bug lets an opted-out collection grant an addressed reader.
Grantable == /\ (signed \/ Bug = "unsigned")
             /\ \/ config = "public" /\ (Bug # "publicaddr" \/ address # "absent")
                \/ config = "addressed" /\ Addressed /\ Bug # "addressedoff"
                \/ Bug = "config" /\ config = "off" /\ address = "this"
             \* The "grantnonowner" bug grants a reader to a no-owner genesis.
             /\ (Bug = "grantnonowner" \/ ~no_owner)

\* The guard: grant only while the document is not registered yet, read
\* before registering. The "replay" bug grants on every arrival.
First == ~registered \/ Bug = "replay"

\* Whether this arrival registers the author as owner. Correctly every signed
\* protected genesis registers, regardless of the host's reader opt-in. The
\* "neverregister" bug skips registration, the "registerunsigned" bug accepts
\* an unsigned genesis, and the "ignorenonowner" bug registers a no-owner one.
Registers == IF Bug = "neverregister" THEN FALSE
             ELSE IF Bug = "registerunsigned" THEN ~no_owner
             ELSE IF Bug = "ignorenonowner" THEN signed
             ELSE signed /\ ~no_owner

\* The genesis arrives (again). A signed protected genesis registers its author;
\* the initial reader is granted only by the first registration. A genesis the
\* node already holds is skipped as merged, so it changes nothing.
Arrive == /\ arrivals < 3
          /\ ~held
          /\ arrivals' = arrivals + 1
          /\ registered' = (registered \/ Registers)
          /\ reader' = (reader \/ (First /\ Grantable))
          /\ UNCHANGED <<held, signed, address, config, no_owner, revoked, writer, write_attempted, waiting, write_applied>>

\* The owner revokes the initial reader.
Revoke == /\ reader
          /\ reader' = FALSE /\ revoked' = TRUE
          /\ UNCHANGED <<held, signed, address, config, no_owner, registered, arrivals, writer, write_attempted, waiting, write_applied>>

\* The document is stored here, by an arrival or from before the provider.
Stored == held \/ arrivals > 0

\* The registration a change is judged by. A change to a stored document that
\* has none first registers the owner its stored genesis names. The
\* "norecovery" bug judges it by the registration as it stands.
JudgedRegistered == registered \/ (Stored /\ Registers /\ Bug # "norecovery")

\* A later write arrives. Before its genesis it waits to be retried, unless the
\* "latewrite" bug applies it without a registration. Once the document is
\* stored, one that names no owner is treated as public, so the write applies;
\* a registered protected document accepts only its owner's write. The
\* "neverregister" bug therefore applies every non-owner write for want of the
\* owner the genesis should have registered.
Write(signer) == /\ ~write_attempted
                 /\ writer' = signer
                 /\ write_attempted' = TRUE
                 /\ waiting' = (~Stored /\ Bug # "latewrite")
                 /\ registered' = JudgedRegistered
                 /\ write_applied' = (Stored \/ Bug = "latewrite")
                                      /\ (~JudgedRegistered \/ signer = "author")
                 /\ UNCHANGED <<held, signed, address, config, no_owner, reader, revoked, arrivals>>

\* Once the genesis has registered the document, a write that was waiting is
\* tried again and judged by the registered policy.
Retry == /\ waiting
         /\ arrivals > 0
         /\ waiting' = FALSE
         /\ write_applied' = IF ~registered THEN TRUE ELSE writer = "author"
         /\ UNCHANGED <<held, signed, address, config, no_owner, registered, reader, revoked, arrivals, writer, write_attempted>>

\* Arrivals, revocations and later writes interleave in any order.
Next == Arrive \/ Revoke \/ Retry \/ \E signer \in Writers : Write(signer)

\* Steps may also wait.
Spec == Init /\ [][Next]_vars

\* Only a validly signed genesis grants read access.
INV_SignedOnly == reader => signed

\* A grant needs the host's opt-in, and an addressed grant names this node.
INV_OptedIn == reader => (config = "public" \/ (config = "addressed" /\ address = "this"))

\* A reader the owner revoked never comes back by a genesis arriving again.
INV_RevocationStands == revoked => ~reader

\* Every signed protected genesis registers its signer as owner here.
INV_ProtectedRegistered == (signed /\ ~no_owner /\ arrivals > 0) => registered

\* An unsigned genesis never registers anyone.
INV_UnsignedUnregistered == registered => signed

\* A genesis that states it has no owner never leaves this node holding one.
INV_NoOwnerUnregistered == (no_owner /\ arrivals > 0) => ~registered

\* A public opt-in grants its reader even when the genesis names no address.
INV_PublicGranted == (signed /\ config = "public" /\ ~no_owner /\ arrivals > 0 /\ ~revoked) => reader

\* An addressed opt-in naming this node grants it as the initial reader.
INV_AddressedGranted == (signed /\ config = "addressed" /\ address = "this" /\ ~no_owner /\ arrivals > 0 /\ ~revoked) => reader

\* A genesis that states it has no owner never receives an initial reader.
INV_NoOwnerNoReader == (no_owner /\ arrivals > 0) => ~reader

\* A non-owner write to a signed protected document is never applied.
INV_NonOwnerWriteNotApplied ==
    (signed /\ ~no_owner /\ Stored /\ write_attempted /\ writer = "other") => ~write_applied

\* A write that arrives before its document's genesis waits instead of applying.
INV_LateWriteWaits == (~Stored /\ write_attempted) => (~write_applied /\ waiting)
=============================================================================
