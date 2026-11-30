//! Engine-neutral storage sizing for the regolith backend.

use crate::corekv::{Error, Result};

use super::config::RegolithStoreOptions;

/// The sizing profile used before any explicit tuning is applied.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreProfile {
    /// A server-sized store.
    #[default]
    Server,
    /// A store for a small embedded host.
    Embedded,
    /// A store for a browser or wasi module.
    Wasm,
}

impl StoreProfile {
    /// The stable spelling used by the CLI and config file.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Embedded => "embedded",
            Self::Wasm => "wasm",
        }
    }
}

impl std::fmt::Display for StoreProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The smallest store memory budget accepted by [`StoreTuning`].
pub const MIN_STORE_MEMORY_BUDGET: u64 = 16 * 1024 * 1024;

const MAX_WRITE_BUFFER: u64 = 64 * 1024 * 1024;
const MIN_SHARD_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SHARD_BITS: u32 = 6;

/// How one store memory budget is divided between its largest residents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryBudget {
    /// Bytes available to the block cache, including cached table metadata.
    pub block_cache_bytes: u64,
    /// Bytes in one write buffer.
    pub write_buffer_bytes: u64,
    /// Base-2 log of the block-cache shard count.
    pub shard_bits: u32,
}

impl MemoryBudget {
    /// Divide `bytes` with half for reads and one sixteenth of the total for
    /// each write buffer. The budget accounting reserves six write buffers.
    pub fn of(bytes: u64) -> Self {
        let block_cache_bytes = bytes / 2;
        let write_buffer_bytes = (bytes / 16).min(MAX_WRITE_BUFFER);
        Self {
            block_cache_bytes,
            write_buffer_bytes,
            shard_bits: shard_bits(block_cache_bytes),
        }
    }
}

fn shard_bits(block_cache_bytes: u64) -> u32 {
    if block_cache_bytes == 0 {
        return 0;
    }
    let shards = (block_cache_bytes / MIN_SHARD_BYTES).max(1);
    shards.ilog2().min(MAX_SHARD_BITS)
}

/// The engine-neutral subset of store sizing exposed to embedders and the CLI.
///
/// Unset fields keep the selected [`StoreProfile`]'s value. A memory budget is
/// applied before explicit block-cache and write-buffer overrides, so a caller
/// can start from a total and adjust one part. Explicit overrides are still
/// validated against the budget when one is set.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreTuning {
    /// Total bytes for the block cache and six reserved write buffers.
    pub memory_budget_bytes: Option<u64>,
    /// An explicit block-cache size in bytes. Zero disables the cache.
    pub block_cache_bytes: Option<u64>,
    /// An explicit size for one write buffer in bytes.
    pub write_buffer_bytes: Option<u64>,
}

impl StoreTuning {
    /// Set the total memory budget in bytes.
    pub fn with_memory_budget_bytes(mut self, bytes: u64) -> Self {
        self.memory_budget_bytes = Some(bytes);
        self
    }

    /// Override the block-cache size in bytes. Zero disables the cache.
    pub fn with_block_cache_bytes(mut self, bytes: u64) -> Self {
        self.block_cache_bytes = Some(bytes);
        self
    }

    /// Override the size of one write buffer in bytes.
    pub fn with_write_buffer_bytes(mut self, bytes: u64) -> Self {
        self.write_buffer_bytes = Some(bytes);
        self
    }

    /// Whether no tuning field is set.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Reject values that cannot produce a usable store.
    pub fn validate(self) -> Result<()> {
        if let Some(bytes) = self.memory_budget_bytes {
            if bytes < MIN_STORE_MEMORY_BUDGET {
                return Err(Error::InvalidStoreTuning(format!(
                    "store memory budget {bytes} bytes is below the minimum of \
                     {MIN_STORE_MEMORY_BUDGET} bytes"
                )));
            }
            usize::try_from(bytes).map_err(|_| {
                Error::InvalidStoreTuning(format!(
                    "store memory budget {bytes} bytes exceeds this platform's addressable size"
                ))
            })?;
        }

        if let Some(bytes) = self.block_cache_bytes {
            usize::try_from(bytes).map_err(|_| {
                Error::InvalidStoreTuning(format!(
                    "store block cache size {bytes} bytes exceeds this platform's addressable size"
                ))
            })?;
        }

        if let Some(bytes) = self.write_buffer_bytes {
            if bytes == 0 {
                return Err(Error::InvalidStoreTuning(
                    "store write buffer size must be greater than 0 bytes".into(),
                ));
            }
            usize::try_from(bytes).map_err(|_| {
                Error::InvalidStoreTuning(format!(
                    "store write buffer size {bytes} bytes exceeds this platform's addressable size"
                ))
            })?;
        }

        if let Some(budget) = self.memory_budget_bytes {
            let divided = MemoryBudget::of(budget);
            let cache = self.block_cache_bytes.unwrap_or(divided.block_cache_bytes);
            let write = self
                .write_buffer_bytes
                .unwrap_or(divided.write_buffer_bytes);
            let reserved = u128::from(cache) + 6 * u128::from(write);
            if reserved > u128::from(budget) {
                return Err(Error::InvalidStoreTuning(format!(
                    "store memory budget {budget} bytes cannot hold a {cache}-byte block cache \
                     and six {write}-byte write buffers"
                )));
            }
        }

        Ok(())
    }

