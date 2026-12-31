//! Why a stream ends before its caller leaves.

use std::future::pending;
use std::pin::pin;
use std::time::Duration;

use db::nac::{NacListener, NacWatch};
use defra_core::{RequestContext, P2P_API_REFUSED};
use futures::future::{select, Either};
use web_time::{SystemTime, UNIX_EPOCH};

use crate::rpc::frame::Failure;

/// What the expired token's stream is told.
pub(super) const TOKEN_EXPIRED: &str = "auth token has expired";

/// What ends a stream: `None` when the node shuts down, the reason otherwise.
///
/// The token's end is a timer, and a change of node access control a news
/// listener, so a quiet stream ends too. `first` was registered before the
/// first look at node access control, so a change after it is never missed; its
/// count is the one the stream opened at. Without a watch only the token and
/// shutdown end the stream, and each result is still checked.
pub(super) async fn ends<'a>(
    edge: &edge::Edge,
    context: &RequestContext,
    watch: Option<&'a NacWatch>,
    first: Option<NacListener<'a>>,
    development: bool,
) -> Option<Failure> {
    let shutdown = pin!(edge.closing());
    let expiry = pin!(token_expiry(edge, context));
    let nac = pin!(nac_went_off(watch, first, development));
    match select(shutdown, select(expiry, nac)).await {
        Either::Left(((), _)) => None,
        Either::Right((Either::Left((reason, _)) | Either::Right((reason, _)), _)) => reason,
    }
}

/// Ready once the token's end passed, or `None` once the node stops.
async fn token_expiry(edge: &edge::Edge, context: &RequestContext) -> Option<Failure> {
    let Some(expiration) = context.authorization_expiration() else {
        return pending().await;
    };
    loop {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        if !context.authorization_valid_at(now.as_secs()) {
            return Some(Failure::new(403, TOKEN_EXPIRED));
        }
        // A sleep that ends early on a stopping runtime must not spin.
        if edge.is_closed() {
            return None;
        }
        edge.sleep(left(expiration, now)).await;
    }
}

/// How long until the Unix second `expiration`, to the fraction of a second.
fn left(expiration: u64, now: Duration) -> Duration {
    Duration::from_secs(expiration).saturating_sub(now)
}

/// Ready once node access control went off since the stream opened, even when
/// it is on again; `None` never, as development mode serves with it off.
async fn nac_went_off<'a>(
    watch: Option<&'a NacWatch>,
    first: Option<NacListener<'a>>,
    development: bool,
) -> Option<Failure> {
    let (Some(watch), Some(mut listener), false) = (watch, first, development) else {
        return pending().await;
    };
    let opened_at = listener.off_count();
    loop {
        (&mut listener).await;
        // Registered before the count is read, as at the open.
        listener = watch.listener();
        if listener.off_count() != opened_at {
            return Some(Failure::new(403, P2P_API_REFUSED));
        }
    }
}

#[cfg(test)]
#[path = "ending_tests.rs"]
mod tests;
