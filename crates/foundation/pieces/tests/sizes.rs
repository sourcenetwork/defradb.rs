//! The sizes a cutter accepts: the floor, the ceiling, and the order — and the
//! refusal of every set that would leave the mask out of the table.

mod common;

use common::sizes;
use pieces::{Error, PieceCutter, PieceSizes, MAX_SIZE_CEILING, MIN_SIZE_FLOOR};

#[test]
fn the_floor_and_the_ceiling_are_the_published_ones() {
    assert_eq!(MIN_SIZE_FLOOR, 4 * 1024);
    assert_eq!(MAX_SIZE_CEILING, 4 * 1024 * 1024);
}

#[test]
fn the_default_is_inside_its_own_bounds() {
    let default = PieceSizes::DEFAULT;
    assert_eq!(default.min(), 64 * 1024);
    assert_eq!(default.avg(), 128 * 1024);
    assert_eq!(default.max(), 512 * 1024);
    assert_eq!(PieceSizes::default(), default);
    assert_eq!(
        PieceSizes::new(64 * 1024, 128 * 1024, 512 * 1024),
        Ok(default)
    );
}

#[test]
fn a_minimum_below_the_floor_is_refused() {
    let below = MIN_SIZE_FLOOR - 1;
    assert_eq!(
        PieceSizes::new(below, 8 * 1024, 32 * 1024),
        Err(Error::MinTooSmall {
            min: below,
            floor: MIN_SIZE_FLOOR,
        })
    );
    assert_eq!(
        PieceSizes::new(0, 8 * 1024, 32 * 1024),
        Err(Error::MinTooSmall {
            min: 0,
            floor: MIN_SIZE_FLOOR,
        })
    );
    assert!(PieceSizes::new(MIN_SIZE_FLOOR, MIN_SIZE_FLOOR, MIN_SIZE_FLOOR).is_ok());
}

#[test]
fn a_maximum_above_the_ceiling_is_refused() {
    let above = MAX_SIZE_CEILING + 1;
    assert_eq!(
        PieceSizes::new(4 * 1024, 8 * 1024, above),
        Err(Error::MaxTooLarge {
            max: above,
            ceiling: MAX_SIZE_CEILING,
        })
    );
    assert!(PieceSizes::new(MAX_SIZE_CEILING, MAX_SIZE_CEILING, MAX_SIZE_CEILING).is_ok());
}

#[test]
fn sizes_out_of_order_are_refused() {
    assert_eq!(
        PieceSizes::new(16 * 1024, 8 * 1024, 32 * 1024),
        Err(Error::SizesUnordered {
            min: 16 * 1024,
            avg: 8 * 1024,
            max: 32 * 1024,
        })
    );
    assert_eq!(
        PieceSizes::new(4 * 1024, 64 * 1024, 32 * 1024),
        Err(Error::SizesUnordered {
            min: 4 * 1024,
            avg: 64 * 1024,
            max: 32 * 1024,
        })
    );
}

#[test]
fn the_floor_is_checked_before_the_order() {
    // A set that is both too small and out of order names the floor: a caller
    // raising the minimum must not be told about a mean it never got to.
    assert_eq!(
        PieceSizes::new(1, 8 * 1024, 32 * 1024),
        Err(Error::MinTooSmall {
            min: 1,
            floor: MIN_SIZE_FLOOR,
        })
    );
}

#[test]
fn the_error_names_the_size_it_refused() {
    let error = PieceSizes::new(1, 2, 3).expect_err("a size below the floor");
    let text = error.to_string();
    assert!(text.contains('1'), "{text}");
    assert!(text.contains("4096"), "{text}");
}

#[test]
fn every_set_in_range_builds_a_cutter() {
    // The mask is indexed by the rounded exponent of the mean, so a set the
    // bounds allow must never index past the table.
    for avg in [
        MIN_SIZE_FLOOR,
        MIN_SIZE_FLOOR + 1,
        6 * 1024,
        8 * 1024,
        100 * 1024,
        1 << 20,
        3 << 20,
        MAX_SIZE_CEILING,
    ] {
        let sizes = PieceSizes::new(MIN_SIZE_FLOOR, avg, MAX_SIZE_CEILING)
            .unwrap_or_else(|error| panic!("{avg} is inside the bounds: {error}"));
        assert_eq!(PieceCutter::new(sizes).sizes(), sizes);
    }
}

#[test]
fn a_cutter_reports_the_sizes_it_was_built_with() {
    let built = sizes();
    let cutter = PieceCutter::new(built);
    assert_eq!(cutter.sizes(), built);
    assert_eq!(cutter.sizes().min(), built.min());
    assert_eq!(cutter.sizes().avg(), built.avg());
    assert_eq!(cutter.sizes().max(), built.max());
}
