use cid::Cid;
use rapidhash::RapidHashSet;

use crate::error::{Error, Result};
use crate::message::CarFetchRequest;

use super::{
    encode_car_header, read_varint, write_varint, write_varint_prefixed, CAR_MAX_REPLY_BYTES,
};

pub(crate) const MARKER: u8 = 0;
const CHUNK_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_BLOCK_BYTES: usize = 64 * 1024 * 1024;
const SINGLE_BLOCK_CAR_OVERHEAD: usize = 512;

pub(crate) fn frontier(request: &CarFetchRequest) -> RapidHashSet<Cid> {
    let named = if request.chunk_frontier.is_empty() {
        &request.wanted_cids
    } else {
        &request.chunk_frontier
    };
    named.iter().take(super::CAR_MAX_BLOCKS).copied().collect()
}

pub(crate) fn encode(root: &Cid, cid: &Cid, block: &[u8]) -> Result<Vec<u8>> {
    if !(CAR_MAX_REPLY_BYTES + 1..=MAX_BLOCK_BYTES).contains(&block.len()) {
        return Err(Error::Codec(
            "CAR block outside chunked transfer bounds".into(),
        ));
    }

    let mut prefix = Vec::new();
    let header = encode_car_header(&[*root], &[], false)?;
    write_varint_prefixed(&mut prefix, &header);
    let cid_bytes = cid.to_bytes();
    write_varint(&mut prefix, (cid_bytes.len() + block.len()) as u64);
    prefix.extend_from_slice(&cid_bytes);

    let size = prefix.len() + block.len();
    let frames = size.div_ceil(CHUNK_BYTES);
    let mut response = Vec::with_capacity(1 + size + (frames + 1) * 4);
    response.push(MARKER);
    response.extend_from_slice(&(size as u32).to_be_bytes());
    let (first, remaining) = block.split_at(CHUNK_BYTES - prefix.len());
    response.extend_from_slice(&(CHUNK_BYTES as u32).to_be_bytes());
    response.extend_from_slice(&prefix);
    response.extend_from_slice(first);
    for chunk in remaining.chunks(CHUNK_BYTES) {
        response.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        response.extend_from_slice(chunk);
    }
    Ok(response)
}

pub(crate) fn take_held(held: &mut &[u8], buf: &mut [u8]) -> Option<usize> {
    if held.is_empty() {
        return None;
    }
    let n = buf.len().min(held.len());
    buf[..n].copy_from_slice(&held[..n]);
    *held = &held[n..];
    Some(n)
}

enum Phase {
    Size,
    Length,
    Payload { end: usize },
    End,
}

pub(crate) struct Reader {
    phase: Phase,
    prefix: [u8; 4],
    prefix_used: usize,
    payload: Vec<u8>,
    filled: usize,
}

impl Reader {
    pub(crate) fn new() -> Self {
        Self {
            phase: Phase::Size,
            prefix: [0; 4],
            prefix_used: 0,
            payload: Vec::new(),
            filled: 0,
        }
    }

    pub(crate) fn buffer(&mut self) -> &mut [u8] {
        match self.phase {
            Phase::Size | Phase::Length => &mut self.prefix[self.prefix_used..],
            Phase::Payload { end } => &mut self.payload[self.filled..end],
            Phase::End => &mut self.prefix[..1],
        }
    }

    pub(crate) fn received(&mut self, count: Option<usize>) -> Result<bool> {
        if matches!(self.phase, Phase::End) {
            return if count.is_none() {
                Ok(true)
            } else {
                Err(Error::Codec(
                    "trailing bytes after chunked CAR response".into(),
                ))
            };
        }
        let Some(count) = count.filter(|&n| n != 0) else {
            return Err(Error::Codec("truncated chunked CAR response".into()));
        };
        match self.phase {
            Phase::Size | Phase::Length => {
                self.prefix_used += count;
                if self.prefix_used == self.prefix.len() {
                    self.prefix_used = 0;
                    self.accept_prefix(u32::from_be_bytes(self.prefix) as usize)?;
                }
            }
            Phase::Payload { end } => {
                self.filled += count;
                if self.filled == end {
                    self.phase = if self.filled == self.payload.len() {
                        Phase::End
                    } else {
                        Phase::Length
                    };
                }
            }
            Phase::End => unreachable!(),
        }
        Ok(false)
    }

