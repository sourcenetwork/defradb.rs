use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use cid::Cid;
use futures::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use prost::Message;
use rapidhash::RapidHashSet;

use crate::handler_error::BitswapHandlerError;
use crate::message::BitswapMessage;

const MAX_TRANSFER: usize = 65 * 1024 * 1024;
const MAX_BLOCKS: usize = 4096;
const MAX_CID_BYTES: usize = 96;
const CHUNK: usize = 1024 * 1024;
type TransferResult<T> = Result<T, BitswapHandlerError>;

#[derive(Clone, Debug, Default)]
pub(crate) struct ReceiveBudget(Arc<AtomicUsize>);

struct Reservation {
    budget: ReceiveBudget,
    size: usize,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.budget.0.fetch_sub(self.size, Ordering::AcqRel);
    }
}

struct Received {
    payload: Vec<u8>,
    _reservation: Reservation,
}

impl AsRef<[u8]> for Received {
    fn as_ref(&self) -> &[u8] {
        &self.payload
    }
}

impl ReceiveBudget {
    fn reserve(&self, size: usize) -> TransferResult<Reservation> {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_add(size)
                    .filter(|&total| total <= MAX_TRANSFER)
            })
            .map_err(|_| BitswapHandlerError::ChunkedBudgetExhausted)?;
        Ok(Reservation {
            budget: self.clone(),
            size,
        })
    }
}

fn frame_limit(max_message: usize) -> TransferResult<usize> {
    max_message
        .checked_sub(size_of::<u32>())
        .filter(|&payload| payload > 0)
        .map(|payload| payload.min(CHUNK))
        .ok_or(BitswapHandlerError::MaxTransmissionSize)
}

pub(crate) async fn write<S>(
    stream: &mut S,
    message: BitswapMessage,
    max_message: usize,
) -> TransferResult<()>
where
    S: AsyncWrite + Unpin,
{
    let frame = frame_limit(max_message)?;
    let proto = message.encode_as_proto_v1()?;
    let size = proto.encoded_len();
    if size > MAX_TRANSFER || message.blocks_len() > MAX_BLOCKS {
        return Err(BitswapHandlerError::MaxTransmissionSize);
    }
    let payload = proto.encode_to_vec();
    stream.write_all(&(size as u32).to_be_bytes()).await?;
    stream
        .write_all(&(message.blocks_len() as u32).to_be_bytes())
        .await?;
    for block in message.blocks() {
        let cid = block.cid().to_bytes();
        stream.write_all(&[cid.len() as u8]).await?;
        stream.write_all(&cid).await?;
    }
    for chunk in payload.chunks(frame) {
        stream
            .write_all(&(chunk.len() as u32).to_be_bytes())
            .await?;
        stream.write_all(chunk).await?;
    }
    stream.close().await?;
    Ok(())
}

async fn read_size<S>(stream: &mut S) -> TransferResult<usize>
where
    S: AsyncRead + Unpin,
{
    let mut length = [0; 4];
    stream.read_exact(&mut length).await?;
    Ok(u32::from_be_bytes(length) as usize)
}

pub(crate) async fn read<S>(
    stream: &mut S,
    budget: &ReceiveBudget,
    max_message: usize,
) -> TransferResult<BitswapMessage>
where
    S: AsyncRead + Unpin,
{
    let frame = frame_limit(max_message)?;
    let size = read_size(stream).await?;
    if size <= max_message.saturating_sub(128) || size > MAX_TRANSFER {
        return Err(BitswapHandlerError::MaxTransmissionSize);
    }
    let reservation = budget.reserve(size)?;
    let count = read_size(stream).await?;
    if !(1..=MAX_BLOCKS).contains(&count) {
        return Err(BitswapHandlerError::InvalidChunkedMessage);
    }
    let mut expected = RapidHashSet::default();
    let mut cid_bytes = [0; MAX_CID_BYTES];
    for _ in 0..count {
        let mut length = [0];
        stream.read_exact(&mut length).await?;
        let cid_bytes = cid_bytes
            .get_mut(..usize::from(length[0]))
            .ok_or(BitswapHandlerError::InvalidChunkedMessage)?;
        stream.read_exact(cid_bytes).await?;
        let cid =
            Cid::try_from(&*cid_bytes).map_err(|_| BitswapHandlerError::InvalidChunkedMessage)?;
        if !expected.insert(cid) {
            return Err(BitswapHandlerError::InvalidChunkedMessage);
        }
    }
    let mut payload = vec![0; size];
    for chunk in payload.chunks_mut(frame) {
        if read_size(stream).await? != chunk.len() {
            return Err(BitswapHandlerError::InvalidChunkedMessage);
        }
        stream.read_exact(chunk).await?;
    }
    let mut trailing = [0];
    if stream.read(&mut trailing).await? != 0 {
        return Err(BitswapHandlerError::InvalidChunkedMessage);
    }
    // Protobuf's Bytes fields keep the reservation while a block is queued.
    let message = BitswapMessage::try_from(Bytes::from_owner(Received {
        payload,
        _reservation: reservation,
    }))?;
    if message.blocks_len() != expected.len()
        || !message.blocks().all(|block| expected.contains(block.cid()))
        || message.wantlist().next().is_some()
    {
        return Err(BitswapHandlerError::InvalidChunkedMessage);
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use futures::io::Cursor;
    use multihash_codetable::{Code, MultihashDigest};

    use super::*;
    use crate::block::Block;

    #[nuclei::test]
    async fn retained_block_keeps_its_budget() {
        let data = Bytes::from(vec![42; CHUNK + 1]);
        let cid = Cid::new_v1(0x55, Code::Sha2_256.digest(&data));
        let mut message = BitswapMessage::new(false);
        message.add_block(Block::new(data, cid));
        let mut wire = Vec::new();
        write(&mut wire, message, CHUNK + 4).await.unwrap();

        let budget = ReceiveBudget::default();
        let decoded = read(&mut Cursor::new(wire.clone()), &budget, CHUNK + 4)
            .await
            .unwrap();
        assert_eq!(decoded.blocks().next().unwrap().cid(), &cid);
        assert!(budget.reserve(MAX_TRANSFER).is_err());
        drop(decoded);
        assert!(budget.reserve(MAX_TRANSFER).is_ok());

        *wire.last_mut().unwrap() ^= 1;
        assert!(matches!(
            read(&mut Cursor::new(wire), &budget, CHUNK + 4).await,
            Err(BitswapHandlerError::InvalidChunkedMessage)
        ));
    }

    #[nuclei::test]
    async fn oversize_is_rejected_from_the_length_alone() {
        let budget = ReceiveBudget::default();
        let header = ((MAX_TRANSFER + 1) as u32).to_be_bytes();
        assert!(matches!(
            read(&mut Cursor::new(header), &budget, CHUNK + 4).await,
            Err(BitswapHandlerError::MaxTransmissionSize)
        ));
        assert!(budget.reserve(MAX_TRANSFER).is_ok());
    }
}
