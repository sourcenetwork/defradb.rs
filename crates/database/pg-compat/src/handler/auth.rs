use std::fmt::Debug;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use futures::sink::{Sink, SinkExt};
use identity::auth::{Caller, Rejection};
use identity::Did;
use pgwire::api::auth::{
    finish_authentication, protocol_negotiation, DefaultServerParameterProvider, StartupHandler,
};
use pgwire::api::{ClientInfo, PgWireConnectionState, METADATA_USER};
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use pgwire::messages::startup::Authentication;
use pgwire::messages::{PgWireBackendMessage, PgWireFrontendMessage};
use tracing::{debug, warn};

/// The startup parameters a client may set: the standard ones of the
/// Postgres protocol, which name the user and the database and tune how
/// values are sent. The session's metadata also holds what the server keeps
/// for the session (its identity, its transaction and what it staged), under
/// keys no client may name, so nothing else a startup message carries is
/// kept.
const STARTUP_PARAMETERS: &[&str] = &[
    "user",
    "database",
    "application_name",
    "client_encoding",
    "options",
    "DateStyle",
    "IntervalStyle",
    "TimeZone",
    "extra_float_digits",
    "search_path",
    "standard_conforming_strings",
    "bytea_output",
];

/// Keep the standard startup parameters of `startup` in the session's
/// metadata, and no others. Names are compared as Postgres compares its
/// settings, ignoring case.
fn save_startup_parameters<C>(client: &mut C, startup: &pgwire::messages::startup::Startup)
where
    C: ClientInfo,
{
    let allowed = |name: &str| {
        STARTUP_PARAMETERS
            .iter()
            .any(|standard| standard.eq_ignore_ascii_case(name))
    };
    client.metadata_mut().extend(
        startup
            .parameters
            .iter()
            .filter(|(name, _)| allowed(name))
            .map(|(name, value)| (name.clone(), value.clone())),
    );
}

const IDENTITY_DID_KEY: &str = "identity_did";
/// The `exp` of the token a session logged in with, in Unix seconds.
const IDENTITY_EXPIRES_KEY: &str = "identity_expires_at";

/// Ends a session whose login token has expired: every statement checks it
/// first, so a session lives exactly as long as the token it logged in
/// with. An anonymous session has no token and never expires.
pub(super) fn ensure_session_live<C>(client: &C) -> PgWireResult<()>
where
    C: ClientInfo,
{
    let Some(expires_at) = client
        .metadata()
        .get(IDENTITY_EXPIRES_KEY)
        .and_then(|exp| exp.parse::<u64>().ok())
    else {
        return Ok(());
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |since| since.as_secs());
    match now < expires_at {
        true => Ok(()),
        false => Err(refused(Rejection::Expired)),
    }
}

/// The caller a session logged in as, with its login token's `exp`: each
/// statement acts as it and carries the `exp` to dispatch, so one that waits
/// past it runs nothing. `None` for an anonymous session.
pub(super) fn session_caller<C>(client: &C) -> Option<Caller>
where
    C: ClientInfo,
{
    let metadata = client.metadata();
    Some(Caller {
        did: Did::new(metadata.get(IDENTITY_DID_KEY)?).ok()?,
        expires_at: metadata.get(IDENTITY_EXPIRES_KEY)?.parse().ok()?,
    })
}

/// The FATAL error ending a login or session whose token is refused, with
/// the reason every surface gives for it (SQLSTATE `28000`, invalid
/// authorization).
fn refused<Reason>(rejection: Reason) -> PgWireError
where
    Reason: std::fmt::Display,
{
    PgWireError::UserError(Box::new(ErrorInfo::new(
        "FATAL".to_owned(),
        "28000".to_owned(),
        rejection.to_string(),
    )))
}

/// DID+JWT authentication handler for the PG wire protocol.
///
/// Username = DID string (e.g. `did:key:z6Mk...`), Password = signed JWT.
/// If username is empty or "anonymous", authentication is skipped.
pub struct DIDAuthHandler {
    audience: String,
}

impl DIDAuthHandler {
    pub fn new(audience: String) -> Self {
        Self { audience }
    }

    fn is_anonymous(user: Option<&str>) -> bool {
        match user {
            None => true,
            Some(u) => u.is_empty() || u == "anonymous",
        }
    }
}

