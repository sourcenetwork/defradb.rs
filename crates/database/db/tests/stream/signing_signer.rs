use std::sync::Arc;

use crypto::PrivateKey;
use defra_core::signing::RemoteSigner;
use futures::StreamExt;

use super::SessionSigner;
use crate::stream::signing::SigningWaveError;

#[test]
fn the_connection_signer_answers_with_the_session_verdict() {
    edge::testing::edge()
        .block_on(async {
            let private = crypto::generate_ed25519().unwrap();
            let public = crypto::public_key_from_string(
                crypto::KeyType::Ed25519,
                &hex::encode(private.public_key().raw()),
            )
            .unwrap();
            let (signer, mut requests) = SessionSigner::new(Arc::from(public));
            let payloads: Vec<Arc<[u8]>> =
                vec![Arc::from(b"one".as_slice()), Arc::from(b"two".as_slice())];
            let (answers, ()) = futures::join!(signer.sign_batch(payloads.clone(), None), async {
                let wave = requests.next().await.unwrap();
                let signatures = wave
                    .payloads
                    .iter()
                    .map(|bytes| private.sign(bytes).unwrap())
                    .collect::<Vec<_>>();
                wave.answer.send(Ok(signatures)).unwrap();
            });
            assert!(answers.iter().all(Result::is_ok));
            let (answers, ()) = futures::join!(signer.sign_batch(payloads, None), async {
                let wave = requests.next().await.unwrap();
                wave.answer
                    .send(Err(SigningWaveError::Resigned { wave: 1 }))
                    .unwrap();
            });
            for answer in answers {
                assert_eq!(
                    answer.unwrap_err().to_string(),
                    "signing wave 1 was already signed"
                );
            }
        })
        .unwrap();
}
