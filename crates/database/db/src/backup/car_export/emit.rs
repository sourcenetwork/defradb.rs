//! Where a compaction writes its file, a piece at a time: the CLI spools it to
//! a temporary file and renames it, a test to memory.

/// A sink a compaction writes to, and the chain body a client spools.
#[async_trait::async_trait]
pub trait Emit: Send {
    /// Writes the next piece of the file.
    async fn write(&mut self, chunk: &[u8]) -> crate::Result<()>;
}
