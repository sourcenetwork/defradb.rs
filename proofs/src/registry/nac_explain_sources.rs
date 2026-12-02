use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "acp";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // #3714: NAC explain gives each source that grants the actor one
        // entry, its shortest chain from the node and the smallest among
        // equally short ones, sorted; the level-sorted breadth-first walk
        // meets each source once, so it ends on looping sources. The model
        // keeps the first-match and unsorted-level walks as counterexamples.
        family: "NAC explain source paths",
        name: "explain_complete / explain_sound / explain_minimal / explain_sorted / walk_terminates — every reachable granting source is listed with its shortest, smallest real chain, sorted, and the walk ends on looping sources",
        axis: Lean,
        anchor: "crates/engine/acp/src/nac/node_acp/explain.rs NodeACP::source_paths, NodeACP::explain_subject",
        model_ref: "NacExplainSources.explain_complete / explain_sound / explain_minimal / explain_sorted / walk_terminates / walk_settles / first_match_incomplete / unsorted_not_minimal",
        tiers: &[Contract],
        bound_by: "crates/entry-points/defra-node/tests/unit/delegated_nac.rs explain_reports_every_granting_source_path; tools/integration-test/tests/testo/acp/nac/explain_sources.rs explain_lists_each_source_that_grants_the_actor_with_its_shortest_chain",
    },
    Property {
        family: "NAC explain source paths",
        name: "INV_EverySourceListed / INV_ShortestSmallest / INV_Sorted / INV_WalkEnds / Terminates — on every graph of three sources, loops included, the walk lists each reachable granting source with its shortest, smallest chain, sorted, and ends",
        axis: Tla,
        anchor: "crates/engine/acp/src/nac/node_acp/explain.rs NodeACP::source_paths, NodeACP::explain_subject",
        model_ref: "MC_NacExplainSources_Green.cfg / MC_NacExplainSources_Red_FirstMatch.cfg / MC_NacExplainSources_Red_UnsortedLevel.cfg / MC_NacExplainSources_Red_NoVisited.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/entry-points/defra-node/tests/unit/delegated_nac.rs explain_reports_every_granting_source_path; tools/integration-test/tests/testo/acp/nac/explain_sources.rs explain_lists_each_source_that_grants_the_actor_with_its_shortest_chain",
    },
];