#[async_trait]
impl StartupHandler for DIDAuthHandler {
    async fn on_startup<C>(
        &self,
        client: &mut C,
        message: PgWireFrontendMessage,
    ) -> PgWireResult<()>
    where
        C: ClientInfo + Sink<PgWireBackendMessage> + Unpin + Send + Sync,
        C::Error: Debug,
        PgWireError: From<<C as Sink<PgWireBackendMessage>>::Error>,
    {
        match message {
            PgWireFrontendMessage::Startup(ref startup) => {
                protocol_negotiation(client, startup).await?;
                save_startup_parameters(client, startup);

                let user = client.metadata().get(METADATA_USER).cloned();
                if Self::is_anonymous(user.as_deref()) {
                    debug!("Anonymous PG connection, skipping auth");
                    finish_authentication(client, &DefaultServerParameterProvider::default())
                        .await?;
                } else {
                    debug!(
                        user = user.as_deref(),
                        "DID user connecting, requesting JWT"
                    );
                    client.set_state(PgWireConnectionState::AuthenticationInProgress);
                    client
                        .send(PgWireBackendMessage::Authentication(
                            Authentication::CleartextPassword,
                        ))
                        .await?;
                }
            }
            PgWireFrontendMessage::PasswordMessageFamily(pwd) => {
                let pwd = pwd.into_password()?;
                let jwt_str = &pwd.password;
                let user = client
                    .metadata()
                    .get(METADATA_USER)
                    .cloned()
                    .unwrap_or_default();

                // Only an HTTP bearer accepts a verify-only BLS12-381 key;
                // every other door, a Postgres password among them, refuses it.
                let caller = identity::auth::verify_bearer_signing_key_only(
                    jwt_str,
                    &[self.audience.as_str()],
                )
                .map_err(|rejection| {
                    warn!(reason = %rejection, user = %user, "JWT token refused");
                    refused(rejection)
                })?;
                let token_did = caller.did;

                if token_did.as_str() != user {
                    warn!(
                        jwt_did = token_did.as_str(),
                        username_did = %user,
                        "JWT issuer DID does not match provided username"
                    );
                    return Err(PgWireError::InvalidPassword(user));
                }

                debug!(did = token_did.as_str(), "PG auth successful");
                let metadata = client.metadata_mut();
                metadata.insert(IDENTITY_DID_KEY.to_string(), token_did.as_str().to_string());
                metadata.insert(
                    IDENTITY_EXPIRES_KEY.to_string(),
                    caller.expires_at.to_string(),
                );

                finish_authentication(client, &DefaultServerParameterProvider::default()).await?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use pgwire::api::auth::StartupHandler;
    use pgwire::api::{ClientInfo, METADATA_USER};
    use pgwire::error::PgWireError;
    use pgwire::messages::startup::{Password, PasswordMessageFamily};
    use pgwire::messages::PgWireFrontendMessage;

    use identity::Identity as _;

    use super::super::test_client::Client;
    use super::{session_caller, DIDAuthHandler, IDENTITY_DID_KEY, IDENTITY_EXPIRES_KEY};

    #[test]
    #[mantra_macros::req_test("defra.acp.bls_identity.other_verifiers")]
    fn a_bls_password_is_invalid() {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let audience = "postgres.example";
            let token = identity::testing::token(audience);
            let did = identity::from_token(token.as_bytes())
                .unwrap()
                .did()
                .unwrap();
            let mut client = Client::named(did.as_str());
            let handler = DIDAuthHandler::new(audience.to_string());
            let started = handler
                .on_startup(
                    &mut client,
                    PgWireFrontendMessage::PasswordMessageFamily(PasswordMessageFamily::Password(
                        Password::new(token),
                    )),
                )
                .await;
            // Refused like any other bad password, with the reason #3715
            // gives every refused login: FATAL 28000 and why.
            let Err(PgWireError::UserError(info)) = started else {
                panic!("a BLS password is refused");
            };
            assert_eq!(info.code, "28000");
            assert_eq!(info.severity, "FATAL");
            assert_eq!(
                info.message,
                "Bls12381 is not supported for identity operations"
            );
        })
        .unwrap();
    }

    /// A client cannot stage DDL, or claim a transaction, by naming them in
    /// its startup parameters: what a session has staged is only what its own
    /// statements registered.
    #[test]
    #[mantra_macros::req_test("defra.pg_compat.ddl_transaction")]
    fn a_startup_parameter_cannot_stage_ddl() {
        let edge = edge::testing::edge();
        edge.block_on(async {
            // From a client with no metadata, so the user below can only come
            // from the startup message.
            let mut client = Client::unnamed();
            let mut startup = pgwire::messages::startup::Startup::new();
            startup
                .parameters
                .insert(METADATA_USER.to_string(), "anonymous".to_string());
            startup
                .parameters
                .insert("txn_id".to_string(), "bogus".to_string());
            startup.parameters.insert(
                "staged_ddl".to_string(),
                r#"{"PrimaryKey":{"table_name":"Users","columns":["id"]}}"#.to_string(),
            );
            DIDAuthHandler::new("postgres.example".to_string())
                .on_startup(&mut client, PgWireFrontendMessage::Startup(startup))
                .await
                .unwrap();
            assert!(!client.metadata().contains_key("txn_id"));
            assert!(!client.metadata().contains_key("staged_ddl"));
        })
        .unwrap();
    }

    /// Startup parameters cannot set server-owned session state: only the
    /// standard ones are kept, whatever else the message names.
    #[test]
    #[mantra_macros::req_test("defra.auth.pg_session")]
    fn startup_parameters_cannot_set_server_owned_session_state() {
        let edge = edge::testing::edge();
        edge.block_on(async {
            let did = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
            // A control: these keys are what a completed login stores.
            let mut set = Client::named("set");
            set.metadata_mut()
                .insert(IDENTITY_DID_KEY.to_string(), did.to_string());
            set.metadata_mut()
                .insert(IDENTITY_EXPIRES_KEY.to_string(), "4102444800".to_string());
            assert!(session_caller(&set).is_some());

            // From a client with no metadata, so the user below can only come
            // from the startup message.
            let mut client = Client::unnamed();
            let mut startup = pgwire::messages::startup::Startup::new();
            for (name, value) in [
                (METADATA_USER, "anonymous"),
                ("application_name", "psql"),
                ("datestyle", "ISO, DMY"),
                (IDENTITY_DID_KEY, did),
                (IDENTITY_EXPIRES_KEY, "4102444800"),
                ("txn_id", "bogus"),
                ("staged_ddl", "{}"),
                ("anything_else", "x"),
            ] {
                startup
                    .parameters
                    .insert(name.to_string(), value.to_string());
            }
            DIDAuthHandler::new("postgres.example".to_string())
                .on_startup(&mut client, PgWireFrontendMessage::Startup(startup))
                .await
                .unwrap();
            let mut kept = client
                .metadata()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>();
            kept.sort_unstable();
            assert_eq!(kept, ["application_name", "datestyle", METADATA_USER]);
            assert_eq!(
                client.metadata().get(METADATA_USER).map(String::as_str),
                Some("anonymous")
            );
            assert!(session_caller(&client).is_none());
        })
        .unwrap();
    }
}
