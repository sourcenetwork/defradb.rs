use super::state::pick_peer;
use super::{FetchId, PieceFetches, Step};

impl<Request> PieceFetches<Request>
where
    Request: Clone,
{
    pub(super) fn fill(&mut self) {
        while self.running.len() < self.limits.node {
            let Some(read_id) = self
                .reads
                .iter()
                .find(|(_, read)| !read.queue.is_empty() && read.running < self.limits.read)
                .map(|(id, _)| *id)
            else {
                break;
            };
            let Some(key) = self
                .reads
                .get_mut(&read_id)
                .and_then(|read| read.queue.pop_front())
            else {
                break;
            };
            let Some(fetch) = self.fetches.get(&key) else {
                continue;
            };
            if fetch.running.is_some() {
                continue;
            }
            let loads = self.peer_loads();
            let holder = self.holders.get(&key.root);
            let peer = pick_peer(&self.peers, &loads, &self.bad_peers, &fetch.failed, holder);
            let Some(peer) = peer else {
                if let Some(read) = self.reads.get_mut(&read_id) {
                    read.queue.push_front(key);
                }
                break;
            };
            let fetch_id = FetchId::new(self.next_fetch);
            self.next_fetch = self.next_fetch.wrapping_add(1);
            let request = fetch.request.clone();
            if let Some(fetch) = self.fetches.get_mut(&key) {
                fetch.running = Some((fetch_id, peer.clone()));
            }
            if let Some(read) = self.reads.get_mut(&read_id) {
                read.running += 1;
            }
            self.running.insert(fetch_id, key);
            self.steps.push_back(Step::Send {
                fetch: fetch_id,
                peer,
                request,
            });
        }
    }

    fn peer_loads(&self) -> Vec<usize> {
        let mut loads = vec![0usize; self.peers.len()];
        for key in self.running.values() {
            let Some((_, running)) = self
                .fetches
                .get(key)
                .and_then(|fetch| fetch.running.as_ref())
            else {
                continue;
            };
            let Some(index) = self.peers.iter().position(|peer| peer == running) else {
                continue;
            };
            if let Some(load) = loads.get_mut(index) {
                *load += 1;
            }
        }
        loads
    }
}