    /// Apply these settings over `options`.
    pub fn apply_over(self, mut options: RegolithStoreOptions) -> Result<RegolithStoreOptions> {
        self.validate()?;

        if let Some(bytes) = self.memory_budget_bytes {
            let budget = MemoryBudget::of(bytes);
            options.engine = options
                .engine
                .block_cache_size(budget.block_cache_bytes as usize)
                .block_cache_num_shard_bits(budget.shard_bits)
                .write_buffer_size(budget.write_buffer_bytes as usize)
                .max_write_buffer_number(2)
                .cache_index_and_filter_blocks(true);
        }

        if let Some(bytes) = self.block_cache_bytes {
            options.engine = options
                .engine
                .block_cache_size(bytes as usize)
                .block_cache_num_shard_bits(shard_bits(bytes));
        }

        if let Some(bytes) = self.write_buffer_bytes {
            options.engine = options.engine.write_buffer_size(bytes as usize);
        }

        Ok(options)
    }

    /// Build the options for `profile`, then apply these settings.
    pub fn options_for_profile(self, profile: StoreProfile) -> Result<RegolithStoreOptions> {
        let options = match profile {
            StoreProfile::Server => RegolithStoreOptions::default(),
            StoreProfile::Embedded => RegolithStoreOptions::embedded(),
            StoreProfile::Wasm => RegolithStoreOptions::wasm(),
        };
        self.apply_over(options)
    }

    /// Apply these settings to the in-memory preset.
    pub fn memory_options(self) -> Result<RegolithStoreOptions> {
        self.apply_over(RegolithStoreOptions::memory())
    }
}

impl RegolithStoreOptions {
    /// Bound the engine's block cache and write buffers by `bytes`, using the
    /// default division from [`MemoryBudget::of`].
    pub fn with_memory_budget(self, bytes: u64) -> Result<Self> {
        StoreTuning::default()
            .with_memory_budget_bytes(bytes)
            .apply_over(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_keep_their_defaults_without_tuning() {
        let server = StoreTuning::default()
            .options_for_profile(StoreProfile::Server)
            .unwrap();
        let embedded = StoreTuning::default()
            .options_for_profile(StoreProfile::Embedded)
            .unwrap();
        let wasm = StoreTuning::default()
            .options_for_profile(StoreProfile::Wasm)
            .unwrap();

        assert_eq!(server.engine.get_write_buffer_size(), 64 * 1024 * 1024);
        assert_eq!(server.engine.get_block_cache_size(), 512 * 1024 * 1024);
        assert_eq!(embedded.engine.get_write_buffer_size(), 256 * 1024);
        assert_eq!(embedded.engine.get_block_cache_size(), 0);
        assert_eq!(wasm.engine.get_write_buffer_size(), 1024 * 1024);
        assert_eq!(wasm.engine.get_block_cache_size(), 1024 * 1024);
    }

    #[test]
    fn a_memory_budget_bounds_cache_and_write_buffers() {
        let options = StoreTuning::default()
            .with_memory_budget_bytes(256 * 1024 * 1024)
            .options_for_profile(StoreProfile::Server)
            .unwrap();

        assert_eq!(options.engine.get_block_cache_size(), 128 * 1024 * 1024);
        assert_eq!(options.engine.get_write_buffer_size(), 16 * 1024 * 1024);
        assert_eq!(options.engine.get_max_write_buffer_number(), 2);
        assert!(options.engine.get_cache_index_and_filter_blocks());
    }

    #[test]
    fn explicit_sizes_override_the_budget_division() {
        let options = StoreTuning::default()
            .with_memory_budget_bytes(256 * 1024 * 1024)
            .with_block_cache_bytes(32 * 1024 * 1024)
            .with_write_buffer_bytes(24 * 1024 * 1024)
            .options_for_profile(StoreProfile::Server)
            .unwrap();

        assert_eq!(options.engine.get_block_cache_size(), 32 * 1024 * 1024);
        assert_eq!(options.engine.get_write_buffer_size(), 24 * 1024 * 1024);
    }

    #[test]
    fn budget_validation_names_the_refused_value() {
        let error = StoreTuning::default()
            .with_memory_budget_bytes(MIN_STORE_MEMORY_BUDGET - 1)
            .validate()
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "store memory budget 16777215 bytes is below the minimum of 16777216 bytes"
        );

        let error = StoreTuning::default()
            .with_memory_budget_bytes(MIN_STORE_MEMORY_BUDGET)
            .with_block_cache_bytes(12 * 1024 * 1024)
            .with_write_buffer_bytes(1024 * 1024)
            .validate()
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "store memory budget 16777216 bytes cannot hold a 12582912-byte block cache and six \
             1048576-byte write buffers"
        );
    }

    #[test]
    fn zero_is_a_valid_block_cache_override_but_not_a_write_buffer() {
        StoreTuning::default()
            .with_block_cache_bytes(0)
            .validate()
            .unwrap();

        let error = StoreTuning::default()
            .with_write_buffer_bytes(0)
            .validate()
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "store write buffer size must be greater than 0 bytes"
        );
    }
}
