use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use rapidhash::RapidHashSet;
use regolith::sync::Atom;

use crate::error::{Error, Result};
use crate::message::{DocSyncReply, DocSyncRequest, MAX_DOC_IDS};
use crate::rt::time::Instant;
use crate::transport::PeerId;

pub(crate) const MAX_DOC_SYNC_CONTINUATION_PAGES: u32 = 1024;
const DOC_SYNC_EXPECTATION_TTL: Duration = Duration::from_secs(60);
pub(crate) const MAX_TRACKED_DOC_SYNC_REQUESTS: usize = 256;

/// What the requester expects the server to answer for one DocSync request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocSyncExpectation {
    pub(crate) doc_ids: Vec<String>,
    paging: bool,
    pub(crate) start_after: Option<String>,
    pub(crate) followers_only: bool,
    pub(crate) page: u32,
    pub(crate) snapshot: Option<String>,
}

/// The continuation the requester sends after accepting a reply page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocSyncNext {
    pub(crate) doc_ids: Vec<String>,
    pub(crate) start_after: Option<String>,
    pub(crate) followers_only: bool,
    pub(crate) page: u32,
    pub(crate) snapshot: String,
}

impl DocSyncExpectation {
    pub(crate) fn initial(doc_ids: Vec<String>, paging: bool) -> Self {
        Self {
            doc_ids,
            paging,
            start_after: None,
            followers_only: false,
            page: 0,
            snapshot: None,
        }
    }

    pub(crate) fn from_request(request: &DocSyncRequest) -> Self {
        Self {
            doc_ids: request.doc_ids.clone(),
            paging: request.paging,
            start_after: request.start_after.clone(),
            followers_only: request.followers_only,
            page: request.page,
            snapshot: request.snapshot.clone(),
        }
    }

    pub(crate) fn validate(&self, reply: &DocSyncReply) -> Result<Option<DocSyncNext>> {
        if reply.page != self.page {
            return Err(invalid("reply page does not match the request"));
        }
        if reply.current_after != self.start_after {
            return Err(invalid("reply cursor does not match the request"));
        }
        if reply.results.len() > MAX_DOC_IDS {
            return Err(invalid(
                "reply contains more documents than one page allows",
            ));
        }
        let paged_reply = reply.page != 0
            || reply.snapshot.is_some()
            || reply.current_after.is_some()
            || reply.next_after.is_some()
            || reply.next_followers_only
            || !reply.next_doc_ids.is_empty();
        if !paged_reply {
            // Legacy peers reply without paging metadata even if asked for it.
            return Ok(None);
        }
        if !self.paging {
            return Err(invalid("reply advertised paging for an unpaged request"));
        }
        if self.page > 0 {
            let snapshot = reply
                .snapshot
                .as_deref()
                .ok_or_else(|| invalid("follower reply omitted its snapshot"))?;
            if self.snapshot.as_deref() != Some(snapshot) {
                return Err(invalid("source document heads changed between pages"));
            }
        }
        if !reply.next_doc_ids.is_empty() && reply.next_doc_ids != self.doc_ids {
            return Err(invalid("reply changed the requested document IDs"));
        }

        let requested: RapidHashSet<&str> = self.doc_ids.iter().map(String::as_str).collect();
        if reply
            .results
            .iter()
            .any(|item| (self.page == 0) != requested.contains(item.doc_id.as_str()))
        {
            return Err(invalid(
                "reply returned a document outside the requested or follower page",
            ));
        }

        if self.page == 0 && reply.next_after.is_some() {
            return Err(invalid(
                "the requested-document page cannot carry a follower cursor",
            ));
        }
        if self.page > 0 && reply.next_followers_only {
            return Err(invalid(
                "a follower page cannot restart the requested-document page",
            ));
        }
        if let (Some(current), Some(next)) =
            (self.start_after.as_deref(), reply.next_after.as_deref())
        {
            if next <= current {
                return Err(invalid("reply cursor did not advance"));
            }
        }

        if reply.next_followers_only {
            let snapshot = reply
                .snapshot
                .clone()
                .ok_or_else(|| invalid("paginated reply omitted its snapshot"))?;
            return Ok(Some(DocSyncNext {
                doc_ids: self.doc_ids.clone(),
                start_after: None,
                followers_only: true,
                page: self.page + 1,
                snapshot,
            }));
        }

        let Some(next_after) = reply.next_after.clone() else {
            return Ok(None);
        };
        let snapshot = reply
            .snapshot
            .clone()
            .ok_or_else(|| invalid("paginated reply omitted its snapshot"))?;
        if reply.page >= MAX_DOC_SYNC_CONTINUATION_PAGES {
            return Err(invalid("reply exceeded the continuation page bound"));
        }
        Ok(Some(DocSyncNext {
            doc_ids: self.doc_ids.clone(),
            start_after: Some(next_after),
            followers_only: true,
            page: self.page + 1,
            snapshot,
        }))
    }
}

