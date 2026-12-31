# `defra.auth`: Bearer tokens are checked the same way on every surface

- **Parents:** ["defra"]

A caller proves who it is with a bearer token: a JWT its key signed, naming the node it is meant for in its `aud` claim. Every surface that takes one checks it with the same rules and answers the same reasons: the HTTP API, the P2P management channel, a peer's answer to the identity challenge, and Postgres-wire login and its session. The HTTP API answers each refusal with status 403 and the reason as its JSON `error`, in Go's words. An embedded caller (FFI, the node API) presents a key or a token it holds and is not checked, but its request carries the same identity, bearer and expiry an HTTP caller's would.

# `defra.auth.anonymous`: A request without a token acts as no one

- **Parents:** ["defra.auth"]
- **Scenarios:** ["node::auth::a_valid_token_acts_as_its_signer_and_no_token_as_no_one", "start_identity_does_not_act_for_anonymous_requests"]

A request with no `Authorization` header, or with `Bearer ` and nothing after it, runs anonymously: it reads only public documents, and a node with node ACP enabled refuses it anything not open to everyone. It does not act as the node, nor as the identity `defradb start --identity` was given: on a node started with `--identity`, an anonymous query does not return the documents that identity owns. The P2P surfaces (the management channel, the identity challenge) are handed a bare token, not a header, and have no anonymous caller: one handed no token refuses it with `invalid auth token`.

# `defra.auth.accepted`: A valid token acts as its signer until it expires

- **Parents:** ["defra.auth"]
- **Scenarios:** ["node::auth::a_valid_token_acts_as_its_signer_and_no_token_as_no_one", "a_token_for_an_allowed_origins_host_acts_as_its_signer"]

A token whose signature verifies, whose `nbf` and `exp` bracket the current time (within 60 seconds of clock skew), and whose `aud` names the audience the surface expects, is accepted, and the request acts as the token's DID until the token's `exp`: a document it created is returned to it and to no anonymous caller. The skew applies to accepting the token only, not to how long it acts: a request is dispatched only before `exp` itself, and one dispatched at or after it is refused with `request authorization expired before dispatch`, so a token accepted within the skew after its `exp` runs nothing. Go takes no skew: it refuses such a token with `auth token has expired` and likewise never acts on a token past its `exp`. Over HTTP the expected audience is the request's `Host`, lowercased, or the host of any of the node's allowed origins (`--allowed-origins`), so a node behind a proxy accepts tokens minted for its public address. The wildcard origin `*` and the opaque origin `null` name no node and add no audience: Go adds `*` and `null` as audiences, so a token minted for `*` passes every Go node that allows any origin, and one minted for `null` every Go node that allows `null`. The scheme may be written `Bearer` or `bearer`.

# `defra.auth.rejected`: A token that fails a check is refused with its reason

- **Parents:** ["defra.auth"]

A request whose token fails a check does not run, and nothing it would have written is written.

# `defra.auth.rejected.invalid`: A malformed or forged token is an invalid auth token

- **Parents:** ["defra.auth.rejected"]
- **Scenarios:** ["node::auth::a_token_that_is_not_a_jwt_is_refused", "node::auth::a_token_whose_signature_is_not_its_subjects_is_refused"]

A token that is not a JWT, whose signature does not verify against the key its `sub` names, whose `iss` is not that key's DID, or that is sent under a scheme other than `Bearer` is refused with `invalid auth token`. Which of these it was is not said, so a caller learns nothing about key validity.

# `defra.auth.rejected.expired`: An expired token is refused

- **Parents:** ["defra.auth.rejected"]
- **Scenarios:** ["node::auth::an_expired_token_is_refused", "a_refused_login_says_why"]

A token whose `exp` is more than 60 seconds in the past is refused with `auth token has expired`. A Postgres-wire login refused for this or any other reason of `defra.auth.rejected` ends with a `FATAL` error, SQLSTATE `28000`, and that reason.

# `defra.auth.rejected.not_yet_valid`: A token used before its `nbf` is refused

- **Parents:** ["defra.auth.rejected"]
- **Scenarios:** ["node::auth::a_token_before_its_not_before_time_is_refused"]

A token whose `nbf` is more than 60 seconds in the future is refused with `auth token is not yet valid`.

# `defra.auth.rejected.missing_audience`: A token with no audience is refused

- **Parents:** ["defra.auth.rejected"]
- **Scenarios:** ["node::auth::a_token_without_an_audience_is_refused"]

A token with no `aud` claim, or an empty one, is refused with `auth token is missing the audience claim`.

# `defra.auth.rejected.audience_mismatch`: A token minted for another node is refused

- **Parents:** ["defra.auth.rejected"]
- **Scenarios:** ["node::auth::a_token_for_another_host_is_refused", "a_token_for_no_allowed_host_is_refused_and_runs_nothing"]

A token whose `aud` names none of the audiences the surface expects is refused with `auth token audience does not match the request host`. Over HTTP this covers a request with no `Host` header. On a P2P surface the expected audience is the serving node's peer ID, so a token minted for one node cannot be replayed against another.

# `defra.auth.rejected.missing_key_type`: A token without a usable key type is refused

- **Parents:** ["defra.auth.rejected"]
- **Scenarios:** ["node::auth::a_token_without_a_key_type_is_refused"]

A token whose `key_type` claim is missing or is not a string is refused with `auth token is missing or has an invalid key type claim`.

# `defra.auth.rejected.invalid_subject`: A token whose subject is not a public key is refused

- **Parents:** ["defra.auth.rejected"]
- **Scenarios:** ["node::auth::a_token_whose_subject_is_not_a_key_is_refused"]

