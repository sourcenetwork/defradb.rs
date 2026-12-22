//! The cut a list was made with: sizes, cutter, version, normalization and gear.

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

use super::sizes::{ListedSizes, PieceSizes};
use super::{CutterVersion, PieceCutter};

/// The cutter's name for FastCDC, as a list spells it.
pub const CUTTER_FASTCDC: &str = "fastcdc";

/// The gear table `fastcdc-2020` is cut over, fixed in this crate.
pub const GEAR_FASTCDC_2020: &str = "fastcdc-2020";

/// FastCDC's normalization level 1, where the mask loosens past the average.
pub const NORMALIZATION_L1: u32 = 1;

/// How a value was cut, so no default in code decides a stored value's pieces.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CutSpec {
    pub cutter: String,
    /// A moved boundary is a new version, never an edit.
    pub version: u32,
    /// The sizes the cut ran at, as the list states them: a list may name sizes
    /// this build cannot cut, so only [`ListedSizes::checked`] turns them into
    /// sizes a cutter takes.
    pub sizes: ListedSizes,
    /// The level the mask is derived at.
    pub normalization: u32,
    /// The table the rolling hash runs over.
    pub gear: String,
}

impl CutSpec {
    /// FastCDC version 1 at `sizes`, over the gear table fixed in this crate.
    pub fn fastcdc_v1(sizes: PieceSizes) -> Self {
        Self {
            cutter: CutterVersion::V1.name().to_string(),
            version: 1,
            sizes: ListedSizes::from(sizes),
            normalization: CutterVersion::V1.normalization(),
            gear: CutterVersion::V1.gear().to_string(),
        }
    }

    /// The cutter this spec names, or why this build cannot cut that way.
    pub fn cutter(&self) -> Result<PieceCutter> {
        match (
            self.cutter.as_str(),
            self.version,
            self.normalization,
            self.gear.as_str(),
        ) {
            (CUTTER_FASTCDC, 1, 1, GEAR_FASTCDC_2020) => {
                let sizes = self.sizes.checked()?;
                Ok(PieceCutter::cutting(
                    CutSpec::fastcdc_v1(sizes),
                    sizes,
                    CutterVersion::V1,
                ))
            }
            (cutter, version, normalization, gear) => Err(Error::UnknownCutter {
                cutter: cutter.to_string(),
                version,
                normalization,
                gear: gear.to_string(),
            }),
        }
    }
}

impl Default for CutSpec {
    /// The cut every node ships with: FastCDC v1 at the default sizes.
    fn default() -> Self {
        Self::fastcdc_v1(PieceSizes::DEFAULT)
    }
}

/// The cut spec as a list's map; the only place the keys are named.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CutSpecWire {
    #[serde(rename = "a")]
    average: u32,
    #[serde(rename = "c")]
    cutter: String,
    #[serde(rename = "g")]
    gear: String,
    #[serde(rename = "i")]
    minimum: u32,
    #[serde(rename = "n")]
    normalization: u32,
    #[serde(rename = "v")]
    version: u32,
    #[serde(rename = "x")]
    maximum: u32,
}

impl From<&CutSpec> for CutSpecWire {
    fn from(spec: &CutSpec) -> Self {
        Self {
            average: spec.sizes.avg(),
            cutter: spec.cutter.clone(),
            gear: spec.gear.clone(),
            minimum: spec.sizes.min(),
            normalization: spec.normalization,
            version: spec.version,
            maximum: spec.sizes.max(),
        }
    }
}

impl From<CutSpecWire> for CutSpec {
    /// The spec as the list states it, taken as read and not checked for cutting:
    /// a list of sizes this build cannot cut still reads, and only a re-cut is
    /// refused (`CutSpec::cutter`, through `ListedSizes::checked`).
    fn from(wire: CutSpecWire) -> Self {
        Self {
            cutter: wire.cutter,
            version: wire.version,
            sizes: ListedSizes::new(wire.minimum, wire.average, wire.maximum),
            normalization: wire.normalization,
            gear: wire.gear,
        }
    }
}
