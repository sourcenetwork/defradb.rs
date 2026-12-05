# `defra.identity.yubikey`: PIV-backed service identity

With the CLI's `yubikey` feature, `--keyring-backend yubikey identity new --name 9c` generates a P-256 key in the selected YubiKey PIV slot and prints its DID. `identity export` returns that DID and the public key. An occupied slot fails with `YubiKey slot 9c is already occupied`. Private-key operations fail with `YubiKey identities do not support private key import, export, or deletion`.

A client using `--keyring-backend yubikey --identity-name 9c` signs an ES256 bearer token on the selected device. The token authenticates as the exported DID, including when document access is granted directly to that DID. A signer whose returned signature fails verification against the loaded public key fails locally with `token encoding failed: signing failed: crypto error: keyring signature does not match the identity public key`.

With `start --keyring-backend yubikey --identity 9c`, the exported DID is used to initialize node access control when enabled. File keyring settings apply to the node's own operational keys. A request still authenticates with its own bearer token.
