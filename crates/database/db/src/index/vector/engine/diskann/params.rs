//! DiskANN build and search parameters.

use crate::index::error::{Error, Result};

/// Vectors needed before the quantizer is trained. Below this the index
/// answers by exhaustive scan, which at this size is cheaper than a walk.
pub const TRAIN_THRESHOLD: u64 = 1_024;

/// Tombstones a consolidation is worth running for, whatever the live count.
pub const CONSOLIDATE_MIN_DELETED: u64 = 64;

/// Pending inserts one merge plan takes on; the rest wait for the next. Bounds
/// what one merge transaction holds and writes.
pub const MAX_PLAN_PENDING: usize = 16_384;

/// Smallest slice of pending inserts a merge links before patching their
/// back-edges in. A merge works in slices of a tenth of the graph, at least
/// this, so a node merged early in a large merge is reachable by the ones
/// after it.
pub const MERGE_MIN_BATCH: usize = 256;

/// Bytes one merge transaction may stage, as the storage engine will log
/// them. Regolith refuses a write that would log over 1 GiB, and a merge
/// that is refused is retried unchanged by every later sweep, so the merge
/// stops starting new work at a quarter of that and commits; the next plan
/// carries on. Every put and every delete the merge stages is counted,
/// the deletes that truncate the pending log among them, and a round sets
/// aside what truncating the entries its plan read will stage before it
/// links anything. What is counted but not set aside, and so may pass the
/// line, is the first vector a round links, which it links whatever it
/// stages, the deletes that remove consolidated tombstones, and the graph's
/// state record. The margin covers those and what the accounting only
/// approximates: the framing and key prefix of each write.
pub const MERGE_TXN_BYTES: u64 = 256 * 1024 * 1024;

/// What a write adds to the log beyond its key's and value's bytes, as
/// [`MERGE_TXN_BYTES`] counts it; the schema owns it because creating an
/// index checks its settings against the same bounds.
pub(super) const WRITE_OVERHEAD: u64 = schema::DISKANN_WRITE_OVERHEAD;

/// Tombstones one merge plan consolidates; the rest wait for the next. Each
/// consolidated tombstone stages three deletes whatever the graph holds, so
/// this bounds them where the byte budget cannot: the three deletes of a
/// tombstone are about 220 bytes as [`MERGE_TXN_BYTES`] counts them, so
/// 65,536 of them are 13.7 MiB at the most.
pub const MAX_PLAN_DELETED: usize = 65_536;

/// Pending-log entries one merge plan reads, whatever the distinct vectors
/// they name. A vector re-embedded many times while pending has an entry per
/// version and the merge that links it truncates every one, a delete each,
/// so this bounds those deletes where the vector count cannot. The plan's
/// entry count is further capped by a fraction of the merge budget.
pub const MAX_PLAN_ENTRIES: usize = 4 * MAX_PLAN_PENDING;

/// What truncating one pending-log entry adds to the log, as
/// [`MERGE_TXN_BYTES`] counts it: the delete's 13 bytes of framing and the
/// entry's key, which is the index's log prefix and a 20-digit position,
/// under the column family's id. Rounded up.
pub(super) const LOG_DELETE_BYTES: u64 = 128;

/// How far past `R` a record may grow from back-edges before it is pruned
/// back to `R`, in percent.
pub const SLACK_PERCENT: usize = schema::DISKANN_SLACK_PERCENT;

/// A walk expands at most this many times its candidate list.
pub const WALK_BUDGET_FACTOR: usize = 4;

/// Expansions a walk is allowed whatever its candidate list, so a small `l`
/// still gets past the entry's neighbourhood.
pub const WALK_MIN_BUDGET: usize = 32;

/// Bytes of resident-codes records one cluster holds: four of a server
/// store's blocks. Measured on 100k vectors of 384 dimensions with the page
/// cache cold, 16, 64, 128 and 256 KiB all cut a search's reads; 64 cut them
/// most.
pub const CLUSTER_BYTES: usize = 64 * 1024;

/// How many of the nearest nodes a link's walk found are tried for a cluster
/// with room before the node founds its own. Trying 8 left clusters half
/// empty; 32 fills them about as well as trying all of them.
pub const CLUSTER_CANDIDATES: usize = 32;

/// Codes a load scans into memory in the time a merge takes to read one code
/// from its transaction, which is what decides whether a merge's plan pays
/// for a load. Measured on 98,000 codes of 48 bytes in a store on disk with
/// the page cache warm (`vector_disk_cost.rs`, `PHASE=catchup`, 2,000 inserts
/// with and without `CACHE=1`): 2.4 µs for a point read against 0.95 µs for a
/// scanned code, a ratio of 2.5, rounded down so a plan near the line leaves
/// the scan out.
pub const SCANNED_CODES_PER_READ: u64 = 2;

pub const MAX_R: u32 = 1_024;
pub const MAX_L: u32 = 100_000;
pub const MAX_M: u32 = schema::DISKANN_MAX_M;
pub const MAX_ALPHA_PERCENT: u32 = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskAnnParams {
    pub r: u32,
    pub l_build: u32,
    pub l_search: u32,
    pub alpha_percent: u32,
    pub m: u32,
    pub sample_bytes: u64,
    pub resident_codes: bool,
}

