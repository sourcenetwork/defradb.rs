//! Calculations over `DateTime` values: the time between two moments of a
//! document, and the earliest or latest of a set of dates.

use std::cmp::Ordering;

use chrono::{DateTime, FixedOffset};
use schema::{CollectionVersion, FieldDescription, FieldKind, ScalarKind};
use serde_json::Value as JsonValue;

/// The name that stands for the time of the request.
pub const UTC_NOW: &str = "UTC_NOW";

/// The unit a duration is measured in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationUnit {
    Seconds,
    Minutes,
    Hours,
    Days,
}

impl DurationUnit {
    pub const ALL: [Self; 4] = [Self::Seconds, Self::Minutes, Self::Hours, Self::Days];

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "SECONDS" => Some(Self::Seconds),
            "MINUTES" => Some(Self::Minutes),
            "HOURS" => Some(Self::Hours),
            "DAYS" => Some(Self::Days),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Seconds => "SECONDS",
            Self::Minutes => "MINUTES",
            Self::Hours => "HOURS",
            Self::Days => "DAYS",
        }
    }

    /// Nanoseconds in one unit; a day is always 24 hours.
    const fn nanoseconds(self) -> i128 {
        let seconds: i128 = match self {
            Self::Seconds => 1,
            Self::Minutes => 60,
            Self::Hours => 3_600,
            Self::Days => 86_400,
        };
        seconds * 1_000_000_000
    }
}

/// One end of a duration: a `DateTime` field of the document, or the time of
/// the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DurationEnd {
    Field(String),
    UtcNow,
}

impl DurationEnd {
    pub fn parse(text: &str) -> Self {
        if text == UTC_NOW {
            Self::UtcNow
        } else {
            Self::Field(text.to_string())
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Field(name) => name,
            Self::UtcNow => UTC_NOW,
        }
    }
}

/// The name a computed duration has in a document mapping. No field can be
/// named like it, so a collection's own field `DURATION` never meets it.
pub const DURATION_SLOT: &str = "DURATION()";

/// What a query at a commit or a subscription says of the aggregates of a
/// duration, `EARLIEST` and `LATEST`, which they do not calculate.
pub const DATE_AGGREGATES_AT_A_COMMIT: &str = "the aggregates of a duration, EARLIEST and LATEST are not available in a query at a commit or in a subscription";

/// A duration as a query asks for it: from one moment of the document to
/// another, in a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DurationSpec {
    pub from: DurationEnd,
    pub to: DurationEnd,
    pub unit: DurationUnit,
}

/// The parts of a duration as the request wrote them, each printed as
/// graphql-go prints it, `None` when the request left it out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WrittenDuration {
    pub from: Option<String>,
    pub to: Option<String>,
    pub unit: Option<String>,
    /// The names it was given beyond `from`, `to` and `unit`, in the order written.
    pub extra: Vec<String>,
}

impl WrittenDuration {
    /// The duration the parts spell, when all three are there and the unit is
    /// one of the four.
    pub fn spec(&self) -> Option<DurationSpec> {
        Some(DurationSpec {
            from: DurationEnd::parse(self.from.as_deref()?),
            to: DurationEnd::parse(self.to.as_deref()?),
            unit: DurationUnit::parse(self.unit.as_deref()?)?,
        })
    }
}

impl DurationSpec {
    /// The name of the column a duration of this spec is computed into. No
    /// field is named like it, so it never meets one of the collection.
    pub fn column_name(&self) -> String {
        format!(
            "_DURATION({},{},{})",
            self.from.as_str(),
            self.to.as_str(),
            self.unit.as_str()
        )
    }

    /// The duration as a view's stored query keeps it.
    pub fn to_go_json(&self) -> JsonValue {
        serde_json::json!({
            "From": self.from.as_str(),
            "To": self.to.as_str(),
            "Unit": self.unit.as_str(),
        })
    }

    /// The duration a view's stored query keeps, `None` when it is not one.
    pub fn from_go_json(value: &JsonValue) -> Option<Self> {
        let part = |key: &str| value.get(key)?.as_str();
        Some(Self {
            from: DurationEnd::parse(part("From")?),
            to: DurationEnd::parse(part("To")?),
            unit: DurationUnit::parse(part("Unit")?)?,
        })
    }

    /// The fields of the document the duration reads.
    pub fn fields(&self) -> impl Iterator<Item = &str> {
        [&self.from, &self.to]
            .into_iter()
            .filter_map(|end| match end {
                DurationEnd::Field(name) => Some(name.as_str()),
                DurationEnd::UtcNow => None,
            })
    }

    /// The duration of one document, given the values of its `from` and `to`
    /// fields; the value of an end that is `UTC_NOW` is not read.
    pub fn evaluate(
        &self,
        now: DateTime<FixedOffset>,
        from: Option<&JsonValue>,
        to: Option<&JsonValue>,
    ) -> Option<f64> {
        let at = |end: &DurationEnd, value: Option<&JsonValue>| match end {
            DurationEnd::UtcNow => Some(now),
            DurationEnd::Field(_) => value.and_then(moment),
        };
        duration(at(&self.from, from), at(&self.to, to), self.unit)
    }
}

