//! Where a node's DAC policies live.

use std::sync::Arc;

use acp::{Policy, RemotePolicies, StorePolicyOptions, ZanzibarStore};
use async_trait::async_trait;

use super::error::{DacPolicyCause, DacPolicyError};

/// A node's DAC policies: its local Zanzibar store, or a remote ACP (Vera)
/// that owns them, with each one the node uses copied into a local store so
/// documents and collections are checked against it.
#[derive(Clone)]
pub struct DacPolicies {
    store: Arc<dyn ZanzibarStore>,
    remote: Option<Arc<dyn RemotePolicies>>,
}

impl DacPolicies {
    /// Policies kept in the local ACP's `store`.
    pub fn local(store: Arc<dyn ZanzibarStore>) -> Self {
        Self {
            store,
            remote: None,
        }
    }

    /// Policies owned by `remote`, copied into `mirror` as the node uses them.
    pub fn remote(remote: Arc<dyn RemotePolicies>, mirror: Arc<dyn ZanzibarStore>) -> Self {
        Self {
            store: mirror,
            remote: Some(remote),
        }
    }

    /// Go's name for the ACP, as its errors carry it.
    pub(super) fn kind(&self) -> &'static str {
        match self.remote {
            Some(_) => "Remote DAC",
            None => "Local DAC",
        }
    }

    pub(super) fn store(&self) -> &Arc<dyn ZanzibarStore> {
        &self.store
    }

    pub(super) fn remote_policies(&self) -> Option<&Arc<dyn RemotePolicies>> {
        self.remote.as_ref()
    }

    /// Replace `policy` with the body the node holds for its ID, if it holds
    /// one: what a write that lost a race to another caller stores, so the
    /// bytes it writes are the ones already stored.
    async fn adopt_held_body(&self, policy: &mut Policy) -> crate::Result<()> {
        if let Some(held) = self.get_local(&policy.id).await? {
            *policy = held;
        }
        Ok(())
    }

    /// Store `policy` locally, checked as a document policy must be. A policy
    /// another caller stored first, between [`Self::record_author`]'s read
    /// and this write, is read again so the body kept is the one the store
    /// holds, and stored once more. A write that overlaps another and loses
    /// its commit is met the same way: the conflict means another body is
    /// stored, and the held body is written again.
    ///
    /// The second write is the last: a policy's body is fixed once stored, so
    /// the retry writes the bytes every other writer writes, and a conflict
    /// it still meets is a commit conflict the caller sees, not another
    /// body to adopt.
    pub(super) async fn keep(&self, policy: &mut Policy) -> Result<(), String> {
        let options = StorePolicyOptions::new()
            .with_validation()
            .with_dpi_enforcement();
        let stored = self
            .store
            .store_policy_with_options(policy, &options)
            .await
            .map_err(acp::Error::from);
        let lost = match &stored {
            Err(acp::Error::PolicyAlreadyExists(_)) => true,
            Err(error) => error.is_conflict(),
            Ok(()) => false,
        };
        if !lost {
            return stored.map_err(|e| e.to_string());
        }
        self.adopt_held_body(policy)
            .await
            .map_err(|e| e.to_string())?;
        self.store
            .store_policy_with_options(policy, &options)
            .await
            .map_err(|e| acp::Error::from(e).to_string())
    }

    /// Set `policy`'s author to `creator` when the node does not hold it yet,
    /// and leave it alone when it does: the store refuses a body that differs
    /// from the one it keeps, so re-adding a policy must write the same bytes
    /// it kept, whether it recorded an author then or not.
    ///
    /// The read and the store are not one step, so `keep` runs this again
    /// when it loses that race: the winner's body is stored by then, and the
    /// same bytes are written the second time.
    pub(super) async fn record_author(
        &self,
        policy: &mut Policy,
        creator: &str,
    ) -> crate::Result<()> {
        policy.author = match self.get_local(&policy.id).await? {
            Some(held) => held.author,
            None => Some(creator.to_owned()),
        };
        Ok(())
    }

    /// The policy `policy_id` as the node holds it, without asking the remote
    /// ACP: what a transaction may read.
    pub async fn get_local(&self, policy_id: &str) -> crate::Result<Option<Policy>> {
        self.store
            .get_policy(policy_id)
            .await
            .map_err(|source| DacPolicyError::Lookup {
                source: acp::Error::Scope(source).into(),
                policy_id: policy_id.to_owned(),
            })
            .map_err(Into::into)
    }

    /// The policy `policy_id` as the transaction `view` belongs to holds it:
    /// a validated read, so a change to the policy aborts the commit. It asks
    /// no remote ACP and opens no transaction of its own.
    pub(crate) async fn get_in_txn(
        &self,
        view: datastore::NamespaceView,
        policy_id: &str,
    ) -> crate::Result<Option<Policy>> {
        acp::zanzibar::store::TransactionZanzibarStore::new(view)
            .get_policy(policy_id)
            .await
            .map_err(|source| DacPolicyError::Lookup {
                source: acp::Error::Scope(source).into(),
                policy_id: policy_id.to_owned(),
            })
            .map_err(Into::into)
    }

    /// The policy `policy_id` as the remote ACP holds it, if the node has one
    /// and it has the policy. Nothing is kept, so it is safe to ask inside a
    /// transaction.
    pub(crate) async fn get_remote(&self, policy_id: &str) -> crate::Result<Option<Policy>> {
        let Some(remote) = &self.remote else {
            return Ok(None);
        };
        remote
            .get_policy(policy_id)
            .await
            .map_err(|source| DacPolicyError::Lookup {
                source: source.into(),
                policy_id: policy_id.to_owned(),
            })
            .map_err(Into::into)
    }

    /// The policy `policy_id`: the local copy, or the remote ACP's, which is
    /// then kept locally. `Ok(None)` when neither has it.
    pub async fn get(&self, policy_id: &str) -> crate::Result<Option<Policy>> {
        let lookup = |source: DacPolicyCause| DacPolicyError::Lookup {
            source,
            policy_id: policy_id.to_owned(),
        };
        if let Some(policy) = self
            .store
            .get_policy(policy_id)
            .await
            .map_err(|source| lookup(acp::Error::Scope(source).into()))?
        {
            return Ok(Some(policy));
        }
        let Some(mut policy) = self.get_remote(policy_id).await? else {
            return Ok(None);
        };
        self.keep(&mut policy)
            .await
            .map_err(|message| lookup(message.into()))?;
        Ok(Some(policy))
    }

    /// Every policy the node holds locally.
    pub async fn list(&self) -> crate::Result<Vec<Policy>> {
        Ok(self
            .store
            .list_policies()
            .await
            .map_err(|e| DacPolicyError::List(e.to_string()))?)
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl acp::PolicyLookup for DacPolicies {
    async fn get_policy(&self, policy_id: &str) -> acp::Result<Option<Policy>> {
        self.get(policy_id)
            .await
            .map_err(|error| acp::Error::PolicyLookup(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use acp::policy_yaml::{build_policy, parse_policy_yaml};
    use acp::{PersistentZanzibarStore, ZanzibarStore};

    use super::DacPolicies;

    const POLICY: &str = r#"
name: Sensitive Rows
resources:
  - name: users
    permissions:
      - name: read
"#;
    const AUTHOR: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    const LOSER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

    /// A store whose first policy write stores the winner's body and loses
    /// its commit to it, as two overlapping writes do.
    struct RacingStore {
        inner: std::sync::Arc<PersistentZanzibarStore>,
        winner: acp::Policy,
        raced: std::sync::atomic::AtomicBool,
    }

    #[async_trait::async_trait]
    impl acp::ZanzibarStore for RacingStore {
        async fn store_policy(&self, policy: &acp::Policy) -> zanzibar::Result<()> {
            if !self.raced.swap(true, std::sync::atomic::Ordering::SeqCst) {
                self.inner.store_policy(&self.winner).await?;
                return Err(zanzibar::Error::TransactionConflict(
                    "the winner committed first".to_owned(),
                ));
            }
            self.inner.store_policy(policy).await
        }
        async fn replace_policy(&self, policy: &acp::Policy) -> zanzibar::Result<bool> {
            self.inner.replace_policy(policy).await
        }
        async fn get_policy(&self, policy_id: &str) -> zanzibar::Result<Option<acp::Policy>> {
            self.inner.get_policy(policy_id).await
        }
        async fn list_policies(&self) -> zanzibar::Result<Vec<acp::Policy>> {
            self.inner.list_policies().await
        }
        async fn next_policy_counter(&self) -> zanzibar::Result<u64> {
            self.inner.next_policy_counter().await
        }
        async fn delete_policy(&self, policy_id: &str) -> zanzibar::Result<bool> {
            self.inner.delete_policy(policy_id).await
        }
        async fn store_relationship(
            &self,
            policy_id: &str,
            rel: &acp::Relationship,
        ) -> zanzibar::Result<()> {
            self.inner.store_relationship(policy_id, rel).await
        }
        async fn delete_relationship(
            &self,
            policy_id: &str,
            rel: &acp::Relationship,
        ) -> zanzibar::Result<bool> {
            self.inner.delete_relationship(policy_id, rel).await
        }
        async fn has_relationship(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
            relation: &str,
            subject: &acp::Subject,
        ) -> zanzibar::Result<bool> {
            self.inner
                .has_relationship(policy_id, resource, object_id, relation, subject)
                .await
        }
        async fn check_permission_direct(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
            relation: &str,
            subject: &zanzibar::Did,
        ) -> zanzibar::Result<bool> {
            self.inner
                .check_permission_direct(policy_id, resource, object_id, relation, subject)
                .await
        }
        async fn get_relation_subjects(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
            relation: &str,
        ) -> zanzibar::Result<Vec<acp::Subject>> {
            self.inner
                .get_relation_subjects(policy_id, resource, object_id, relation)
                .await
        }
        async fn get_relation_targets(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
            relation: &str,
        ) -> zanzibar::Result<Vec<zanzibar::ObjectRef>> {
            self.inner
                .get_relation_targets(policy_id, resource, object_id, relation)
                .await
        }
        async fn delete_object_relationships(
            &self,
            policy_id: &str,
            resource: &str,
            object_id: &str,
        ) -> zanzibar::Result<()> {
            self.inner
                .delete_object_relationships(policy_id, resource, object_id)
                .await
        }
    }

    /// A write that finds the body another caller stored first, after its own
    /// author read saw none, stores the body already held and answers with
    /// the author of that body.
    #[test]
    fn a_write_that_lost_the_race_stores_the_held_body() {
        let store = std::sync::Arc::new(storage::RegolithStore::in_memory().unwrap());
        let zanzibar = std::sync::Arc::new(PersistentZanzibarStore::from_store(store));
        let policies = DacPolicies::local(zanzibar.clone());
        workers::block_on(async {
            let parsed = parse_policy_yaml(POLICY).unwrap();
            let mut held = build_policy(&parsed, 1).unwrap();
            held.author = Some(AUTHOR.to_owned());
            policies.keep(&mut held).await.unwrap();

            // The loser's read missed the body, so it writes its own author.
            let mut losing = build_policy(&parsed, 1).unwrap();
            losing.author = Some(LOSER.to_owned());
            policies
                .keep(&mut losing)
                .await
                .expect("the retry adopts the held body");
            assert_eq!(losing.author.as_deref(), Some(AUTHOR));
            let stored = zanzibar
                .get_policy(&losing.id)
                .await
                .unwrap()
                .expect("stored");
            assert_eq!(stored.author.as_deref(), Some(AUTHOR));
        })
        .unwrap();
    }

    /// A write whose commit lost to a concurrent writer of the same ID stores
    /// the held body once more and succeeds, keeping the winner's author.
    #[test]
    fn a_write_that_lost_its_commit_stores_the_held_body() {
        let inner_store = std::sync::Arc::new(storage::RegolithStore::in_memory().unwrap());
        let inner = std::sync::Arc::new(PersistentZanzibarStore::from_store(inner_store));
        workers::block_on(async {
            let parsed = parse_policy_yaml(POLICY).unwrap();
            let mut winner = build_policy(&parsed, 1).unwrap();
            winner.author = Some(AUTHOR.to_owned());
            let store = std::sync::Arc::new(RacingStore {
                inner: inner.clone(),
                winner,
                raced: std::sync::atomic::AtomicBool::new(false),
            });
            let policies = DacPolicies::local(store);

            let mut losing = build_policy(&parsed, 1).unwrap();
            losing.author = Some(LOSER.to_owned());
            policies
                .keep(&mut losing)
                .await
                .expect("the retry adopts the held body");
            assert_eq!(losing.author.as_deref(), Some(AUTHOR));
            assert_eq!(
                inner
                    .get_policy(&losing.id)
                    .await
                    .unwrap()
                    .unwrap()
                    .author
                    .as_deref(),
                Some(AUTHOR)
            );
        })
        .unwrap();
    }
}