    fn accept_prefix(&mut self, length: usize) -> Result<()> {
        if matches!(self.phase, Phase::Size) {
            if !(CAR_MAX_REPLY_BYTES + 1..=MAX_BLOCK_BYTES + SINGLE_BLOCK_CAR_OVERHEAD)
                .contains(&length)
            {
                return Err(Error::Codec(
                    "chunked CAR response exceeds transfer bounds".into(),
                ));
            }
            self.payload.resize(length, 0);
            self.phase = Phase::Length;
        } else {
            let expected = (self.payload.len() - self.filled).min(CHUNK_BYTES);
            if length != expected {
                return Err(Error::Codec("invalid chunked CAR frame length".into()));
            }
            self.phase = Phase::Payload {
                end: self.filled + length,
            };
        }
        Ok(())
    }

    pub(crate) fn finish(self, request: &CarFetchRequest) -> Result<Vec<u8>> {
        check_single_block(request, &self.payload)?;
        Ok(self.payload)
    }
}

fn check_single_block(request: &CarFetchRequest, mut payload: &[u8]) -> Result<()> {
    let invalid = || Error::Codec("chunked CAR response must contain one oversized block".into());
    let header_size = usize::try_from(read_varint(&mut payload)?).map_err(|_| invalid())?;
    if header_size > SINGLE_BLOCK_CAR_OVERHEAD {
        return Err(invalid());
    }
    let (header, mut section) = payload.split_at_checked(header_size).ok_or_else(invalid)?;
    if super::decode_car_header(header)?.as_slice() != [request.root_cid] {
        return Err(invalid());
    }
    let size = usize::try_from(read_varint(&mut section)?).map_err(|_| invalid())?;
    if section.len() != size {
        return Err(invalid());
    }
    let cid = Cid::read_bytes(&mut section).map_err(|_| invalid())?;
    if !frontier(request).contains(&cid)
        || !(CAR_MAX_REPLY_BYTES + 1..=MAX_BLOCK_BYTES).contains(&section.len())
    {
        return Err(invalid());
    }
    blockstore::verify_block_cid(&cid, section)
        .map_err(|error| crate::error::blockstore_verify_to_p2p(error, &cid))
}

#[cfg(test)]
mod tests {
    use multihash_codetable::{Code, MultihashDigest};

    use super::*;

    fn from_wire(request: &CarFetchRequest, mut wire: &[u8]) -> Result<Vec<u8>> {
        let mut reader = Reader::new();
        loop {
            let count = take_held(&mut wire, reader.buffer());
            if reader.received(count)? {
                return reader.finish(request);
            }
        }
    }

    #[test]
    fn chunked_car_reassembles_only_the_requested_block() {
        let data = vec![42; CAR_MAX_REPLY_BYTES + 1];
        let cid = Cid::new_v1(0x55, Code::Sha2_256.digest(&data));
        let root = Cid::new_v1(0x71, Code::Sha2_256.digest(b"root"));
        let request = CarFetchRequest::selective_blocks(root, vec![cid]);
        let mut wire = encode(&root, &cid, &data).unwrap();
        assert_eq!(wire[0], MARKER);
        let car = from_wire(&request, &wire[1..]).unwrap();
        let (roots, blocks) = super::super::decode_car(&car).unwrap();
        assert_eq!(roots, [root]);
        assert_eq!(blocks, [(cid, data)]);
        drop(car);
        drop(blocks);

        let unrelated = CarFetchRequest::full_dag(root);
        assert!(from_wire(&unrelated, &wire[1..]).is_err());
        *wire.last_mut().unwrap() ^= 1;
        assert!(from_wire(&request, &wire[1..]).is_err());
    }

    #[test]
    fn chunked_car_refuses_a_body_above_the_cap_before_reading_it() {
        let root = Cid::new_v1(0x71, Code::Sha2_256.digest(b"root"));
        let request = CarFetchRequest::full_dag(root);
        let header = ((MAX_BLOCK_BYTES + SINGLE_BLOCK_CAR_OVERHEAD + 1) as u32).to_be_bytes();
        assert!(matches!(
            from_wire(&request, &header),
            Err(Error::Codec(error)) if error == "chunked CAR response exceeds transfer bounds"
        ));
    }
}
