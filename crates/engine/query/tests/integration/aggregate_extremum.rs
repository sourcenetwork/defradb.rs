//! MIN and MAX compare numbers exactly, so an Int beyond 2^53 is never
//! rounded (`defra.query.simple.aggregate.min-max-exact-int`).

use std::cmp::Ordering;

use query::plan::aggregate::{compare_numbers, Extreme, Extremum};
use serde_json::{json, Number, Value};

const TWO_POW_53: i64 = 9_007_199_254_740_992;

fn number(value: Value) -> Number {
    match value {
        Value::Number(number) => number,
        other => panic!("not a number: {other}"),
    }
}

fn extremum(extreme: Extreme, values: &[Value]) -> Extremum {
    let mut extremum = Extremum::new(extreme);
    for value in values {
        extremum.offer(value);
    }
    extremum
}

#[test]
fn integers_that_round_to_the_same_float_compare_exactly() {
    let low = number(json!(TWO_POW_53));
    let high = number(json!(TWO_POW_53 + 1));
    assert_eq!(compare_numbers(&low, &high), Ordering::Less);
    assert_eq!(compare_numbers(&high, &low), Ordering::Greater);
    assert_eq!(compare_numbers(&high, &high), Ordering::Equal);
}

#[test]
fn an_integer_compares_exactly_against_a_float() {
    let float = number(json!(TWO_POW_53 as f64));
    assert_eq!(
        compare_numbers(&number(json!(TWO_POW_53 + 1)), &float),
        Ordering::Greater
    );
    assert_eq!(
        compare_numbers(&number(json!(TWO_POW_53 - 1)), &float),
        Ordering::Less
    );
    assert_eq!(
        compare_numbers(&number(json!(TWO_POW_53)), &float),
        Ordering::Equal
    );
    assert_eq!(
        compare_numbers(&float, &number(json!(TWO_POW_53 + 1))),
        Ordering::Less
    );
    assert_eq!(
        compare_numbers(&number(json!(i64::MAX)), &number(json!(9.3e18))),
        Ordering::Less
    );
    assert_eq!(
        compare_numbers(&number(json!(u64::MAX)), &number(json!(i64::MAX))),
        Ordering::Greater
    );
}

#[test]
fn min_and_max_keep_large_integers_exactly() {
    let values = [
        json!(TWO_POW_53 + 3),
        json!(TWO_POW_53 + 1),
        json!(TWO_POW_53 + 2),
    ];
    assert_eq!(
        extremum(Extreme::Min, &values).to_json(),
        json!(TWO_POW_53 + 1)
    );
    assert_eq!(
        extremum(Extreme::Max, &values).to_json(),
        json!(TWO_POW_53 + 3)
    );
    assert_eq!(
        extremum(Extreme::Min, &values).to_integral_json(),
        json!(TWO_POW_53 + 1)
    );
    assert_eq!(
        extremum(Extreme::Max, &values).to_integral_json(),
        json!(TWO_POW_53 + 3)
    );
}

#[test]
fn min_and_max_keep_the_64_bit_extremes() {
    let values = [json!(i64::MIN), json!(0), json!(i64::MAX)];
    assert_eq!(extremum(Extreme::Min, &values).to_json(), json!(i64::MIN));
    assert_eq!(extremum(Extreme::Max, &values).to_json(), json!(i64::MAX));
}

#[test]
fn a_float_among_the_values_makes_the_result_a_float() {
    let values = [json!(2), json!(1.5), json!(3)];
    assert_eq!(extremum(Extreme::Min, &values).to_json(), json!(1.5));
    assert_eq!(extremum(Extreme::Max, &values).to_json(), json!(3.0));
    assert_eq!(extremum(Extreme::Max, &values).to_integral_json(), json!(3));
}

#[test]
fn a_kept_integer_a_float_would_round_stays_an_integer() {
    let values = [json!(TWO_POW_53 + 1), json!(0.5)];
    assert_eq!(
        extremum(Extreme::Max, &values).to_json(),
        json!(TWO_POW_53 + 1)
    );
    assert_eq!(extremum(Extreme::Min, &values).to_json(), json!(0.5));
    let values = [json!(TWO_POW_53), json!(0.5)];
    assert_eq!(
        extremum(Extreme::Max, &values).to_json(),
        json!(TWO_POW_53 as f64)
    );
}

#[test]
fn an_integral_float_at_the_i64_bounds_renders_as_an_integer_only_inside_them() {
    let low = -9_223_372_036_854_775_808.0_f64;
    let high = 9_223_372_036_854_775_808.0_f64;
    assert_eq!(
        extremum(Extreme::Min, &[json!(low)]).to_integral_json(),
        json!(i64::MIN)
    );
    assert_eq!(
        extremum(Extreme::Max, &[json!(high)]).to_integral_json(),
        json!(high)
    );
}

#[test]
fn an_integral_float_renders_as_an_integer_where_asked() {
    let values = [json!(4.0), json!(2.5)];
    assert_eq!(extremum(Extreme::Max, &values).to_integral_json(), json!(4));
    assert_eq!(
        extremum(Extreme::Min, &values).to_integral_json(),
        json!(2.5)
    );
}

#[test]
fn values_that_are_not_numbers_are_ignored() {
    let values = [Value::Null, json!("7"), json!(true)];
    assert_eq!(extremum(Extreme::Min, &values).to_json(), Value::Null);
    assert_eq!(
        extremum(Extreme::Max, &values).to_integral_json(),
        Value::Null
    );
    let values = [Value::Null, json!(5), json!("7")];
    assert_eq!(extremum(Extreme::Max, &values).to_json(), json!(5));
}
