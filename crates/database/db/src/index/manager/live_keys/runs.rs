//! Only encoded keys cross the scratch I/O boundary, never a transaction.
//! One run per occupied bit of the batch count bounds open files and merge depth.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};

use storage::corekv::Result;
use zeroize::Zeroizing;

use super::MAX_DEFERRED_OVERLAY_DOCS;

pub(super) const PAGE_BYTES: usize = 1024 * 1024;
type Batch = BTreeSet<Vec<u8>>;

#[derive(Default)]
pub(super) struct Runs {
    levels: Vec<Option<Run>>,
    output: Option<Run>,
}

impl Runs {
    pub(super) fn started(&self) -> bool {
        !self.levels.is_empty()
    }

    pub(super) async fn push(&mut self, keys: Batch, reverse: bool) -> Result<()> {
        let mut levels = std::mem::take(&mut self.levels);
        self.levels = scratch(move || {
            let mut run = Run::sorted(keys, reverse)?;
            for level in &mut levels {
                let Some(other) = level.take() else {
                    *level = Some(run);
                    return Ok::<_, io::Error>(levels);
                };
                run = run.merge(other, reverse)?;
            }
            levels.push(Some(run));
            Ok(levels)
        })
        .await?;
        Ok(())
    }

    pub(super) async fn finish(&mut self, keys: Batch, reverse: bool) -> Result<()> {
        let levels = std::mem::take(&mut self.levels);
        self.output = Some(
            scratch(move || {
                let tail = Run::sorted(keys, reverse)?;
                levels
                    .into_iter()
                    .flatten()
                    .try_fold(tail, |run, other| run.merge(other, reverse))
            })
            .await?,
        );
        Ok(())
    }

    pub(super) async fn page(&mut self) -> Result<Batch> {
        let Some(mut run) = self.output.take() else {
            return Ok(Batch::new());
        };
        let (rest, keys) = scratch(move || {
            let mut keys = Batch::new();
            let mut bytes = 0;
            while keys.len() < MAX_DEFERRED_OVERLAY_DOCS {
                let Some(key) = run.peek()? else { break };
                if !keys.is_empty() && bytes + key.len() > PAGE_BYTES {
                    break;
                }
                bytes += key.len();
                keys.insert(run.head.take().unwrap());
            }
            Ok::<_, io::Error>((
                (run.remaining != 0 || run.head.is_some()).then_some(run),
                keys,
            ))
        })
        .await?;
        self.output = rest;
        Ok(keys)
    }

    pub(super) async fn clear(&mut self) -> Result<()> {
        if self.started() || self.output.is_some() {
            let files = std::mem::take(self);
            scratch(move || {
                drop(files);
                Ok(())
            })
            .await?;
        }
        Ok(())
    }
}

async fn scratch<F, T>(job: F) -> Result<T>
where
    F: workers::ValueFactory<io::Result<T>> + Send + 'static,
    T: Send + 'static,
{
    match workers::default_pool() {
        Ok(pool) => Ok(pool.spawn_blocking(job).await?.await??),
        Err(workers::Error::OnWorker) => Ok(job()?),
        Err(error) => Err(error.into()),
    }
}

struct Run {
    file: BufReader<File>,
    secret: Zeroizing<Vec<u8>>,
    remaining: usize,
    position: usize,
    largest: usize,
    head: Option<Vec<u8>>,
}

impl Run {
    fn sorted(keys: Batch, reverse: bool) -> io::Result<Self> {
        let mut writer = Writer::new()?;
        if reverse {
            for key in keys.into_iter().rev() {
                writer.put(&key)?;
            }
        } else {
            for key in keys {
                writer.put(&key)?;
            }
        }
        writer.finish()
    }

    fn peek(&mut self) -> io::Result<Option<&[u8]>> {
        if self.head.is_none() && self.remaining > 0 {
            let mut len = [0; 8];
            self.file.read_exact(&mut len)?;
            let len = u64::from_le_bytes(len);
            if len > self.largest as u64 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut ciphertext = vec![0; len as usize];
            self.file.read_exact(&mut ciphertext)?;
            self.remaining -= 1;
            self.head = Some(
                crypto::decrypt_aes(
                    None,
                    &ciphertext,
                    &self.secret,
                    &self.position.to_le_bytes(),
                )
                .map_err(io::Error::other)?,
            );
            self.position += 1;
        }
        Ok(self.head.as_deref())
    }

    fn merge(mut self, mut other: Self, reverse: bool) -> io::Result<Self> {
        let mut writer = Writer::new()?;
        loop {
            let left = match (self.peek()?, other.peek()?) {
                (None, None) => break,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (Some(a), Some(b)) if a == b => {
                    other.head = None;
                    true
                }
                (Some(a), Some(b)) => (a < b) != reverse,
            };
            let next = if left { &mut self } else { &mut other };
            writer.put(&next.head.take().unwrap())?;
        }
        writer.finish()
    }
}

struct Writer {
    file: BufWriter<File>,
    secret: Zeroizing<Vec<u8>>,
    count: usize,
    largest: usize,
}

impl Writer {
    fn new() -> io::Result<Self> {
        Ok(Self {
            file: BufWriter::new(tempfile::tempfile()?),
            secret: Zeroizing::new(crypto::generate_aes256().map_err(io::Error::other)?),
            count: 0,
            largest: 0,
        })
    }

    fn put(&mut self, key: &[u8]) -> io::Result<()> {
        let (ciphertext, _) =
            crypto::encrypt_aes(key, &self.secret, &self.count.to_le_bytes(), true)
                .map_err(io::Error::other)?;
        self.largest = self.largest.max(ciphertext.len());
        self.file
            .write_all(&(ciphertext.len() as u64).to_le_bytes())?;
        self.file.write_all(&ciphertext)?;
        self.count += 1;
        Ok(())
    }

    fn finish(self) -> io::Result<Run> {
        let mut file = self.file.into_inner().map_err(|err| err.into_error())?;
        file.rewind()?;
        Ok(Run {
            file: BufReader::new(file),
            secret: self.secret,
            position: 0,
            remaining: self.count,
            largest: self.largest,
            head: None,
        })
    }
}
