//! Record a failed event without logging through the broken stream.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tracing_subscriber::fmt::MakeWriter;

pub(super) struct Tracked<W> {
    pub(super) sink: W,
    pub(super) failed: Arc<AtomicBool>,
}

impl<'a, W> MakeWriter<'a> for Tracked<W>
where
    W: MakeWriter<'a>,
{
    type Writer = Event<'a, W::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        Event {
            sink: self.sink.make_writer(),
            failed: &self.failed,
        }
    }
}

pub(super) struct Event<'a, W> {
    sink: W,
    failed: &'a AtomicBool,
}

impl<W> Write for Event<'_, W>
where
    W: Write,
{
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.sink
            .write(bytes)
            .inspect_err(|_| self.failed.store(true, Ordering::Relaxed))
    }

    // Delegate write_all itself: short writes and retried interruptions are
    // not lost events if the underlying writer eventually finishes.
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.sink
            .write_all(bytes)
            .inspect_err(|_| self.failed.store(true, Ordering::Relaxed))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink
            .flush()
            .inspect_err(|_| self.failed.store(true, Ordering::Relaxed))
    }
}
