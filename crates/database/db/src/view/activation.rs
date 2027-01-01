//! What activating a version of a view does to its generations
//! (`defra.view.generation.activation_storage`).

use datastore::NamespaceView;
use schema::CollectionVersion;
use storage::corekv::Key;
use storage::keys::{CollectionKey, CollectionNameKey};

use crate::database::DB;
use crate::error::Result;
use crate::txn::DbTxn;

/// Whether the active version bound to `name` is a view stored `OnDemand`,
/// so its queries run live. Read before an activation rebinds the name.
pub(crate) async fn serves_on_demand(systemstore: &NamespaceView, name: &str) -> Result<bool> {
    let Some(bound) = systemstore
        .get(&CollectionNameKey::new(name).bytes())
        .await?
    else {
        return Ok(false);
    };
    let Ok(version_id) = std::str::from_utf8(&bound) else {
        return Ok(false);
    };
    let Some(active) = systemstore
        .get(&CollectionKey::new(version_id).bytes())
        .await?
    else {
        return Ok(false);
    };
    // Whoever loads the version reports one that cannot be decoded.
    Ok(serde_json::from_slice::<CollectionVersion>(&active)
        .is_ok_and(|active| active.query.is_some() && !active.view_storage.is_stored()))
}

impl DB {
    /// Settles the generations of `view` in the transaction that activates it:
    /// a build of another definition is abandoned, and one of this definition
    /// too unless the version `was_active` already. Output it already serves in
    /// another form than its storage asks for, which may have changed while it
    /// was inactive, is built again after the commit
    /// (`views::generation::owes_build`). Nothing for a collection that is no
    /// view.
    pub(crate) async fn activate_view_generation(
        &self,
        txn: &DbTxn,
        view: &CollectionVersion,
        was_active: bool,
        replaces_on_demand: bool,
    ) -> Result<()> {
        if view.query.is_none() {
            return Ok(());
        }
        let (headstore, datastore) = (txn.headstore()?, txn.datastore()?);
        views::generation::activate(
            &headstore,
            view.root_id,
            &view.version_id,
            view.view_storage,
            was_active,
            replaces_on_demand,
        )
        .await?;
        self.sweep_view_generations_on_commit(&datastore).await
    }

    /// Settles the generations of `view`, a new version, in the transaction
    /// that stores it as the active one: stored `OnDemand`, its queries run
    /// live at once; stored otherwise after an `OnDemand` version, they go on
    /// running live until its build completes. A running build is left to the
    /// one that replaces it, which its refresh's error then names.
    pub(crate) async fn activate_new_view_version(
        &self,
        txn: &DbTxn,
        view: &CollectionVersion,
        replaces_on_demand: bool,
    ) -> Result<()> {
        if view.query.is_none() {
            return Ok(());
        }
        let Some(root) = crate::collection::load_persisted_collection_short_id(
            &txn.systemstore()?,
            &view.collection_id,
        )
        .await?
        else {
            return Ok(());
        };
        let headstore = txn.headstore()?;
        if !view.view_storage.is_stored() {
            views::generation::abandon_build(&headstore, root, true).await?;
            self.sweep_view_generations_on_commit(&txn.datastore()?)
                .await?;
        } else if replaces_on_demand {
            views::generation::run_live_until_built(&headstore, root).await?;
        }
        Ok(())
    }
}
