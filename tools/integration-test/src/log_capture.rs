//! The warnings and errors the test process's in-process nodes log, kept for
//! `ExpectLog`. nextest runs each test in a process of its own, so what is
//! kept is the one test's.

use std::fmt::Write;

use regolith::sync::{Atom, Lazy};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

/// One kept line: its level and its rendered message and fields.
#[derive(Clone, Debug)]
pub struct LogLine {
    pub level: Level,
    pub text: String,
}

static LINES: Lazy<Atom<Vec<LogLine>>> = Lazy::new(|| Atom::new(Vec::new()));

/// Every line kept so far.
pub fn lines() -> Vec<LogLine> {
    LINES.load_clone()
}

/// Keeps every event at `WARN` or above.
pub struct Capture;

impl<S> Layer<S> for Capture
where
    S: Subscriber,
{
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let level = *event.metadata().level();
        if level > Level::WARN {
            return;
        }
        let mut text = Text(String::new());
        event.record(&mut text);
        let line = LogLine {
            level,
            text: text.0,
        };
        LINES.rcu(|lines| {
            let mut next = lines.clone();
            next.push(line.clone());
            next
        });
    }
}

/// An event's message, then its other fields as `name=value`.
struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
        let _ = if field.name() == "message" {
            write!(self.0, "{value:?}")
        } else {
            write!(self.0, "{}={value:?}", field.name())
        };
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            if !self.0.is_empty() {
                self.0.push(' ');
            }
            self.0.push_str(value);
        } else {
            self.record_debug(field, &value);
        }
    }
}