A token whose `sub` is not a public key of the type `key_type` names, or whose `key_type` names no supported type, is refused with `auth token subject is not a valid public key`.

# `defra.auth.ml_dsa_key_reference`: ML-DSA-65 bearer tokens reference a configured key compactly

- **Parents:** ["defra.auth"]
- **Scenarios:** ["signature::ml_dsa::ml_dsa_bearer_authenticates_over_http"]

An ML-DSA-65 bearer token minted by `new_token` carries format version 2 and a `kid` in its protected header. The `kid` is the SHA-256 reference of the key type and public key; the token omits `sub` and `iss`, so an `Authorization` header for an ML-DSA-65 key with a `host:port` audience and no `authorized_account` stays within 5 KiB; a longer audience or an `authorized_account` adds its own length. The scenario runs over Rust HTTP; the other surfaces share `authenticate` and `verify_bearer`, which resolve the reference against the process's configured identities before verifying the signature: the resolved key type must match `key_type`, the key bytes must hash back to `kid`, and an unknown reference is refused with `invalid auth token`. Legacy self-contained ML-DSA-65 tokens with the hex public key in `sub` and matching `iss` still authenticate. Other key types keep their existing token format. A token minted for a receiver that cannot resolve an arbitrary client key, including CLI client tokens and P2P identity-challenge or management tokens, keeps the self-contained format. Moving remote CLI and P2P callers to the key reference, so they stop sending the full key, is tracked in #4726.

# `defra.auth.expiry`: An embedded caller's token bounds its requests too

- **Parents:** ["defra.auth"]
- **Scenarios:** ["remote_signer::registration_tests::a_bearer_token_identity_is_refused_once_its_token_expires"]

An FFI identity made from a bearer token (`defra_identity_new_from_bearer_token`) presents the token with each request, as an HTTP caller's is presented, and its requests carry the token's `exp`: a request made with it after the token expired is refused with `request authorization expired before dispatch`, as an HTTP request whose token expires before it runs is.

# `defra.auth.pg_session`: A Postgres-wire session lasts as long as its login token

- **Parents:** ["defra.auth"]
- **Scenarios:** ["a_session_ends_when_its_login_token_expires", "a_session_its_token_ends_drops_its_open_transaction", "a_login_that_ends_while_a_table_is_made_ends_the_session", "a_statement_carries_its_session_expiry_to_dispatch", "pg_compat::prepared::expired_describe_ends_the_session", "handler::auth::tests::startup_parameters_cannot_set_server_owned_session_state"]

An expired session also rejects `Describe` for a prepared statement or a bound portal with `FATAL`, SQLSTATE `28000`, `auth token has expired`. A session's identity is the one its login token proved: the startup parameters a client sends set only the standard connection settings (`user`, `database`, `application_name`, `client_encoding`, `options`, `DateStyle`, `IntervalStyle`, `TimeZone`, `extra_float_digits`, `search_path`, `standard_conforming_strings`, `bytea_output`), and nothing else a startup message carries is kept.

A Postgres-wire login checks its token like any other surface, then keeps the token's `exp` for the session. Every statement checks it first: a statement made at or after `exp` does not run, and the session ends with a `FATAL` error, SQLSTATE `28000`, `auth token has expired`, which closes the connection. A transaction the session had open is dropped with it, uncommitted, as a `ROLLBACK` would. A `CREATE TABLE` checks it again once it has made the table and before it commits, so a login that ended while the table was made ends the session there, and the statement keeps nothing. A statement made before `exp` carries it to the database as an HTTP request does: one that reaches dispatch at or after `exp`, after waiting on a collection lookup or a busy worker, is refused with `request authorization expired before dispatch`. A client that keeps a session open for long logs in with a token minted for as long as it needs (`defra.auth.token_command`). An anonymous session has no token and does not expire.

# `defra.auth.token_command`: `defradb identity token` prints a bearer token

- **Parents:** ["defra.auth"]
- **Scenarios:** ["a_printed_token_proves_its_identity_for_the_lifetime_asked_for", "a_lifetime_that_is_zero_or_not_a_duration_is_refused", "a_token_for_a_named_identity_proves_that_identity_for_the_url_given", "a_token_for_an_inline_identity_proves_that_identity_whatever_its_type"]

`defradb identity token --audience <url or host:port> (--name <keyring key> | --identity <key>)` prints a bearer token the key signs for that audience, for a client that sends its own token, such as psql's password for the Postgres-wire server, whose audience is its listen address. The token names the audience's host and port, lowercased, as the node checks it: `http://127.0.0.1:9181/` and `127.0.0.1:9181` mint the same audience. A named key is the keyring's, of whatever type it was made or imported as (secp256k1, Ed25519 or P-256): the token is that identity's, its DID the one `identity new` or `identity import` printed. An inline key, as every `--identity` flag takes it (`identity token`, `start`, `client`), is `<type>:<hex>` for a key of any type (`secp256r1:<hex>` from the `PrivateKey` and `KeyType` `identity new` prints), or hex: a bare key, typed by its length (32 bytes secp256k1, 64 Ed25519), or a typed key as `defradb keyring get` prints it. It is valid for 15 minutes unless `--token-lifetime` asks for another lifetime: whole seconds, or a whole number followed by `s`, `m`, `h` or `d`. A lifetime of zero, or one that is not such a number, is refused and prints no token. A lifetime longer than 24 hours is minted, with a warning on stderr that whoever holds the token acts as the identity until it expires. Tokens always expire: `exp` is a required claim, so there is no token without one.
