use cid::Cid;
use rapidhash::RapidHashMap;
use relationship_log::Chain;

use super::PolicyRevision;

/// Every revision of one policy a node holds, settled by the fork rule.
pub struct PolicyChain {
    pub policy_id: String,
    pub genesis: Cid,
    pub chain: Chain<Cid>,
    pub revisions: RapidHashMap<Cid, PolicyRevision>,
}

impl PolicyChain {
    /// The policy's owner, named by its genesis.
    pub fn owner(&self) -> &str {
        &self.revisions[&self.genesis].body.owner
    }

    pub fn current(&self) -> &Cid {
        self.chain.current().unwrap_or(&self.genesis)
    }

    /// `revision` and every revision it follows, the genesis first; `None`
    /// when one of them is not held.
    pub fn history(&self, revision: &Cid) -> Option<Vec<&PolicyRevision>> {
        let mut history = Vec::new();
        let mut at = Some(*revision);
        while let Some(cid) = at {
            let held = self.revisions.get(&cid)?;
            history.push(held);
            at = held.body.follows;
        }
        history.reverse();
        Some(history)
    }

    pub fn info(&self) -> Vec<acp::PolicyRevisionInfo> {
        let mut infos: Vec<acp::PolicyRevisionInfo> = self
            .revisions
            .iter()
            .map(|(cid, revision)| acp::PolicyRevisionInfo {
                policy_id: self.policy_id.clone(),
                cid: cid.to_string(),
                follows: revision.body.follows.map(|f| f.to_string()),
                owner: revision.body.owner.clone(),
                state: self.state(cid),
                forked: revision
                    .body
                    .follows
                    .is_some_and(|follows| self.chain.forks().contains_key(&follows)),
            })
            .collect();
        infos.sort_by_key(|info| {
            let position = info
                .cid
                .parse::<Cid>()
                .ok()
                .and_then(|cid| self.chain.position(&cid));
            (position.unwrap_or(usize::MAX), info.cid.clone())
        });
        infos
    }

    pub fn state(&self, cid: &Cid) -> acp::RevisionState {
        if self.chain.current() == Some(cid) {
            acp::RevisionState::Current
        } else if self.chain.position(cid).is_some() {
            acp::RevisionState::InForce
        } else if self.chain.void().contains(cid) {
            acp::RevisionState::Void
        } else {
            acp::RevisionState::Detached
        }
    }
}
