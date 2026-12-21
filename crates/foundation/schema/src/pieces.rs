//! `@pieces` settings, on the `Blob` field they cut into pieces.

use serde::{Deserialize, Serialize};

/// The cutter a `Blob` field's content is cut with.
pub const DEFAULT_PIECE_CUTTER: &str = "fastcdc";
/// The cutter settings version, in the identity so another version sees another field.
pub const DEFAULT_PIECE_CUTTER_VERSION: u32 = 1;
/// The smallest piece a `Blob` field cuts by default, in KiB.
pub const DEFAULT_PIECE_MIN_KIB: u32 = 64;
/// The average piece a `Blob` field cuts by default, in KiB.
pub const DEFAULT_PIECE_AVG_KIB: u32 = 128;
/// The largest piece a `Blob` field cuts by default, in KiB.
pub const DEFAULT_PIECE_MAX_KIB: u32 = 512;

/// How a `Blob` field's content is cut into pieces, as the collection records it.
///
/// Sizes are KiB everywhere they are written: the SDL, the definition block and
/// the listing. The cutter reads them through `*_bytes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PieceSettings {
    /// The cutter, `fastcdc` today.
    #[serde(rename = "Cutter")]
    pub cutter: String,
    /// The cutter's own settings version.
    #[serde(rename = "Version")]
    pub version: u32,
    /// The smallest piece the cutter makes, in KiB.
    #[serde(rename = "MinKiB")]
    pub min_kib: u32,
    /// The size the cutter aims for, in KiB.
    #[serde(rename = "AvgKiB")]
    pub avg_kib: u32,
    /// The largest piece the cutter makes, in KiB.
    #[serde(rename = "MaxKiB")]
    pub max_kib: u32,
}

impl Default for PieceSettings {
    fn default() -> Self {
        Self::fastcdc()
    }
}

impl PieceSettings {
    /// The settings a `Blob` field without a `@pieces` directive is given.
    pub fn fastcdc() -> Self {
        Self {
            cutter: DEFAULT_PIECE_CUTTER.to_string(),
            version: DEFAULT_PIECE_CUTTER_VERSION,
            min_kib: DEFAULT_PIECE_MIN_KIB,
            avg_kib: DEFAULT_PIECE_AVG_KIB,
            max_kib: DEFAULT_PIECE_MAX_KIB,
        }
    }

    /// The same cutter with other sizes, in KiB as the SDL states them.
    pub fn with_sizes_kib(mut self, min: u32, avg: u32, max: u32) -> Self {
        self.min_kib = min;
        self.avg_kib = avg;
        self.max_kib = max;
        self
    }

    /// The smallest piece in bytes, as the cutter reads it.
    pub fn min_bytes(&self) -> u32 {
        self.min_kib.saturating_mul(1024)
    }

    /// The piece size the cutter aims for, in bytes.
    pub fn avg_bytes(&self) -> u32 {
        self.avg_kib.saturating_mul(1024)
    }

    /// The largest piece in bytes, as the cutter reads it.
    pub fn max_bytes(&self) -> u32 {
        self.max_kib.saturating_mul(1024)
    }
}

impl From<&PieceSettings> for defra_core::PieceSettingsDelta {
    fn from(settings: &PieceSettings) -> Self {
        Self {
            cutter: settings.cutter.clone(),
            version: settings.version,
            min_kib: settings.min_kib,
            avg_kib: settings.avg_kib,
            max_kib: settings.max_kib,
        }
    }
}

impl From<&defra_core::PieceSettingsDelta> for PieceSettings {
    fn from(delta: &defra_core::PieceSettingsDelta) -> Self {
        Self {
            cutter: delta.cutter.clone(),
            version: delta.version,
            min_kib: delta.min_kib,
            avg_kib: delta.avg_kib,
            max_kib: delta.max_kib,
        }
    }
}
