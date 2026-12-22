//! A stored view's generations: each full build fills a new one, a page at
//! a time, and the view switches to it when the build completes
//! (`defra.view.generation`). `h/vg/` says which one is served.

mod build;
mod record;
mod switch;

pub use build::{
    abandon_build, activate, building_record, complete_build, delete_generation_rows, fail_build,
    owes_build, pages, role_without_sources, start_build, start_switch, truncate, write_page,
    SwitchStart, PAGE_MAX_BYTES, PAGE_MAX_ROWS,
};
pub use record::{
    delete_record, read_record, serving_generation, write_record, Generation, GenerationRecord,
};
pub use switch::{complete_switch, running_switch, start_switch, switch_abandoned, SwitchStart};
