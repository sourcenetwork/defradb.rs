use std::fmt::Debug;

use async_trait::async_trait;
use futures::sink::{Sink, SinkExt};
use pgwire::api::auth::{
    finish_authentication, protocol_negotiation, save_startup_parameters_to_metadata,
    DefaultServerParameterProvider, StartupHandler,
};
use pgwire::api::{ClientInfo, PgWireConnectionState, METADATA_USER};
use pgwire::error::{PgWireError, PgWireResult};
use pgwire::messages::startup::Authentication;
use pgwire::messages::{PgWireBackendMessage, PgWireFrontendMessage};
use tracing::{debug, warn};

use identity::Identity;

pub(super) const IDENTITY_DID_KEY: &str = "identity_did";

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
                save_startup_parameters_to_metadata(client, startup);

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

                let token_identity = identity::from_token(jwt_str.as_bytes()).map_err(|e| {
                    warn!(error = %e, user = %user, "JWT token parsing failed");
                    PgWireError::InvalidPassword(user.clone())
                })?;
                identity::refuse_verify_only_key(&token_identity).map_err(|e| {
                    warn!(error = %e, user = %user, "JWT key type is not a Postgres identity");
                    PgWireError::InvalidPassword(user.clone())
                })?;

                identity::verify_auth_token(&token_identity, &self.audience).map_err(|e| {
                    warn!(error = %e, user = %user, "JWT token verification failed");
                    PgWireError::InvalidPassword(user.clone())
                })?;

                let token_did = token_identity.did().map_err(|e| {
                    warn!(error = %e, user = %user, "DID extraction from JWT failed");
                    PgWireError::InvalidPassword(user.clone())
                })?;

                if token_did.as_str() != user {
                    warn!(
                        jwt_did = token_did.as_str(),
                        username_did = %user,
                        "JWT issuer DID does not match provided username"
                    );
                    return Err(PgWireError::InvalidPassword(user));
                }

                debug!(did = token_did.as_str(), "PG auth successful");
                client
                    .metadata_mut()
                    .insert(IDENTITY_DID_KEY.to_string(), token_did.as_str().to_string());

                finish_authentication(client, &DefaultServerParameterProvider::default()).await?;
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use futures::Sink;
    use pgwire::api::auth::StartupHandler;
    use pgwire::api::{ClientInfo, DefaultClient, PgWireConnectionState, METADATA_USER};
    use pgwire::error::PgWireError;
    use pgwire::messages::response::TransactionStatus;
    use pgwire::messages::startup::{Password, PasswordMessageFamily, SecretKey};
    use pgwire::messages::{PgWireBackendMessage, PgWireFrontendMessage, ProtocolVersion};
    use rustls::pki_types::CertificateDer;

    use identity::Identity as _;

    use super::DIDAuthHandler;

    /// A startup client whose sink accepts the messages a successful login sends.
    struct Client(DefaultClient<()>);

    impl Client {
        fn named(user: &str) -> Self {
            let mut client = Self(DefaultClient::new(
                SocketAddr::from(([127, 0, 0, 1], 0)),
                false,
            ));
            client
                .0
                .metadata
                .insert(METADATA_USER.to_string(), user.to_string());
            client
        }
    }

    impl Sink<PgWireBackendMessage> for Client {
        type Error = std::io::Error;

        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn start_send(self: Pin<&mut Self>, _: PgWireBackendMessage) -> Result<(), Self::Error> {
            Ok(())
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }

        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            Poll::Ready(Ok(()))
        }
    }

    impl ClientInfo for Client {
        fn socket_addr(&self) -> SocketAddr {
            self.0.socket_addr()
        }

        fn is_secure(&self) -> bool {
            self.0.is_secure()
        }

        fn protocol_version(&self) -> ProtocolVersion {
            self.0.protocol_version()
        }

        fn set_protocol_version(&mut self, version: ProtocolVersion) {
            self.0.set_protocol_version(version);
        }

        fn pid_and_secret_key(&self) -> (i32, SecretKey) {
            self.0.pid_and_secret_key()
        }

        fn set_pid_and_secret_key(&mut self, pid: i32, secret_key: SecretKey) {
            self.0.set_pid_and_secret_key(pid, secret_key);
        }

        fn state(&self) -> PgWireConnectionState {
            self.0.state()
        }

        fn set_state(&mut self, new_state: PgWireConnectionState) {
            self.0.set_state(new_state);
        }

        fn transaction_status(&self) -> TransactionStatus {
            self.0.transaction_status()
        }

        fn set_transaction_status(&mut self, new_status: TransactionStatus) {
            self.0.set_transaction_status(new_status);
        }

        fn metadata(&self) -> &std::collections::HashMap<String, String> {
            self.0.metadata()
        }

        fn metadata_mut(&mut self) -> &mut std::collections::HashMap<String, String> {
            self.0.metadata_mut()
        }

        fn sni_server_name(&self) -> Option<&str> {
            self.0.sni_server_name()
        }

        fn client_certificates<'a>(&self) -> Option<&[CertificateDer<'a>]> {
            None
        }
    }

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
            assert!(matches!(
                started,
                Err(PgWireError::InvalidPassword(user)) if user == did.as_str()
            ));
        })
        .unwrap();
    }
}