impl Default for DiskAnnParams {
    fn default() -> Self {
        schema::DiskAnnParams::default().into()
    }
}

impl From<schema::DiskAnnParams> for DiskAnnParams {
    fn from(p: schema::DiskAnnParams) -> Self {
        Self {
            r: p.r,
            l_build: p.l_build,
            l_search: p.l_search,
            alpha_percent: p.alpha_percent,
            m: p.m,
            sample_bytes: p.sample_bytes,
            resident_codes: p.resident_codes,
        }
    }
}

impl DiskAnnParams {
    pub fn validate(&self) -> Result<()> {
        for (name, value, min, max) in [
            ("R", self.r, 1, MAX_R),
            ("lBuild", self.l_build, 1, MAX_L),
            ("lSearch", self.l_search, 1, MAX_L),
            ("alphaPercent", self.alpha_percent, 100, MAX_ALPHA_PERCENT),
            ("m", self.m, 0, MAX_M),
        ] {
            if !(min..=max).contains(&value) {
                return Err(Error::Other(format!(
                    "vector index DISKANN {name} is {value}, outside {min}..={max}"
                )));
            }
        }
        if self.sample_bytes == 0 {
            return Err(Error::Other(
                "vector index DISKANN sampleBytes must leave room for a training sample".into(),
            ));
        }
        Ok(())
    }

    /// Validate a configured subdivision once the vector width is known. A
    /// stored index whose single insert is over what creating one allows is
    /// not refused here: it was created under looser rules and keeps taking
    /// writes.
    pub fn validate_dimensions(&self, dimensions: usize) -> Result<()> {
        let m = self.m as usize;
        if m != 0 && (m > dimensions || !dimensions.is_multiple_of(m)) {
            return Err(Error::Other(format!(
                "vector index DISKANN m must divide the dimensions: {m} does not divide {dimensions}"
            )));
        }
        Ok(())
    }

    /// The parameters as the schema holds them, which owns the bounds on what
    /// one insert stages.
    fn shape(&self) -> schema::DiskAnnParams {
        schema::DiskAnnParams {
            r: self.r,
            l_build: self.l_build,
            l_search: self.l_search,
            alpha_percent: self.alpha_percent,
            m: self.m,
            sample_bytes: self.sample_bytes,
            resident_codes: self.resident_codes,
            // No bound reads it: a record never holds the full vector.
            codes_only: false,
        }
    }

    /// The largest `m` that divides the width and keeps subvectors at least 2
    /// wide, matching IVF-PQ's derivation.
    pub fn resolved_m(&self, dimensions: usize) -> usize {
        self.shape().resolved_m(dimensions)
    }

    /// The most edges a record holds: `R` plus its slack, rounded up.
    pub fn slack_limit(&self) -> usize {
        self.shape().slack_limit()
    }

    /// The most bytes writing one graph record stages for codes `m` bytes
    /// long.
    pub(super) fn record_bound(&self, m: usize) -> u64 {
        self.shape().record_bound(m)
    }

    /// The most bytes linking one new node stages before its back-edges.
    pub(super) fn insert_bound(&self, m: usize) -> u64 {
        self.shape().insert_bound(m)
    }

    /// Most nodes one walk with candidate list `l` expands.
    ///
    /// An ordinary walk expands about `1.2 * l` (115 at `l = 100` on 20k
    /// vectors), so this only stops a pathological one, such as a chain of
    /// ever-closer nodes that would otherwise lead through the whole graph.
    /// It is what bounds a walk's memory: at most this many records, and
    /// `slack_limit` edges each.
    pub fn walk_budget(&self, l: usize) -> usize {
        (WALK_BUDGET_FACTOR * l).max(WALK_MIN_BUDGET)
    }

    /// Whether a merge that links `inserts` vectors and patches `affected`
    /// records reads enough codes to pay for first loading all `live` of
    /// them. An insert's walk expands about `lBuild` records and each affected
    /// record is rewritten, reading up to `R` codes for each. An insert reads
    /// more than that says (10,600 against 6,400 at `lBuild` 100 and `R` 64,
    /// in the run behind [`SCANNED_CODES_PER_READ`]), which leans the same
    /// way.
    pub(super) fn pays_for_code_load(&self, inserts: usize, affected: usize, live: u64) -> bool {
        let records = (inserts as u64)
            .saturating_mul(u64::from(self.l_build))
            .saturating_add(affected as u64);
        records
            .saturating_mul(u64::from(self.r))
            .saturating_mul(SCANNED_CODES_PER_READ)
            >= live
    }

    /// Records one cluster takes before a new node founds its own: as many
    /// records of `R` ids as [`CLUSTER_BYTES`] holds, at least one.
    pub fn cluster_capacity(&self) -> usize {
        (CLUSTER_BYTES / (4 + 8 * self.r as usize)).max(1)
    }

    pub fn alpha(&self) -> f64 {
        f64::from(self.alpha_percent) / 100.0
    }
}