fn invalid(message: &str) -> Error {
    Error::Transport(format!("invalid DocSync continuation: {message}"))
}

struct TimedExpectation {
    peer_id: PeerId,
    message_id: String,
    expectation: DocSyncExpectation,
    inserted_at: Instant,
}

impl TimedExpectation {
    fn matches(&self, peer: &PeerId, message: &str) -> bool {
        &self.peer_id == peer && self.message_id == message
    }
}

/// A bounded record of sent requests whose replies have not arrived.
#[derive(Default)]
pub(crate) struct DocSyncRequestTable {
    requests: Atom<VecDeque<Arc<TimedExpectation>>>,
}

impl DocSyncRequestTable {
    /// Stores the request and reports whether it displaced a live request.
    pub(crate) fn insert(
        &self,
        peer_id: PeerId,
        message_id: String,
        expectation: DocSyncExpectation,
    ) -> bool {
        let mut evicted = false;
        self.requests.rcu(|current| {
            let mut requests = current.clone();
            let now = Instant::now();
            Self::prune_expired(&mut requests, now);
            requests.retain(|entry| !entry.matches(&peer_id, &message_id));
            evicted = requests.len() == MAX_TRACKED_DOC_SYNC_REQUESTS;
            if evicted {
                requests.pop_front();
            }
            requests.push_back(Arc::new(TimedExpectation {
                peer_id: peer_id.clone(),
                message_id: message_id.clone(),
                expectation: expectation.clone(),
                inserted_at: now,
            }));
            requests
        });
        evicted
    }

    pub(crate) fn take(&self, peer_id: &PeerId, message_id: &str) -> Option<DocSyncExpectation> {
        if !self.requests.peek(|requests| {
            requests
                .iter()
                .any(|entry| entry.matches(peer_id, message_id))
        }) {
            return None;
        }
        let mut removed = None;
        self.requests.rcu(|current| {
            let mut requests = current.clone();
            Self::prune_expired(&mut requests, Instant::now());
            removed = requests
                .iter()
                .position(|entry| entry.matches(peer_id, message_id))
                .and_then(|index| requests.remove(index));
            requests
        });
        removed.map(|entry| entry.expectation.clone())
    }

