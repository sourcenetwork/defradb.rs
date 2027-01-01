# `defra.identity.yubikey`: PIV-backed service identity

- **Parents:** ["defra"]

With the CLI's `yubikey` feature, a YubiKey PIV slot holds a non-exportable P-256 key whose public point and DID stand for a service identity. The behaviour is one requirement per sentence below.

# `defra.identity.yubikey.provision`: `identity new` generates the slot key and prints its DID

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["acp::dac::yubikey_identity::a_provisioned_slot_prints_its_did_and_refuses_a_second_generation", "commands::yubikey::tests::generates_and_exports_the_slot_identity"]

`--keyring-backend yubikey identity new --name 9c` (or `9a`) generates a P-256 key in that YubiKey PIV slot, with a PIN required for every signature and no touch requirement, and prints the DID of the generated public key. No private key leaves the card. Generating without `--name` fails with `keyring error: YubiKey identity generation requires --name 9a or --name 9c`, and generating with a `--type` other than secp256r1 (also spelled `p256` and `p-256`) fails with `keyring error: YubiKey identities require --type secp256r1`, both before the card is opened.

# `defra.identity.yubikey.occupied`: An occupied slot is refused, never replaced

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["acp::dac::yubikey_identity::a_provisioned_slot_prints_its_did_and_refuses_a_second_generation", "keyring::yubikey::tests::two_provisioners_cannot_both_generate_into_one_slot", "keyring::yubikey::tests::an_occupied_slot_is_refused_before_the_management_key_is_read"]

