//! A stored view's generations: each full build fills a new one, a page at
//! a time, and the view switches to it when the build completes
//! (`defra.view.generation`). `h/vg/` says which one is served.

mod build;
mod record;
mod sweep;
mod switch;

pub use build::{
    abandon_build, activate, building_record, change_form, complete_build, fail_build, owes_build,
    pages, run_live_until_built, start_build, truncate, write_page, PAGE_MAX_BYTES, PAGE_MAX_ROWS,
};
pub use record::{
    delete_record, read_record, runs_live, serving_generation, write_record, Generation,
    GenerationRecord,
};
pub use sweep::{row_place, sweep_page, RowPlace, SweptPage};
pub use switch::{
    complete_switch, running_switch, start_switch, switch_abandoned, switch_to, SwitchStart,
};
