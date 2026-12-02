//! The node's start of the owed-registration redrive and drainer, and its
//! report of owed relationship changes a provider refuses for good.

use std::sync::Arc;

/// Publishes every owed change the provider refuses for good on the node's
/// event bus.
pub(crate) struct PublishRefusals(pub(crate) Arc<dyn events::Bus>);

impl acp::OwedRefusalListener for PublishRefusals {
    fn refused(&self, change: &acp::OwedChange, reason: &str, kept: bool) {
        let tuple = &change.tuple;
        self.0.publish(events::Message::acp_owed_change_refused(
            events::AcpOwedChangeRefusedData {
                seq: change.seq,
                actor: change.actor.to_string(),
                policy_id: tuple.policy_id.clone(),
                resource: tuple.resource.clone(),
                object_id: tuple.object.clone(),
                relation: tuple.relation.clone(),
                subject: acp::Subject::from(tuple.subject.clone()).to_string(),
                delete: change.op == acp::OwedOp::Delete,
                transfer: change.op == acp::OwedOp::Transfer,
                reason: reason.to_owned(),
                parked: kept,
            },
        ));
    }
}

/// Settle the registrations a previous run left owed, then run the shared
/// owed-change drainer for as long as the node does.
pub(crate) async fn redrive<S>(gate: Arc<acp::ExternalDocumentAcp<S>>)
where
    S: storage::corekv::Store + 'static,
{
    match gate.redrive_owed().await {
        Ok(report) if report.settled > 0 => tracing::info!(
            settled = report.settled,
            failed = report.failed,
            "Settled ACP registrations owed from a previous run"
        ),
        Ok(_) => {}
        Err(error) => tracing::warn!(
            %error,
            "Could not read owed ACP registrations; their documents stay readable only by their creators"
        ),
    }
    acp::drain_owed_changes(gate).await;
}
