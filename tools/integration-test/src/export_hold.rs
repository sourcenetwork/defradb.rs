//! The backup export gate every in-process node starts with. It lets every
//! export through until a scenario arms it; it then holds the next export at
//! its first document check, after the export took its snapshot, until the
//! scenario has run its `meanwhile` write (`defra.backup.car.export.snapshot`)
//! and opens it. Without the hold the export could read every document
//! before that write commits, and prove nothing.

use defra_node::{ExportGate, ExportStep, GateWait};
use futures::future::select;
use regolith::sync::{Event, SegQueue};
use std::sync::Arc;

/// One armed hold: set once the export reaches it, opened by the scenario.
#[derive(Default)]
pub struct Hold {
    pub held: Event,
    open: Event,
}

impl Hold {
    /// Lets the held export go on.
    pub fn open(&self) {
        self.open.set();
    }
}

#[derive(Default)]
pub struct TestExportHold {
    armed: SegQueue<Arc<Hold>>,
}

impl TestExportHold {
    /// Holds the next export at its first document check.
    pub fn arm(&self) -> Arc<Hold> {
        let hold = Arc::new(Hold::default());
        self.armed.push(Arc::clone(&hold));
        hold
    }
}

impl ExportGate for TestExportHold {
    fn enter<'gate>(&'gate self, step: ExportStep, gone: GateWait<'gate>) -> GateWait<'gate> {
        let hold = match step {
            ExportStep::Document => self.armed.pop(),
            ExportStep::HistoryPage => None,
        };
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.held.set();
                select(Box::pin(hold.open.wait()), gone).await;
            }
        })
    }

    fn ended(&self) {}
}
