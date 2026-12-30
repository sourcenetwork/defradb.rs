use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "cli";
const ANCHOR: &str =
    "crates/entry-points/cli/src/commands/client/http_client/definitions.rs list_lenses";
const CASES: &str = "crates/entry-points/cli/tests/integration/lens_inventory.rs lens_list_requires_an_inventory_member";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LensInventory",
        name: "invalid / empty / preserved",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LensInventory.invalid / LensInventory.empty / LensInventory.preserved",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LensInventory",
        name: "INV_Inventory",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LensInventory_{Green,Red_Missing,Red_Array,Red_Wrong,Red_Null,Red_Empty,Red_Drop}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
