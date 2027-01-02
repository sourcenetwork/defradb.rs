use std::sync::Arc;

use crate::P2PResult;
use rapidhash::RapidHashSet;

use crate::doc_sync::dispatch::DocSyncDispatch;
use crate::P2PError;

type DocSyncRequestObserver<P> = dyn Fn(&P, &p2p::message::DocSyncRequest) + Send + Sync;

/// Explicit document sync: ask every connected peer for `doc_ids`, then wait
/// for the merges those requests trigger.
///
/// `overall_timeout` and `parallelism` are the caller's: pinc waits 10s and
/// dispatches up to `SyncConfig::max_active_completions` sends at once, 16 by
/// default. A send confirms a reply, so a silent peer with nothing merged is
/// reported as a timeout.
///
/// `Ok` returned before the timeouts means every asked document merged. `Ok`
/// after the idle or overall timeout means only that the sync stopped
/// waiting.
#[cfg(test)]
pub(crate) async fn sync_documents<D>(
    dispatch: Arc<D>,
    event_bus: &dyn events::Bus,
    network: &p2p::network::Network,
    doc_ids: Vec<String>,
    overall_timeout: std::time::Duration,
    parallelism: usize,
) -> P2PResult<()>
where
    D: DocSyncDispatch + 'static,
    D::Peer: Clone + std::fmt::Display + 'static,
{
    sync_documents_tracked(
        dispatch,
        event_bus,
        network,
        doc_ids,
        overall_timeout,
        parallelism,
        Arc::new(|_, _| {}),
    )
    .await
}

/// [`sync_documents`] with a callback for every request immediately before it
/// is sent, so the coordinator can bind the eventual reply to local state.
pub(crate) async fn sync_documents_tracked<D>(
    dispatch: Arc<D>,
    event_bus: &dyn events::Bus,
    network: &p2p::network::Network,
    doc_ids: Vec<String>,
    overall_timeout: std::time::Duration,
    parallelism: usize,
    on_request: Arc<DocSyncRequestObserver<D::Peer>>,
) -> P2PResult<()>
where
    D: DocSyncDispatch + 'static,
    D::Peer: Clone + std::fmt::Display + 'static,
{
    let connected_peers = dispatch.connected_peers().await?;
    if connected_peers.is_empty() {
        return Err(P2PError::transport("no connected peers to sync with"));
    }

    let mut sub = event_bus.subscribe(&[events::EventName::MergeComplete]);
    // A merge is reported more than once (by the merge handler and by the
    // replication loop), and again when another peer sends a head already
    // held, so completion is the set of asked documents seen merged, not a
    // count of reports (proofs/tla/DocSyncCompletion.tla). A document whose
    // every advertised head is merged here already is reported when its reply
    // arrives (`SyncEvent::HeadsAlreadyMerged`), so it does not hold the sync.
    let doc_set: RapidHashSet<String> = doc_ids.iter().cloned().collect();
    let mut merged = RapidHashSet::<String>::default();
    let mut last_unanswered = 0;
    let mut dispatched = false;
    let idle_timeout = std::time::Duration::from_secs(3);
    let start = web_time::Instant::now();
    // The first attempt asks for everything at once; later ones ask in parts.
    let mut requests: Vec<Vec<String>> = vec![doc_ids.clone()];

    for _attempt in 0..3 {
        // Completion first: asking for nothing is not a timeout.
        if merged.len() >= doc_set.len() {
            break;
        }
        // Go builds an already-expired context from a zero or negative timeout
        // and reports `ErrTimeoutDocSync` rather than success
        // (`sync_doc.go:155-158`). Once requests have gone out, a quiet peer is
        // indistinguishable from one with nothing to send, so only the
        // never-dispatched exit is an error.
        if start.elapsed() >= overall_timeout {
            if !dispatched {
                event_bus.unsubscribe(sub.id());
                return Err(P2PError::transport("timeout while syncing doc"));
            }
            break;
        }

        // Every request of this attempt goes out before the wait, so one
        // attempt asks as much as the previous one failed to get.
        let mut any_sent = false;
        let mut unanswered = 0;
        for part in &requests {
            let mut request = p2p::message::DocSyncRequest::new(part.clone()).with_paging();
            if let Err(error) = dispatch.sign_request(&mut request) {
                event_bus.unsubscribe(sub.id());
                return Err(error);
            }

            // No request reached any peer, so nothing can arrive. Unlike a merge
            // shortfall — where a peer legitimately has nothing newer to send —
            // this has no benign reading, so it is an error rather than a silent
            // success. Go reports its equivalent (a failed topic publish) the same
            // way.
            let remaining = overall_timeout.saturating_sub(start.elapsed());
            let outcome = send_requests(
                &dispatch,
                network,
                &connected_peers,
                request,
                parallelism,
                remaining,
                &on_request,
            )
            .await;
            any_sent |= outcome.any_sent;
            unanswered += outcome.unanswered;
        }
        if !any_sent {
            event_bus.unsubscribe(sub.id());
            return Err(P2PError::transport(
                "no doc-sync request could be sent to any connected peer",
            ));
        }
        last_unanswered = unanswered;
        dispatched = true;

        // Idle completion: exit after `idle_timeout` with no MergeComplete
        // events, even when zero merges arrived. Requiring a minimum merge
        // count held HTTP handlers for the full overall timeout when peers had
        // nothing to contribute — e.g. source-side explicit sync while
        // collection replication delivers the doc out of band.
        let mut last_merge = web_time::Instant::now();
        while merged.len() < doc_set.len() && start.elapsed() < overall_timeout {
            if last_merge.elapsed() > idle_timeout {
                break;
            }

            match p2p::rt::time::timeout(std::time::Duration::from_millis(100), sub.recv()).await {
                Ok(Some(msg)) => {
                    if let Some(data) = msg.as_merge_complete() {
                        if doc_set.contains(&data.doc_id) {
                            merged.insert(data.doc_id.clone());
                            last_merge = web_time::Instant::now();
                        }
                    }
                }
                Ok(None) => break,
                Err(_) => {}
            }
        }

        // The next attempt asks again in smaller requests, each holding a
        // document this one still misses.
        let missing: RapidHashSet<String> = doc_ids
            .iter()
            .filter(|doc_id| !merged.contains(*doc_id))
            .cloned()
            .collect();
        requests = next_requests(&requests, &missing);
    }

    event_bus.unsubscribe(sub.id());

    // Go errors when a peer it was waiting on never answered and nothing came
    // back (`sync_doc.go:155-158`).
    if last_unanswered > 0 && merged.is_empty() {
        return Err(P2PError::transport("timeout while syncing doc"));
    }
    Ok(())
}