/// The time from `from` to `to` in `unit`, negative when `to` is the earlier.
///
/// The moments are compared as instants, whatever offset each was written
/// with, and fractions of a second count. Nothing is read as a calendar, so
/// a day is 24 hours. It is `None` when either moment is.
pub fn duration(
    from: Option<DateTime<FixedOffset>>,
    to: Option<DateTime<FixedOffset>>,
    unit: DurationUnit,
) -> Option<f64> {
    let (from, to) = (from?, to?);
    let seconds = i128::from(to.timestamp()) - i128::from(from.timestamp());
    let nanoseconds =
        i128::from(to.timestamp_subsec_nanos()) - i128::from(from.timestamp_subsec_nanos());
    let total = seconds * 1_000_000_000 + nanoseconds;
    Some(total as f64 / unit.nanoseconds() as f64)
}

/// Whether `field` is a `DateTime` field, which a duration or `EARLIEST` may read.
pub fn is_date_field(field: &FieldDescription) -> bool {
    matches!(&field.kind, FieldKind::Scalar(scalar) if scalar.base_kind() == ScalarKind::NillableDateTime)
}

/// Whether the collection has a `DateTime` field, which is what gives it the
/// date calculations.
pub fn has_date_field(collection: &CollectionVersion) -> bool {
    collection.fields.iter().any(is_date_field)
}

/// The moment a `DateTime` value of a document is, `None` for a null.
pub fn moment(value: &JsonValue) -> Option<DateTime<FixedOffset>> {
    DateTime::parse_from_rfc3339(value.as_str()?).ok()
}

/// The earliest or latest date offered, kept as the text it was written in.
#[derive(Debug, Clone)]
pub struct DateExtremum {
    latest: bool,
    kept: Option<(DateTime<FixedOffset>, String)>,
}

impl DateExtremum {
    pub fn new(latest: bool) -> Self {
        Self { latest, kept: None }
    }

    /// Offers a value; anything but a date is ignored. Of two equal moments
    /// the text that sorts first is kept.
    pub fn offer(&mut self, value: &JsonValue) {
        let (Some(text), Some(moment)) = (value.as_str(), moment(value)) else {
            return;
        };
        let wanted = if self.latest {
            Ordering::Greater
        } else {
            Ordering::Less
        };
        let replace = match &self.kept {
            None => true,
            Some((kept, kept_text)) => match moment.cmp(kept) {
                Ordering::Equal => text < kept_text.as_str(),
                order => order == wanted,
            },
        };
        if replace {
            self.kept = Some((moment, text.to_string()));
        }
    }

    pub fn to_json(&self) -> JsonValue {
        self.kept
            .as_ref()
            .map_or(JsonValue::Null, |(_, text)| JsonValue::String(text.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Option<DateTime<FixedOffset>> {
        DateTime::parse_from_rfc3339(text).ok()
    }

    #[test]
    fn compares_instants_not_offsets() {
        let days = duration(
            at("2026-11-01T02:00:00+02:00"),
            at("2026-11-02T00:00:00Z"),
            DurationUnit::Days,
        );
        assert_eq!(days, Some(1.0));
    }

    #[test]
    fn negative_when_to_is_earlier_and_fractions_count() {
        let seconds = duration(
            at("2026-11-01T00:00:00.5Z"),
            at("2026-11-01T00:00:00Z"),
            DurationUnit::Seconds,
        );
        assert_eq!(seconds, Some(-0.5));
    }

    #[test]
    fn null_side_is_none() {
        assert_eq!(
            duration(at("2026-11-01T00:00:00Z"), None, DurationUnit::Hours),
            None
        );
    }

    #[test]
    fn full_range_does_not_overflow() {
        let from = DateTime::<chrono::Utc>::MIN_UTC.fixed_offset();
        let to = DateTime::<chrono::Utc>::MAX_UTC.fixed_offset();
        let seconds = duration(Some(from), Some(to), DurationUnit::Seconds).unwrap();
        assert!(seconds.is_finite() && seconds > 0.0);
        let back = duration(Some(to), Some(from), DurationUnit::Seconds).unwrap();
        assert_eq!(seconds, -back);
    }

    #[test]
    fn extremum_ties_on_the_text_that_sorts_first() {
        let mut earliest = DateExtremum::new(false);
        earliest.offer(&JsonValue::String("2026-11-01T02:00:00+02:00".into()));
        earliest.offer(&JsonValue::String("2026-11-01T00:00:00Z".into()));
        earliest.offer(&JsonValue::Null);
        assert_eq!(
            earliest.to_json(),
            JsonValue::String("2026-11-01T00:00:00Z".into())
        );
        assert_eq!(DateExtremum::new(true).to_json(), JsonValue::Null);
    }
}
