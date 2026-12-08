use std::sync::Arc;

use defra_core::signing::{RemoteSigner, SignFailure, SigningAuthorization};
use defra_core::thread_bounds::MaybeBoxFuture;
use futures::channel::{mpsc, oneshot};
use futures::SinkExt;

use super::SigningWaveError;

/// One wave the session asks the client to sign. The session's
/// [`SigningWaves`](super::waves::SigningWaves) verifies the answer before it
/// is sent back.
pub(crate) struct Wave {
    pub(crate) payloads: Vec<Arc<[u8]>>,
    pub(crate) answer: oneshot::Sender<Result<Vec<Vec<u8>>, SigningWaveError>>,
}

/// One signer belongs to one session and never consults the DID registry.
/// It keeps the session key's DID, not the key, so it stays `Send + Sync` on
/// wasm32, where a key is neither.
pub(crate) struct SessionSigner {
    did: Option<String>,
    requests: mpsc::Sender<Wave>,
}

impl SessionSigner {
    /// The signer for the session of `public`, and the waves it asks for.
    pub(crate) fn new(public: Arc<dyn crypto::PublicKey>) -> (Self, mpsc::Receiver<Wave>) {
        let (requests, receiver) = mpsc::channel(0);
        let did = public.did().ok();
        (Self { did, requests }, receiver)
    }
}

impl RemoteSigner for SessionSigner {
    fn uses_caller_key(&self, caller: &str) -> bool {
        self.did.as_deref() == Some(caller)
    }

    fn sign_sync(&self, _: &[u8], _: Option<&SigningAuthorization>) -> defra_core::Result<Vec<u8>> {
        Err(defra_core::Error::RemoteSigning(
            "connection signing requires asynchronous preparation".to_owned(),
        ))
    }

    fn sign_batch(
        &self,
        payloads: Vec<Arc<[u8]>>,
        _: Option<SigningAuthorization>,
    ) -> MaybeBoxFuture<'static, Vec<defra_core::Result<Vec<u8>>>> {
        let mut requests = self.requests.clone();
        Box::pin(async move {
            let count = payloads.len();
            let (answer, received) = oneshot::channel();
            if requests.send(Wave { payloads, answer }).await.is_err() {
                return failed_wave(SignFailure::refused("signing connection closed"), count);
            }
            match received.await {
                Ok(Ok(signatures)) if signatures.len() == count => {
                    signatures.into_iter().map(Ok).collect()
                }
                Ok(Err(refused)) => failed_wave(SignFailure::refused(refused.to_string()), count),
                _ => failed_wave(SignFailure::refused("invalid signing response"), count),
            }
        })
    }
}

fn failed_wave(failure: SignFailure, count: usize) -> Vec<defra_core::Result<Vec<u8>>> {
    std::iter::repeat_n(Err(failure), count)
        .map(|result| result.map_err(defra_core::Error::from))
        .collect()
}

#[cfg(test)]
#[path = "../../../tests/stream/signing_signer.rs"]
mod tests;
