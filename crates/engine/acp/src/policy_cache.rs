//! One immutable policy snapshot per ACP instance, shared by every
//! transaction and scope bound from it and swapped whole on change, so a check
//! sees the old or the new policies and never a mix. No epoch guard survives
//! an await.
use regolith::sync::Atom;
use std::sync::Arc;
use zanzibar::{engine::PermissionEngine, lookup::PolicyLookupTable, store::ZanzibarStore};

struct SharedPolicies {
    current: Atom<Arc<PolicyLookupTable>>,
}

pub(crate) struct PolicyCache<S>
where
    S: ZanzibarStore + ?Sized,
{
    store: Arc<S>,
    shared: Arc<SharedPolicies>,
}

impl<S> PolicyCache<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    /// A snapshot whose committed policies are read from `store`.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub(crate) fn new(store: Arc<S>) -> Self {
        Self {
            shared: Arc::new(SharedPolicies {
                current: Atom::new(Arc::new(PolicyLookupTable::new())),
            }),
            store,
        }
    }

    /// The same snapshot, evaluated against `store` (a transaction or a scope).
    pub(crate) fn sharing<T>(&self, store: Arc<T>) -> PolicyCache<T>
    where
        T: ZanzibarStore + ?Sized,
    {
        PolicyCache {
            store,
            shared: self.shared.clone(),
        }
    }

    pub(crate) fn snapshot(&self) -> PermissionEngine<S> {
        PermissionEngine::with_lookup(self.store.clone(), self.shared.current.load_clone())
    }

    pub(crate) fn edit(&self, edit: impl EditCallback<S>) {
        self.shared.current.rcu(|old| {
            let mut next = PermissionEngine::with_lookup(self.store.clone(), old.clone());
            edit(&mut next);
            next.lookup
        });
    }
}

pub(crate) trait EditCallback<S>: Fn(&mut PermissionEngine<S>)
where
    S: ZanzibarStore + ?Sized + 'static,
{
}

impl<CallbackImplementation, S> EditCallback<S> for CallbackImplementation
where
    S: ZanzibarStore + ?Sized + 'static,
    CallbackImplementation: Fn(&mut PermissionEngine<S>) + ?Sized,
{
}

#[cfg(test)]
mod tests {
    use super::*;
    use zanzibar::{MemoryZanzibarStore, Policy};

    #[test]
    fn independent_policy_publications_do_not_lose_updates() {
        let cache = PolicyCache::new(Arc::new(MemoryZanzibarStore::new()));
        std::thread::scope(|scope| {
            for id in 0..16 {
                let cache = &cache;
                scope.spawn(move || {
                    let policy = Policy::new(id.to_string(), "policy");
                    cache.edit(|engine| engine.add_policy(&policy));
                });
            }
        });
        let snapshot = cache.snapshot();
        for id in 0..16 {
            assert!(snapshot.lookup.has_policy(&id.to_string()));
        }
    }
}
