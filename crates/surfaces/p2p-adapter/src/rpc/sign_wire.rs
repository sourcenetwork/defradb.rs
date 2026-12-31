//! The messages of a client-signing stream that no other stream has: the blocks
//! the target asks its caller to sign, and the caller's signatures for them.
//! `proofs/lean/P2pRpcFrame.lean` proves each one reads back as it was
//! written and refuses a field it does not know or gets twice.

use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;

/// The blocks of one wave, in the order their signatures must answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wave {
    /// Counted from 1 in the order the target sends the waves.
    pub wave: u64,
    pub blocks: Vec<ByteBuf>,
}

/// The caller's signatures for the blocks of the wave it names, one for each
/// block, in the wave's order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signatures {
    pub wave: u64,
    pub signatures: Vec<ByteBuf>,
}

/// What a caller sends on a stream after its call: the signatures of a
/// client-signing stream, or the pieces of an upload and its end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Ask {
    Signatures(Signatures),
    /// One piece of a backup the caller uploads.
    Chunk(ByteBuf),
    /// The upload's last piece was the previous message: only this makes it
    /// whole.
    End,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::frame::Reply;

    fn read<T>(bytes: &[u8]) -> defra_core::Result<T>
    where
        T: serde::de::DeserializeOwned,
    {
        defra_core::cbor::from_slice(bytes)
    }

    /// The target's wave and the caller's answer are written as
    /// `proofs/lean/P2pRpcFrame.lean` writes them: one field named after the
    /// kind, holding the number and the list of byte strings.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
    fn a_wave_and_its_answer_read_back_as_they_were_written() {
        let wave = Reply::Wave(Wave {
            wave: 2,
            blocks: vec![ByteBuf::from(vec![1, 2]), ByteBuf::from(vec![])],
        });
        let answer = Ask::Signatures(Signatures {
            wave: 2,
            signatures: vec![ByteBuf::from(vec![9; 64])],
        });
        let wave_bytes = defra_core::cbor::to_vec(&wave).unwrap();
        let answer_bytes = defra_core::cbor::to_vec(&answer).unwrap();
        assert_eq!(read::<Reply>(&wave_bytes).unwrap(), wave);
        assert_eq!(read::<Ask>(&answer_bytes).unwrap(), answer);
        // {"Wave": {"wave": 2, "blocks": [h'0102', h'']}}
        let mut expected = vec![0xa1, 0x64];
        expected.extend_from_slice(b"Wave");
        expected.extend_from_slice(&[0xa2, 0x64]);
        expected.extend_from_slice(b"wave");
        expected.extend_from_slice(&[0x02, 0x66]);
        expected.extend_from_slice(b"blocks");
        expected.extend_from_slice(&[0x82, 0x42, 0x01, 0x02, 0x40]);
        assert_eq!(wave_bytes, expected);
    }

    /// A message with a field it does not have, or one field twice, is refused,
    /// as the proof's reader refuses it.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.client_sign")]
    fn a_wave_with_a_foreign_or_repeated_field_is_refused() {
        let foreign: serde_json::Value =
            serde_json::from_str(r#"{"Wave":{"wave":1,"blocks":[],"signer":"node"}}"#).unwrap();
        assert!(read::<Reply>(&defra_core::cbor::to_vec(&foreign).unwrap()).is_err());
        // serde_json keeps one of two equal keys, so the repeat is CBOR written
        // by hand: {"Signatures": {"wave": 1, "wave": 2, "signatures": []}}.
        let mut repeated = vec![0xa1, 0x6a];
        repeated.extend_from_slice(b"Signatures");
        repeated.push(0xa3);
        for value in [1u8, 2] {
            repeated.push(0x64);
            repeated.extend_from_slice(b"wave");
            repeated.push(value);
        }
        repeated.push(0x6a);
        repeated.extend_from_slice(b"signatures");
        repeated.push(0x80);
        assert!(read::<Ask>(&repeated).is_err());
        let whole: serde_json::Value =
            serde_json::from_str(r#"{"Signatures":{"wave":1,"signatures":[]}}"#).unwrap();
        assert!(read::<Ask>(&defra_core::cbor::to_vec(&whole).unwrap()).is_ok());
    }
}
