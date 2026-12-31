use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "pg-compat, integration-test";
const ANCHOR: &str =
    "crates/database/pg-compat/src/bridge/catalog/predicates.rs regclass_of, public_relation";
const CASES: &str = "tools/integration-test/tests/testo/pg_compat/regclass.rs quoted_relation_names_find_the_same_primary_key";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "RegclassKey",
        name: "publicKeys / outside / exact",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "RegclassKey.publicKeys / RegclassKey.outside / RegclassKey.exact",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "RegclassKey",
        name: "INV_Keys",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_RegclassKey_{Green,Red_Bare,Red_Qualified,Red_Schema,Red_Foreign,Red_Quotes,Red_Fold,Red_Order}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
