------------------------------ MODULE YubiKeyIdentity ------------------------------
\* A person provisions an empty card slot, then clients read its public key and
\* ask the card to sign tokens with a PIN.
\*
\* What can happen: a client asks for the card, the card is free or busy, the
\* client waits, gives up past the deadline, provisions a slot, loads the public
\* key, reads the PIN retries left, verifies a PIN, signs, and releases. Another
\* PIV tool may reset the slot behind their backs.
\*
\* What must never happen: a token from a key other than the one its client
\* loaded, a provisioning that replaced an occupied slot, or the card's PIN
\* blocked (which takes the PUK and an operator to undo).
\*
\* Why the claim matters. The card is one resource shared by processes that
\* cannot see each other. Two facts are only true when the read and the write
\* happen under one claim that only one client can hold:
\*   - the PIN retry count. A client reads the count, decides it may verify, and
\*     then spends one. Two clients that read the count before either spends it
\*     can each be allowed and together spend the card's last retries.
\*   - the empty slot. A provisioner reads the slot, decides it is empty, and
\*     then generates, which replaces whatever is there. Two provisioners that
\*     read the empty slot both generate, and the second destroys the first key,
\*     which cannot be exported again.
\* So both work under the claim, and a second client waits for it, giving up
\* past the deadline rather than hanging.
\*
\* Models crates/foundation/keyring/src/yubikey.rs:
\*   DeviceLock::acquire_with_wait and its deadline (Request, Take, Wait, GiveUp, Release),
\*   `provision` and YubiKeyKeyring::set (Generate: the empty-slot check and
\*     generation under one claim),
\*   YubiKeyKeyring::sign (Load, Read, Verify, Sign),
\*   DeviceLock::verify_pin and check_pin_retries (Read and Verify's floor),
\* and crates/building-blocks/identity/src/keyring_identity.rs
\*   KeyringIdentity::sign_message (Sign's check against the loaded key).
EXTENDS Naturals

\* The red runs deliberately remove one guarantee each.
CONSTANTS
  Clients,        \* the clients that may use the card
  CheckEmpty,     \* provisioning refuses an occupied slot
  CheckSignature, \* a token may only use the key its client loaded
  CheckFloor,     \* verification refuses to start below the retry floor
  CheckClaim,     \* only one client holds the card at a time
  CheckDeadline,  \* a waiting client gives up at the deadline
  Deadline,       \* the most steps a client waits for the card before giving up
  Floor           \* the fewest PIN retries a verification may start with

\* The PIN retries a card starts with: one more than the floor, which is enough
\* to reach the floor and so expose a missing floor check.
Retries == Floor + 1

\* The most a client waits in the model, one step past the deadline: with the
\* deadline checked a client gives up at it, and without it TLC still has a
\* finite search that shows the wait running past the deadline.
Bound == Deadline + 1

VARIABLES
  slot,       \* the card's key: 0 empty, 1 generated, 2 another one
  loaded,     \* the key each client loaded, 0 before it reads
  signed,     \* the key each client's token used, 0 before it signs
  overwrote,  \* whether provisioning replaced an occupied slot
  holding,    \* the clients that hold the card
  phase,      \* what each client is doing: "idle", "waiting", "holding", "gaveup", "done"
  waited,     \* how long each client has waited for the card
  seen,       \* the retry count each client read, 0 before it reads
  retries     \* PIN retries the card has left

\* All the variables, for stuttering steps.
vars == <<slot, loaded, signed, overwrote, holding, phase, waited, seen, retries>>

\* Start with an empty slot, no token, no client using the card and a full
\* retry count.
Init ==
  /\ slot = 0                              \* the slot is empty
  /\ loaded = [c \in Clients |-> 0]         \* no client has a key yet
  /\ signed = [c \in Clients |-> 0]         \* no client has a token yet
  /\ overwrote = FALSE                      \* nothing was replaced
  /\ holding = {}                           \* the card is free
  /\ phase = [c \in Clients |-> "idle"]     \* every client is waiting to start
  /\ waited = [c \in Clients |-> 0]         \* nobody has waited yet
  /\ seen = [c \in Clients |-> 0]           \* nobody has read the count yet
  /\ retries = Retries                      \* the card has its full retries

\* A client asks for the card. Every piece of work starts here, so the claim is
\* taken before any check that has to hold until its write.
Request(c) ==
  /\ phase[c] = "idle"                      \* only a client that has not started
  /\ phase' = [phase EXCEPT ![c] = "waiting"]
  /\ waited' = [waited EXCEPT ![c] = 0]
  /\ UNCHANGED <<slot, loaded, signed, overwrote, holding, seen, retries>>

\* A waiting client takes the card when the claim lets it. RED (CheckClaim =
\* FALSE): several clients take it at once and interleave their check and write.
Take(c) ==
  /\ phase[c] = "waiting"                   \* a client that asked for the card
  /\ CheckClaim => holding = {}             \* only a free card is taken
  /\ holding' = holding \cup {c}
  /\ phase' = [phase EXCEPT ![c] = "holding"]
  /\ UNCHANGED <<slot, loaded, signed, overwrote, waited, seen, retries>>

\* A waiting client keeps waiting, one step at a time, up to the deadline.
\* RED (CheckDeadline = FALSE): it waits past the deadline instead of giving up,
\* so a call that must fail after 30 seconds hangs instead.
Wait(c) ==
  /\ phase[c] = "waiting"                   \* a client that asked for the card
  /\ holding # {}                           \* the card is busy
  /\ waited[c] < (IF CheckDeadline THEN Deadline ELSE Bound)
                                            \* the deadline has not passed
  /\ waited' = [waited EXCEPT ![c] = @ + 1]
  /\ UNCHANGED <<slot, loaded, signed, overwrote, holding, phase, seen, retries>>

\* Past the deadline a waiting client gives up instead of hanging forever. A
\* client that gave up never uses the card.
GiveUp(c) ==
  /\ phase[c] = "waiting"                   \* a client that asked for the card
  /\ holding # {}                           \* the card stayed busy
  /\ (CheckDeadline => waited[c] = Deadline) \* its wait ran out
  /\ phase' = [phase EXCEPT ![c] = "gaveup"]
  /\ UNCHANGED <<slot, loaded, signed, overwrote, holding, waited, seen, retries>>

\* The holder provisions the slot: it checks the slot is empty and generates a
\* key, under the one claim, as `provision` does. RED (CheckEmpty = FALSE): an
\* occupied slot is replaced, destroying a key that cannot be exported.
Generate(c) ==
  /\ phase[c] = "holding"                   \* only the client using the card
  /\ CheckEmpty => slot = 0                 \* only an empty slot is generated into
  /\ overwrote' = (overwrote \/ slot # 0)   \* record a destructive replacement
  /\ slot' = 1                              \* the newly generated key
  /\ UNCHANGED <<loaded, signed, holding, phase, waited, seen, retries>>

\* Another PIV tool (`ykman`, a browser) resets the slot. It takes no claim, so
\* the key under a loaded identity can change before the token is signed.
Replace ==
  /\ \E c \in Clients : phase[c] = "holding" \* a client has the card
  /\ slot = 1                               \* there is a key to replace
  /\ slot' = 2                              \* the slot now holds another key
  /\ UNCHANGED <<loaded, signed, overwrote, holding, phase, waited, seen, retries>>

\* The holder loads the slot's public key for one token.
Load(c) ==
  /\ phase[c] = "holding"                   \* only the client using the card
  /\ loaded[c] = 0                          \* it has no key yet
  /\ slot # 0                               \* there is a key to load
  /\ loaded' = [loaded EXCEPT ![c] = slot]
  /\ UNCHANGED <<slot, signed, overwrote, holding, phase, waited, seen, retries>>

\* The holder reads the PIN retries left.
Read(c) ==
  /\ phase[c] = "holding"                   \* only the client using the card
  /\ retries > 0                            \* the card still accepts a PIN
  /\ seen' = [seen EXCEPT ![c] = retries]
  /\ UNCHANGED <<slot, loaded, signed, overwrote, holding, phase, waited, retries>>

\* The holder verifies a PIN. A wrong PIN spends one retry, and the card blocks
\* at zero. RED (CheckFloor = FALSE): a verification starts with too few left and
\* spends the last one.
Verify(c) ==
  /\ phase[c] = "holding"                   \* only the client using the card
  /\ seen[c] > 0                            \* it read the count first
  /\ CheckFloor => seen[c] >= Floor         \* and may start with this many left
  /\ retries > 0                            \* the card is not blocked
  /\ retries' = retries - 1                 \* the wrong PIN spends one retry
  /\ seen' = [seen EXCEPT ![c] = 0]         \* one verification per read
  /\ UNCHANGED <<slot, loaded, signed, overwrote, holding, phase, waited>>

\* The holder signs. RED (CheckSignature = FALSE): the card's key changed after
\* the load, so the token's key is not the one the client published.
Sign(c) ==
  /\ phase[c] = "holding"                   \* only the client using the card
  /\ loaded[c] # 0                          \* the key is loaded
  /\ signed[c] = 0                          \* one token per client
  /\ CheckSignature => slot = loaded[c]     \* the card still holds the loaded key
  /\ signed' = [signed EXCEPT ![c] = slot]
  /\ UNCHANGED <<slot, loaded, overwrote, holding, phase, waited, seen, retries>>

\* The holder releases the card, on success and on failure alike, so a client
\* that spent a retry never keeps the card another one waits for. A released
\* client is "done": a signing attempt is one token, and a later request is a
\* new process that asks for the card again.
Release(c) ==
  /\ phase[c] = "holding"                   \* only the client using the card
  /\ holding' = holding \ {c}
  /\ phase' = [phase EXCEPT ![c] = "done"]
  /\ UNCHANGED <<slot, loaded, signed, overwrote, waited, seen, retries>>

\* Either the operator or a client takes one step.
Next ==
  \/ Replace
  \/ \E c \in Clients : Request(c)
  \/ \E c \in Clients : Take(c)
  \/ \E c \in Clients : Wait(c)
  \/ \E c \in Clients : GiveUp(c)
  \/ \E c \in Clients : Generate(c)
  \/ \E c \in Clients : Load(c)
  \/ \E c \in Clients : Read(c)
  \/ \E c \in Clients : Verify(c)
  \/ \E c \in Clients : Sign(c)
  \/ \E c \in Clients : Release(c)

\* Provisioning never replaces an occupied key.
NoOverwrite == ~overwrote

\* A returned token came from the same key as its public identity.
SameSigner == \A c \in Clients : signed[c] = 0 \/ signed[c] = loaded[c]

\* The card's PIN is never blocked, which would need the PUK and an operator.
NotBlocked == retries > 0

\* A client that gave up on a busy card never signs.
RefusedNeverSigns == \A c \in Clients : phase[c] = "gaveup" => signed[c] = 0

\* Nobody waits past the deadline.
BoundedWait == \A c \in Clients : waited[c] <= Deadline
=============================================================================
