//! A view build that fails while the node holds every source the view reads.
//!
//! A failed build used to be provoked by removing the view's source. A node
//! that lacks a source is now a view-only peer for the view, so its next build
//! is a switch and fails nothing (`defra.view.sync.view_only.role`,
//! `defra.view.sync.admission.maintained_refusal`). The view here instead runs
//! a lens that adds 0 to an integer field of each output (`increment`), and
//! fails on an output without that field: a build fails once a source document
//! leaves it unset.

use serde_json::json;

use crate::actions::shared::{Lens, LensModule};
use crate::actions::{Actions, AddLens};
use crate::scenario::{captures, Common, Text};

/// What a failed build's error contains.
pub const BUILD_ERROR: &str = "The requested property was not found";

const LENS: &str = "failingViewLens";

/// Adds the lens, capturing its ID for [`transform`]. `field` is the integer
/// field each output carries.
pub fn add_lens(field: &str) -> Actions {
    add_lens_on(field, Common::default())
}

/// [`add_lens`] on the node `common` names.
pub fn add_lens_on(field: &str, common: Common) -> Actions {
    AddLens {
        lens: Lens {
            lenses: Some(vec![LensModule {
                arguments: json!({ "field": field, "value": 0 }),
                path: "bin/lenses/increment.wasm".into(),
            }]),
        },
        common: Common {
            capture: captures([(LENS, "/lensID")]),
            ..common
        },
        ..Default::default()
    }
    .into()
}

/// The `transformCID` of a view that runs the lens [`add_lens`] added.
pub fn transform() -> Option<Text> {
    Some(Text::reference(LENS))
}
