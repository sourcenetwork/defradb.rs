------------------------------ MODULE YubiKeyIdentity ------------------------------
\* A person provisions an empty card slot, then a client reads its public key.
\* The slot can change between the read and signing. A token may only use the loaded key.
\* Models YubiKeyKeyring::set and KeyringIdentity::sign_message in
\* crates/foundation/keyring/src/yubikey.rs and crates/building-blocks/identity/src/keyring_identity.rs.
\* Use numbers for the two keys and the empty state.
EXTENDS Naturals
\* The red runs deliberately remove one check each.
CONSTANTS CheckEmpty, CheckSignature
\* Zero means empty or not yet loaded. Keys 1 and 2 are distinct card keys.
VARIABLES slot, loaded, signed, overwrote
\* Start with an empty slot and no token.
Init == /\ slot = 0 /\ loaded = 0 /\ signed = 0 /\ overwrote = FALSE
\* Provisioning is an administrative operation with a single provisioner.
Generate == /\ CheckEmpty => slot = 0
            /\ overwrote' = (slot # 0) \* Record a destructive replacement.
            /\ slot' = 1 \* Store the newly generated key.
            /\ UNCHANGED <<loaded, signed>> \* Existing clients keep their state.
\* A different card key may appear before signing. Model this before a token is issued.
Replace == /\ signed = 0 /\ slot # 0 /\ slot' = 2
           /\ UNCHANGED <<loaded, signed, overwrote>> \* Only the slot changes.
\* The client loads the public key for a single request.
Load == /\ loaded = 0 /\ slot # 0 /\ loaded' = slot
        /\ UNCHANGED <<slot, signed, overwrote>> \* Reading has no card effects.
\* Signature verification checks that the signer's key is the previously loaded key.
Sign == /\ loaded # 0 /\ signed = 0
        /\ CheckSignature => slot = loaded \* Check against the loaded public key.
        /\ signed' = slot \* The card signs with its current key.
        /\ UNCHANGED <<slot, loaded, overwrote>> \* Issuing a token changes no keys.
\* Either the operator or the client takes one step.
Next == Generate \/ Replace \/ Load \/ Sign
\* Provisioning never replaces an occupied key.
NoOverwrite == ~overwrote
\* A returned token came from the same key as its public identity.
SameSigner == signed = 0 \/ signed = loaded
=============================================================================
