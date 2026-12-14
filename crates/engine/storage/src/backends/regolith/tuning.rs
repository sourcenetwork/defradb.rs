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

/// The write buffers a budgeted store may hold before writes stall,
/// regolith's `max_write_buffer_number`, which a budget pins.
pub const BUDGET_WRITE_BUFFERS: u64 = 2;

/// The memory regolith's memtables may take, from its `Options` docs ("Why
/// the memtable term stays flat"): at most `2 * M` memtables at once, each
/// arena holding at most `W + c`, and a recycling pool parking at most
/// `M * W`, for `M` write buffers of `W` bytes and arena chunks of at most
/// `c` bytes. The bound holds for entries no larger than a chunk; regolith
/// gives a larger entry its own chunk, so a larger entry or atomic batch can
/// exceed it until its memtable flushes.
pub fn memtable_bound(write_buffer_bytes: u64, arena_chunk_bytes: u64, write_buffers: u64) -> u128 {
    let (w, c, m) = (
        u128::from(write_buffer_bytes),
        u128::from(arena_chunk_bytes),
        u128::from(write_buffers),
    );
    2 * m * (w + c) + m * w
}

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
    /// Divide `bytes` with half for the block cache and the rest for the
    /// memtables, whose bound with `BUDGET_WRITE_BUFFERS` buffers is
    /// `6 * W + 4 * c` (`memtable_bound`) for arena chunks of at most
    /// `arena_chunk_bytes`. One write buffer is capped at 64 MiB.
    pub fn of(bytes: u64, arena_chunk_bytes: u64) -> Self {
        let block_cache_bytes = bytes / 2;
        let m = BUDGET_WRITE_BUFFERS;
        let memtables = bytes - block_cache_bytes;
        let write_buffer_bytes =
            (memtables.saturating_sub(2 * m * arena_chunk_bytes) / (3 * m)).min(MAX_WRITE_BUFFER);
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
    /// Total bytes for the block cache and the memtables (`memtable_bound`).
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

        Ok(())
    }

    /// [`validate`](Self::validate), then reject a budget that cannot hold
    /// its block cache and the memtable bound regolith documents
    /// (`memtable_bound`) for the arena chunks of `options`.
    pub fn validate_for(self, options: &RegolithStoreOptions) -> Result<()> {
        self.validate()?;
        let Some(budget) = self.memory_budget_bytes else {
            return Ok(());
        };
        let chunk = options.engine.get_arena_profile().max_chunk_size as u64;
        let divided = MemoryBudget::of(budget, chunk);
        let cache = self.block_cache_bytes.unwrap_or(divided.block_cache_bytes);
        let write = self
            .write_buffer_bytes
            .unwrap_or(divided.write_buffer_bytes);
        // Arena chunks can take the whole memtable half, leaving a zero write
        // buffer the engine refuses when the store opens.
        if write == 0 {
            return Err(Error::InvalidStoreTuning(format!(
                "store memory budget {budget} bytes leaves no room for a write buffer beside \
                 {BUDGET_WRITE_BUFFERS} write buffers' {chunk}-byte arena chunks"
            )));
        }
        let memtables = memtable_bound(write, chunk, BUDGET_WRITE_BUFFERS);
        if u128::from(cache) + memtables > u128::from(budget) {
            return Err(Error::InvalidStoreTuning(format!(
                "store memory budget {budget} bytes cannot hold a {cache}-byte block cache \
                 and the {memtables} bytes of memtables {BUDGET_WRITE_BUFFERS} {write}-byte \
                 write buffers with {chunk}-byte arena chunks may take"
            )));
        }
        Ok(())
    }

    /// Apply these settings over `options`.
    pub fn apply_over(self, mut options: RegolithStoreOptions) -> Result<RegolithStoreOptions> {
        self.validate_for(&options)?;

        if let Some(bytes) = self.memory_budget_bytes {
            let chunk = options.engine.get_arena_profile().max_chunk_size as u64;
            let budget = MemoryBudget::of(bytes, chunk);
            options.engine = options
                .engine
                .block_cache_size(budget.block_cache_bytes as usize)
                .block_cache_num_shard_bits(budget.shard_bits)
                .write_buffer_size(budget.write_buffer_bytes as usize)
                .max_write_buffer_number(BUDGET_WRITE_BUFFERS as usize)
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
        let server = RegolithStoreOptions::default();
        let mut options = match profile {
            StoreProfile::Server => RegolithStoreOptions::default(),
            StoreProfile::Embedded => RegolithStoreOptions::embedded(),
            StoreProfile::Wasm => RegolithStoreOptions::wasm(),
        };
        // A profile sizes the store; it does not change which documents the
        // node accepts, so the key and value ceilings stay the server's, as
        // in `RegolithStoreOptions::memory`.
        options.engine = options
            .engine
            .max_key_size(server.engine.get_max_key_size())
            .max_value_size(server.engine.get_max_value_size());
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
        // The memtable half less four 1 MiB server arena chunks, over six.
        assert_eq!(
            options.engine.get_write_buffer_size(),
            (128 * 1024 * 1024 - 4 * 1024 * 1024) / 6
        );
        assert_eq!(options.engine.get_max_write_buffer_number(), 2);
        assert!(options.engine.get_cache_index_and_filter_blocks());
    }

    /// Arena chunks of 2 MiB take a 16 MiB budget's whole memtable half, so
    /// the division leaves no write buffer: refused, not opened with zero.
    #[test]
    fn a_budget_that_leaves_no_write_buffer_is_refused() {
        let mut options = RegolithStoreOptions::default();
        options.engine = options.engine.arena_profile(regolith::ArenaProfile {
            initial_chunk_size: 64 * 1024,
            max_chunk_size: 2 * 1024 * 1024,
        });
        let error = StoreTuning::default()
            .with_memory_budget_bytes(MIN_STORE_MEMORY_BUDGET)
            .apply_over(options.clone())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("store memory budget 16777216 bytes leaves no room for a write buffer"),
            "{error}"
        );
        // An explicit write buffer the budget holds is kept.
        StoreTuning::default()
            .with_memory_budget_bytes(64 * 1024 * 1024)
            .with_write_buffer_bytes(1024 * 1024)
            .apply_over(options)
            .unwrap();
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
            .options_for_profile(StoreProfile::Server)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "store memory budget 16777216 bytes cannot hold a 12582912-byte block cache and the \
             10485760 bytes of memtables 2 1048576-byte write buffers with 1048576-byte arena \
             chunks may take"
        );
    }

    /// Every budget from the minimum up, on every profile, reserves no more
    /// than itself under regolith's own memtable bound.
    #[test]
    fn a_budget_holds_regolith_memtable_bound() {
        let mib = 1024 * 1024;
        for profile in [
            StoreProfile::Server,
            StoreProfile::Embedded,
            StoreProfile::Wasm,
        ] {
            for budget in (16..=40).map(|n| n * mib).chain([31 * mib + 1, 1024 * mib]) {
                let options = StoreTuning::default()
                    .with_memory_budget_bytes(budget)
                    .options_for_profile(profile)
                    .unwrap();
                let engine = &options.engine;
                let reserved = engine.get_block_cache_size() as u128
                    + memtable_bound(
                        engine.get_write_buffer_size() as u64,
                        engine.get_arena_profile().max_chunk_size as u64,
                        engine.get_max_write_buffer_number() as u64,
                    );
                assert!(
                    reserved <= u128::from(budget),
                    "{profile} budget {budget} reserves {reserved}"
                );
            }
        }
    }

    /// Without tuning a profile is its preset byte for byte, but for the key
    /// and value ceilings, which stay the server's.
    #[test]
    fn untuned_profiles_are_their_presets_with_server_ceilings() {
        let server = RegolithStoreOptions::default();
        let ceilings = |mut preset: RegolithStoreOptions| {
            preset.engine = preset
                .engine
                .max_key_size(server.engine.get_max_key_size())
                .max_value_size(server.engine.get_max_value_size());
            format!("{:?}", preset.engine)
        };
        for (profile, preset) in [
            (StoreProfile::Server, RegolithStoreOptions::default()),
            (StoreProfile::Embedded, RegolithStoreOptions::embedded()),
            (StoreProfile::Wasm, RegolithStoreOptions::wasm()),
        ] {
            let tuned = StoreTuning::default().options_for_profile(profile).unwrap();
            assert_eq!(format!("{:?}", tuned.engine), ceilings(preset), "{profile}");
        }
        assert_eq!(
            format!(
                "{:?}",
                StoreTuning::default().memory_options().unwrap().engine
            ),
            format!("{:?}", RegolithStoreOptions::memory().engine)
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