/// The requests of the next attempt: each request of `previous` split into at
/// most four parts, keeping only the parts that hold a document in `missing`.
/// A kept part goes with every document it holds, already merged ones too, so
/// their followers arrive as well.
fn next_requests(previous: &[Vec<String>], missing: &RapidHashSet<String>) -> Vec<Vec<String>> {
    previous
        .iter()
        .flat_map(|request| split_into_four(request))
        .filter(|part| part.iter().any(|doc_id| missing.contains(doc_id)))
        .collect()
}

/// Splits `doc_ids` into at most four parts, none of them empty.
fn split_into_four(doc_ids: &[String]) -> Vec<Vec<String>> {
    let part_len = doc_ids.len().div_ceil(4).max(1);
    doc_ids.chunks(part_len).map(<[String]>::to_vec).collect()
}

/// What one dispatch round achieved.
///
/// `unanswered` counts peers whose send failed or was cut off by the caller's
/// deadline: peers that did not reply.
struct DispatchOutcome {
    any_sent: bool,
    unanswered: usize,
}

/// Sends `request` to every peer, at most `parallelism` at a time, and reports
/// what the round achieved.
///
/// `remaining` bounds the round as a whole. It is converted to one absolute
/// deadline before the first spawn, because refills spawn after a `join_next`
/// and a relative timeout would hand each wave a fresh budget.
async fn send_requests<D>(
    dispatch: &Arc<D>,
    network: &p2p::network::Network,
    peers: &[D::Peer],
    request: p2p::message::DocSyncRequest,
    parallelism: usize,
    remaining: std::time::Duration,
    on_request: &Arc<DocSyncRequestObserver<D::Peer>>,
) -> DispatchOutcome
where
    D: DocSyncDispatch + 'static,
    D::Peer: Clone + std::fmt::Display + 'static,
{
    let mut peer_iter = peers.iter().cloned();
    let mut tasks = edge::TaskSet::new(network.edge().clone());
    let now = p2p::rt::time::Instant::now();
    let deadline = now
        .checked_add(remaining)
        .unwrap_or_else(|| now + std::time::Duration::from_secs(86_400 * 365));
    let mut outcome = DispatchOutcome {
        any_sent: false,
        unanswered: 0,
    };

    loop {
        while tasks.len() < parallelism {
            let Some(peer) = peer_iter.next() else {
                break;
            };
            let dispatch = Arc::clone(dispatch);
            let request = request.clone();
            let on_request = Arc::clone(on_request);
            tasks.spawn(async move {
                on_request(&peer, &request);
                let result = p2p::rt::time::timeout(
                    deadline.saturating_duration_since(p2p::rt::time::Instant::now()),
                    dispatch.send_doc_sync_request(&peer, request),
                )
                .await;
                (peer, result)
            });
        }

        if tasks.is_empty() {
            break;
        }

        match tasks.join_next().await {
            Some(Ok((peer, Ok(Ok(()))))) => {
                outcome.any_sent = true;
                tracing::debug!(peer_id = %peer, "sent DocSync request");
            }
            Some(Ok((peer, Ok(Err(error))))) => {
                outcome.unanswered += 1;
                tracing::warn!(peer_id = %peer, error = %error, "failed to send DocSync request");
            }
            Some(Ok((peer, Err(_)))) => {
                outcome.unanswered += 1;
                tracing::warn!(peer_id = %peer, "DocSync request outlived the caller deadline");
            }
            Some(Err(error)) => {
                outcome.unanswered += 1;
                tracing::warn!(error = %error, "DocSync dispatch task failed");
            }
            None => break,
        }
    }

    outcome
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::time::Duration;

    use crate::doc_sync::test_support::{
        merge_report, FailingDispatch, MixedDispatch, RecordingDispatch, ReportingDispatch,
        SlowDispatch,
    };
    use rapidhash::RapidHashSet;

    /// #1299: with peers present and every send failing, the sync must report
    /// an error rather than success. The attempt count is asserted first — it
    /// is what proves the dispatch loop actually tried every peer instead of
    /// short-circuiting somewhere earlier.
    #[nuclei::test]
    async fn all_sends_failing_is_an_error() {
        let dispatch = Arc::new(FailingDispatch::with_peers(2));
        let bus = Arc::new(events::ChannelBus::default());

        let result = super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &p2p::network::Network::on(edge::testing::edge()),
            vec!["bae-does-not-matter".to_string()],
            Duration::from_millis(50),
            2,
        )
        .await;

        assert!(
            dispatch.send_attempts.load(Ordering::SeqCst) >= 2,
            "every connected peer should have been attempted"
        );
        let error = result.expect_err("no request reached a peer, so sync must fail");
        assert!(
            error
                .to_string()
                .contains("no doc-sync request could be sent"),
            "expected a no-send error, got: {error}"
        );
    }

    /// #1314 review: a send is bounded by its own 30s request/response
    /// timeout, so an unbounded dispatch outruns any shorter caller deadline.
    /// The wall clock is the assertion — before the bound this took ~30s
    /// against a 200ms budget.
    #[nuclei::test]
    async fn dispatch_is_bounded_by_the_caller_deadline() {
        let dispatch = Arc::new(SlowDispatch::new(2, Duration::from_secs(30)));
        let bus = Arc::new(events::ChannelBus::default());
        let started = web_time::Instant::now();

        let result = super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &p2p::network::Network::on(edge::testing::edge()),
            vec!["bae-does-not-matter".to_string()],
            Duration::from_millis(200),
            2,
        )
        .await;

        assert!(
            started.elapsed() < Duration::from_secs(5),
            "dispatch outran the caller deadline, taking {:?}",
            started.elapsed()
        );
        result.expect_err("no send completed inside the budget, so sync must fail");
    }

    /// #1314 review: the budget is one deadline for the whole round, not a
    /// fresh one per peer. Refills spawn after a `join_next`, so a relative
    /// timeout would restart the budget on every wave — with pinc's default
    /// parallelism of 16, any node with more peers than that overruns the
    /// caller's deadline by roughly one budget per wave. Three peers at
    /// parallelism 1 is the smallest shape that has waves at all.
    #[nuclei::test]
    async fn the_deadline_covers_the_whole_round_not_each_wave() {
        let dispatch = Arc::new(SlowDispatch::new(3, Duration::from_millis(500)));
        let bus = Arc::new(events::ChannelBus::default());
        let started = web_time::Instant::now();

        let _ = super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &p2p::network::Network::on(edge::testing::edge()),
            vec!["bae-does-not-matter".to_string()],
            Duration::from_millis(600),
            1,
        )
        .await;

        assert!(
            started.elapsed() < Duration::from_millis(1000),
            "each wave restarted the budget, taking {:?}",
            started.elapsed()
        );
    }

    /// #1314 review: one peer answered, one stayed silent, nothing merged.
    /// That is Go's `pendingPeers` condition (`sync_doc.go:155-158`), so it is
    /// a timeout, not a success.
    #[nuclei::test]
    async fn silent_peer_with_no_merges_is_a_timeout() {
        let dispatch = Arc::new(MixedDispatch::new(2, 1));
        let bus = Arc::new(events::ChannelBus::default());

        let error = super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &p2p::network::Network::on(edge::testing::edge()),
            vec!["bae-does-not-matter".to_string()],
            Duration::from_millis(200),
            2,
        )
        .await
        .expect_err("a silent peer with nothing merged is a timeout");

        assert!(
            error.to_string().contains("timeout while syncing doc"),
            "expected a timeout, got: {error}"
        );
    }

    /// #3468: a merge reported twice does not stand for a second document, so
    /// the sync waits for each document it asked for. The doubled report is
    /// published from inside the send, so the sync has subscribed by then.
    #[nuclei::test]
    async fn a_merge_reported_twice_counts_as_one_document() {
        use events::Bus as _;
        use futures::future::{select, Either};

        let bus = Arc::new(events::ChannelBus::default());
        let dispatch = Arc::new(ReportingDispatch::new(
            Arc::clone(&bus),
            &["bae-first", "bae-first"],
        ));
        let network = p2p::network::Network::on(edge::testing::edge());
        let mut sync = Box::pin(super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &network,
            vec!["bae-first".to_string(), "bae-second".to_string()],
            Duration::from_secs(30),
            1,
        ));
        // Shorter than the sync's 3 s idle timeout: only its completion rule
        // could end it inside either window.
        let window = || Box::pin(edge::testing::edge().sleep(Duration::from_secs(1)));

        let early = select(sync.as_mut(), window()).await;
        assert!(
            matches!(early, Either::Right(_)),
            "the sync returned while bae-second had not merged"
        );

        bus.publish(merge_report("bae-second"));
        match select(sync, window()).await {
            Either::Left((result, _)) => result.expect("both documents merged"),
            Either::Right(_) => panic!("the sync kept waiting after both documents merged"),
        }
    }

    /// #1314 review: `timeout: "0"` is valid Go input. With peers and
    /// documents present it leaves the deadline already expired, so no request
    /// is ever sent — the deadline-expired-with-no-response case, not a
    /// success.
    #[nuclei::test]
    async fn already_expired_deadline_is_a_timeout() {
        let dispatch = Arc::new(MixedDispatch::new(1, 0));
        let bus = Arc::new(events::ChannelBus::default());

        let error = super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &p2p::network::Network::on(edge::testing::edge()),
            vec!["bae-does-not-matter".to_string()],
            Duration::ZERO,
            1,
        )
        .await
        .expect_err("an expired deadline dispatches nothing, so it is a timeout");

        assert!(
            error.to_string().contains("timeout while syncing doc"),
            "expected a timeout, got: {error}"
        );
    }

    /// Completion is checked before the deadline so an empty `docIDs` — which
    /// the handler does not reject — keeps returning `Ok` instead of becoming
    /// a timeout for having dispatched nothing.
    #[nuclei::test]
    async fn empty_doc_ids_is_not_a_timeout() {
        let dispatch = Arc::new(MixedDispatch::new(1, 0));
        let bus = Arc::new(events::ChannelBus::default());

        super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &p2p::network::Network::on(edge::testing::edge()),
            Vec::new(),
            Duration::ZERO,
            1,
        )
        .await
        .expect("nothing was asked for, so nothing failed");
    }

    /// The benign case the narrow rule protects: requests went out, peers had
    /// nothing newer to send, and the deadline expired. Go's loop succeeds
    /// when its peers answer with empty results, so this must not become an
    /// error.
    #[nuclei::test]
    async fn deadline_after_a_successful_dispatch_is_not_a_timeout() {
        let dispatch = Arc::new(MixedDispatch::new(1, 0));
        let bus = Arc::new(events::ChannelBus::default());

        super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &p2p::network::Network::on(edge::testing::edge()),
            vec!["bae-does-not-matter".to_string()],
            Duration::from_millis(200),
            1,
        )
        .await
        .expect("dispatch succeeded and the peer had nothing to send");
    }

    fn ids(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    /// A request is split into at most four parts, never an empty one.
    #[test]
    fn a_request_splits_into_at_most_four_parts() {
        assert!(super::split_into_four(&[]).is_empty());
        assert_eq!(super::split_into_four(&ids(&["a"])), vec![ids(&["a"])]);
        assert_eq!(
            super::split_into_four(&ids(&["a", "b", "c"])),
            vec![ids(&["a"]), ids(&["b"]), ids(&["c"])]
        );
        assert_eq!(
            super::split_into_four(&ids(&["a", "b", "c", "d", "e", "f", "g", "h"])),
            vec![
                ids(&["a", "b"]),
                ids(&["c", "d"]),
                ids(&["e", "f"]),
                ids(&["g", "h"])
            ]
        );
        let parts = super::split_into_four(&ids(&["a", "b", "c", "d", "e"]));
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|part| !part.is_empty()));
        assert_eq!(parts.concat(), ids(&["a", "b", "c", "d", "e"]));
    }

    /// Only the parts holding a document still missing are asked again, and a
    /// part goes with every document it holds.
    #[test]
    fn the_next_attempt_keeps_only_parts_holding_a_missing_document() {
        let missing: RapidHashSet<String> = ids(&["e"]).into_iter().collect();
        let previous = vec![ids(&["a", "b", "c", "d", "e", "f", "g", "h"])];
        assert_eq!(
            super::next_requests(&previous, &missing),
            vec![ids(&["e", "f"])],
            "the part holding a missing document goes whole"
        );
    }

    /// A request that still misses a document is asked again in parts on the
    /// next attempt.
    #[nuclei::test]
    async fn a_retry_asks_in_parts_holding_the_missing_documents() {
        use futures::future::{select, Either};

        let bus = Arc::new(events::ChannelBus::default());
        let docs = [
            "bae-1", "bae-2", "bae-3", "bae-4", "bae-5", "bae-6", "bae-7", "bae-8",
        ];
        let dispatch = Arc::new(RecordingDispatch::new(
            Arc::clone(&bus),
            &["bae-1", "bae-2"],
        ));
        let network = p2p::network::Network::on(edge::testing::edge());
        let mut sync = Box::pin(super::sync_documents(
            Arc::clone(&dispatch),
            bus.as_ref(),
            &network,
            ids(&docs),
            Duration::from_secs(30),
            1,
        ));
        // Past the sync's 3 s idle timeout, inside its second attempt.
        let window = || Box::pin(edge::testing::edge().sleep(Duration::from_millis(5000)));
        if let Either::Left(_) = select(sync.as_mut(), window()).await {
            panic!("the sync finished while documents were missing");
        }

        let asked = dispatch.asked();
        assert_eq!(
            asked.first(),
            Some(&ids(&docs)),
            "the first attempt asks for everything at once: {asked:?}"
        );
        assert_eq!(
            asked.get(1),
            Some(&ids(&["bae-3", "bae-4"])),
            "the retry splits the request and drops a part that misses nothing: {asked:?}"
        );
    }
}