Provisioning a slot that already holds a key fails with `YubiKey slot 9c is already occupied` (the requested slot's name) and generates nothing: the management key is not read and the card is not authenticated. Two provisioners racing for the same empty slot generate exactly one key and one of them is refused as occupied, because `piv::generate` replaces what the slot holds and the replaced key cannot be exported again. A slot whose key was imported, or is not P-256, is refused the same way.

# `defra.identity.yubikey.export`: `identity export` returns the DID and the public key

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["acp::dac::yubikey_identity::a_provisioned_slot_prints_its_did_and_refuses_a_second_generation", "commands::yubikey::tests::generates_and_exports_the_slot_identity", "commands::yubikey::tests::the_export_says_the_did_and_the_public_key_in_both_formats"]

`--keyring-backend yubikey identity export --name 9c` prints `DID: <did>` and `Public key: <hex>`, and with `--output json` an object whose keys are `did`, `name` and `publicKey`. The DID is derived from the same SEC1 uncompressed P-256 point, so it equals the DID `identity new` printed for that slot. A slot with no key fails with `keyring error: key not found: 9c`.

# `defra.identity.yubikey.private`: Private keys are never imported, exported or deleted

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["keyring::yubikey::tests::private_operations_fail_without_opening_a_device", "commands::yubikey::tests::refuses_private_key_output_before_generating"]

With the YubiKey backend, `identity import`, `identity new --output-key`, `keyring add` and `identity delete` cannot import, export or delete a private key. With a valid configuration they fail with `keyring error: YubiKey identities do not support private key import, export, or deletion`. The `keyring get --raw` command reads the public point from the card. Slot deletion stays with YubiKey tooling.

# `defra.identity.yubikey.bearer`: A client signs an ES256 bearer token on the card

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["acp::dac::yubikey_identity::a_keyring_signed_es256_token_reads_a_document_granted_to_its_did", "commands::yubikey::tests::a_card_token_binds_the_slot_and_audience_without_exporting_the_key"]

The `identity token` command signs with the selected PIV slot for the requested audience and lifetime. A client using `--keyring-backend yubikey --identity-name 9c` with `DEFRA_YUBIKEY_PIN` set signs an ES256 bearer token on the selected device. The token authenticates as the exported DID, including when document access is granted directly to that DID: the granted DID reads the document and another identity reads nothing. A signer whose returned signature does not verify against the public key it loaded fails locally, before the request is sent, with twice-prefixed `token encoding failed: signing failed: crypto error: keyring signature does not match the identity public key`.

# `defra.identity.yubikey.claim`: Signing and provisioning hold one claim per device

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["keyring::yubikey::tests::a_second_claim_on_a_card_waits_for_the_first", "keyring::yubikey::tests::every_process_claims_the_same_file_for_one_card", "keyring::yubikey::claim::tests::existing_claim_permissions_are_preserved", "keyring::yubikey::claim::tests::a_redirected_claim_never_changes_the_target", "keyring::yubikey::claim::tests::a_claim_refuses_a_directory_or_fifo_without_a_writer"]
- **Scope:** "Card-bound: testo's clients reach a node, and no client can present a PIV card, so the claim is tested in `keyring` against the real files it locks; the file mode is asserted on the file `open_claim` leaves. The Windows claim path is compile-checked by `windows-crypto.yml` only, with no tests."

Signing holds one claim per device, across processes, from before the PIN retry check until the signature returns, and provisioning holds it from before the empty-slot check until generation returns. Unix clients use `/tmp/defradb-yubikey-<serial>.lock`. Creation is exclusive and private. A nonblocking open refuses symlinks, directories, FIFOs, multiple hard links, and files owned by anyone other than the caller or root. The opener never changes an existing file's permissions. Windows clients use the machine ProgramData known folder, reject reparse points and share a service account. A missing known folder fails closed. Other PC/SC clients (`ykman`, `yubico-piv-tool`, a browser) take no such claim and can still interleave with it.

# `defra.identity.yubikey.contention`: A second signer gives up after 30 seconds

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["keyring::yubikey::tests::a_second_claim_on_a_card_waits_for_the_first", "keyring::yubikey::tests::a_held_card_refuses_a_second_claim_at_the_deadline"]
- **Scope:** "Card-bound: the 30-second give-up is a wait on a lock, tested in `keyring`; a testo test would have to hold a card for 30 seconds"

A process that cannot take the claim within 30 seconds fails with `YubiKey: device <serial> is still held by another process after 30s` rather than waiting forever.

# `defra.identity.yubikey.retry_floor`: Signing with fewer than two PIN retries left is refused

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["keyring::yubikey::tests::a_signature_below_the_retry_floor_is_refused_without_sending_the_pin"]
- **Scope:** "Card-bound: the retry count lives on the card, and no testo client can present one; the floor is tested in `keyring` against the count it would refuse"

Signing with fewer than two PIN retries left fails under the device claim before a PIN is sent. For one remaining retry, verify the correct PIN using PIV management tooling. At zero retries the operator must use the PUK to unblock the PIN.

# `defra.identity.yubikey.owner`: `start` uses the slot's DID as the node ACP owner

- **Parents:** ["defra.identity.yubikey"]
- **Scenarios:** ["node::node_acp_owner::a_node_started_with_a_node_acp_owner_is_owned_by_that_did", "commands::wizard::flow::yubikey_backend_stores_operational_keys_in_the_file_keyring", "commands::start::tests::a_card_owner_needs_its_slot_and_cannot_also_select_vera", "commands::start::server_acp::nac_tests::a_card_initializes_nac_without_an_inline_identity"]

With `start --keyring-backend yubikey --identity 9c`, the slot's exported DID is used to initialize node access control when it is enabled: the node is owned by that DID, and a request still authenticates with its own bearer token, which the card signs. The node's own operational keys — its peer key, block signer and encryption keys — stay in the file keyring named by the configuration, with `DEFRA_KEYRING_SECRET`. Starting with the YubiKey backend and no `--identity` fails with `invalid identity: YubiKey startup requires --identity 9a or --identity 9c`. A YubiKey owner cannot also select Vera document ACP: that fails with `invalid config: YubiKey identities can own node ACP, but Vera document ACP requires an inline secp256k1 --identity`.
