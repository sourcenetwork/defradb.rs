//! A hook an export passes before each document it checks and each page of
//! a collection history it walks before the file starts, and tells when its
//! task ends, so a test can hold an export mid-check and see it stop.

use crate::index::build_gate::GateWait;

/// Where an export passes its gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportStep {
    /// Before it checks a document.
    Document,
    /// Before a page of its first walk of a `@branchable` collection's
    /// history.
    HistoryPage,
}

/// Holds an export's check before each document, and its first walk of a
/// `@branchable` collection's history before each page, until the gate lets
/// it on, and hears when the export's task has ended. The wait is an
/// `.await`, never a blocked thread.
pub trait ExportGate: Send + Sync {
    /// Called before the export checks a document or walks a page of a
    /// collection history, as `step` says; it goes on once the returned wait
    /// is done. `gone` is done once the export's caller has dropped its
    /// stream.
    fn enter<'gate>(&'gate self, step: ExportStep, gone: GateWait<'gate>) -> GateWait<'gate>;

    /// Called once the export's task ends, however it ends.
    fn ended(&self);
}