    fn prune_expired(requests: &mut VecDeque<Arc<TimedExpectation>>, now: Instant) {
        while requests
            .front()
            .is_some_and(|entry| now.duration_since(entry.inserted_at) > DOC_SYNC_EXPECTATION_TTL)
        {
            requests.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::DocSyncItem;

    fn reply(page: u32) -> DocSyncReply {
        DocSyncReply {
            results: Vec::new(),
            page,
            snapshot: Some("sha256:first".to_string()),
            ..DocSyncReply::default()
        }
    }

    #[test]
    fn a_continuation_uses_the_requesters_ids_and_advances_its_own_cursor() {
        let expected = DocSyncExpectation {
            doc_ids: vec!["parent".to_string()],
            paging: true,
            start_after: Some("parent:chunk-1".to_string()),
            followers_only: true,
            page: 2,
            snapshot: Some("sha256:first".to_string()),
        };
        let mut reply = reply(2);
        reply.current_after = Some("parent:chunk-1".to_string());
        reply.next_after = Some("parent:chunk-2".to_string());
        reply.next_doc_ids = vec!["parent".to_string()];

        let next = expected.validate(&reply).unwrap().unwrap();
        assert_eq!(next.doc_ids, expected.doc_ids);
        assert_eq!(next.start_after.as_deref(), Some("parent:chunk-2"));
        assert_eq!(next.page, 3);
    }

    #[test]
    fn a_full_request_table_evicts_only_its_oldest_request() {
        let table = DocSyncRequestTable::default();
        let peer = PeerId::new("peer".to_string());
        let expectation = DocSyncExpectation::initial(vec!["parent".to_string()], true);
        for id in 0..MAX_TRACKED_DOC_SYNC_REQUESTS {
            assert!(!table.insert(peer.clone(), id.to_string(), expectation.clone()));
        }

        assert!(table.insert(peer.clone(), "new".to_string(), expectation.clone()));
        assert_eq!(table.take(&peer, "0"), None);
        assert_eq!(table.take(&peer, "1"), Some(expectation.clone()));
        assert_eq!(table.take(&peer, "new"), Some(expectation));
    }

    #[test]
    fn a_legacy_reply_can_carry_the_document_and_its_followers() {
        let result = |name: &str| DocSyncItem {
            doc_id: name.to_string(),
            heads: vec![vec![1]],
        };
        let legacy = DocSyncReply {
            results: vec![result("parent"), result("chunk-1")],
            ..DocSyncReply::default()
        };

        for paging in [false, true] {
            let expected = DocSyncExpectation::initial(vec!["parent".to_string()], paging);
            assert_eq!(expected.validate(&legacy).unwrap(), None);
        }
    }

    #[test]
    fn an_unpaged_request_cannot_be_turned_into_a_continuation() {
        let expected = DocSyncExpectation::initial(vec!["parent".to_string()], false);
        let mut paged = reply(0);
        paged.next_followers_only = true;
        assert!(expected.validate(&paged).is_err());
    }

    #[test]
    fn a_reply_cannot_choose_new_requested_ids() {
        let expected = DocSyncExpectation::initial(vec!["parent".to_string()], true);
        let mut reply = reply(0);
        reply.next_followers_only = true;
        reply.next_doc_ids = vec!["never-requested".to_string()];

        assert!(expected.validate(&reply).is_err());
    }

    #[test]
    fn a_reply_cannot_repeat_the_previous_cursor() {
        let expected = DocSyncExpectation {
            doc_ids: vec!["parent".to_string()],
            paging: true,
            start_after: Some("parent:chunk-2".to_string()),
            followers_only: true,
            page: 3,
            snapshot: Some("sha256:first".to_string()),
        };
        let mut reply = reply(3);
        reply.current_after = expected.start_after.clone();
        reply.next_after = expected.start_after.clone();
        reply.next_doc_ids = expected.doc_ids.clone();

        assert!(expected.validate(&reply).is_err());
    }

    #[test]
    fn a_changed_parent_snapshot_stops_the_continuation() {
        let expected = DocSyncExpectation {
            doc_ids: vec!["parent".to_string()],
            paging: true,
            start_after: Some("parent:chunk-2".to_string()),
            followers_only: true,
            page: 3,
            snapshot: Some("sha256:first".to_string()),
        };
        let mut reply = reply(3);
        reply.current_after = expected.start_after.clone();
        reply.next_after = Some("parent:chunk-3".to_string());
        reply.next_doc_ids = expected.doc_ids.clone();
        reply.snapshot = Some("sha256:second".to_string());

        assert!(expected.validate(&reply).is_err());
    }

    #[test]
    fn a_follower_page_cannot_return_the_requested_document_again() {
        let expected = DocSyncExpectation {
            doc_ids: vec!["parent".to_string()],
            paging: true,
            start_after: None,
            followers_only: true,
            page: 1,
            snapshot: Some("sha256:first".to_string()),
        };
        let mut reply = reply(1);
        reply.results.push(DocSyncItem {
            doc_id: "parent".to_string(),
            heads: vec![vec![1]],
        });

        assert!(expected.validate(&reply).is_err());
    }
}
