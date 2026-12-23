//! Moving the active role between the account's devices, through the host.
//!
//! Each call is the embedded node's own (`docs/active-term.md` in vera.rs),
//! made on the node the host runs. A take-over and a follow stop the node
//! and start another in its place; the host's transports then reach the new
//! node, so a provider built on them follows the switch.
//!
//! A switch that fails after the node stopped for it, or that the start
//! deadline or a stop interrupts there, leaves the slot empty with the
//! device it was heading to; [`HostedNode::complete_switch`] starts it.
//! Another switch asked meanwhile fails with [`HostError::NotRunning`] and
//! leaves that device as it is.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;

use commonware_codec::Encode as _;
use futures::FutureExt as _;
use regolith::sync::Atom;
use vera_domain::{PublicKey, TermCertificate, TermChange};
use vera_node::{Contest, DiscardedSubmission, EmbedError, EmbeddedNode, TermAuthorization};

use crate::link::Link;

use super::held::{Replacing, Slot};
use super::{device, Bounded, HostConfig, HostDevice, HostError, HostedNode};

/// A switch made on the node: a future that borrows it to replace it.
type Switch<'node, T> = Pin<Box<dyn Future<Output = Result<T, EmbedError>> + Send + 'node>>;

trait DeviceHeading: FnOnce(&HostDevice) -> HostDevice {}

impl<F> DeviceHeading for F where F: FnOnce(&HostDevice) -> HostDevice {}

type SwitchNode<State, T> = for<'node> fn(State, &'node mut EmbeddedNode) -> Switch<'node, T>;

impl HostedNode {
    /// The key the account's other devices know this node by: its transport
    /// key, the one the deployment's device list holds.
    pub async fn identity(&self) -> crate::Result<PublicKey> {
        Ok(running(&*self.held.read().await)?.identity().clone())
    }

    /// Whether the verified committee after `cut` lists this device.
    /// An unknown committee cannot authorize a switch.
    pub async fn successor_voter(
        &self,
        device: &PublicKey,
        cut: u64,
    ) -> crate::Result<Option<bool>> {
        let slot = self.held.read().await;
        Ok(running(&slot)?
            .successor_voter(device, cut)
            .map_err(HostError::refused)?)
    }

    /// Wait for a verified successor that prevents this host from serving as active.
    pub async fn superseded_at_start(&self) -> TermCertificate {
        if !self.is_active().await {
            return std::future::pending().await;
        }
        match self.demoted().await {
            Some(certificate) => certificate,
            None => std::future::pending().await,
        }
    }

    /// Preserve the former holder's transport proof and report the certified successor.
    pub async fn prepare_superseded_restart(&self, certificate: TermCertificate) -> HostError {
        let cache = async {
            let slot = self.held.read().await;
            let Some(node) = slot.node.as_ref() else {
                return;
            };
            if let Err(error) = node.cache_follow_transport(&certificate.change).await {
                tracing::warn!(%error, "could not cache the former holder's transport proof");
            }
        };
        if let Err(error) = self.edge.timeout(self.stop_deadline, cache).await {
            tracing::warn!(%error, "could not finish caching the former holder's transport proof");
        }
        HostError::Start(EmbedError::Term(vera_node::TermRefusal::Superseded(
            Box::new(certificate),
        )))
    }

    /// Whether the node runs as the deployment's validator: as its only
    /// device or as the active one. `false` for a backup and once stopped.
    pub async fn is_active(&self) -> bool {
        let slot = self.held.read().await;
        running(&slot).is_ok() && !matches!(slot.device, HostDevice::Backup { .. })
    }

    /// The term this device holds. A deployment whose active device never
    /// changed is in term 0.
    pub async fn term(&self) -> crate::Result<u64> {
        Ok(running(&*self.held.read().await)?.term())
    }

    /// The certificate of the newest term this device holds, verified
    /// against the operator policy in its own state. `None` in term 0.
    pub async fn term_certificate(&self) -> crate::Result<Option<TermCertificate>> {
        Ok(running(&*self.held.read().await)?.term_certificate())
    }

    /// The newest accepted term change, irrespective of its signature suite.
    pub async fn accepted_term_change(&self) -> crate::Result<Option<TermChange>> {
        Ok(running(&*self.held.read().await)?.accepted_term_change())
    }

    /// Announce that `successor`, one of the configured devices that the
    /// deployment's device list holds, takes the deployment over, and return
    /// the term change to certify: a majority of the listed devices approves
    /// it ([`approve_term`](Self::approve_term) on
    /// [`term_approvals_required`](Self::term_approvals_required) of them), or
    /// the account key does. With more than three devices listed, this
    /// device and the successor are not enough. A
    /// successor the list does not hold is refused with
    /// [`TermRefusal::UnknownDevice`](vera_node::TermRefusal::UnknownDevice).
    /// The node proposes nothing more until it follows the successor or
    /// [`resume`](Self::resume) undoes the announcement. A
    /// successor that is not connected or not current fails the call and
    /// the device stays active.
    pub async fn hand_over(&self, successor: &PublicKey) -> crate::Result<TermChange> {
        let slot = self.held.read().await;
        Ok(running(&slot)?
            .hand_over(successor)
            .await
            .map_err(HostError::refused)?)
    }

    /// Undo [`hand_over`](Self::hand_over), for a handover whose certificate
    /// was never issued. Resuming after the successor received one forks the
    /// deployment.
    pub async fn resume(&self) -> crate::Result<()> {
        let slot = self.held.read().await;
        Ok(running(&slot)?.resume().await.map_err(HostError::refused)?)
    }

    /// The term change a certificate must approve for this backup to take
    /// the deployment over without a handover. Blocks the active device
    /// finalized and this device never received are lost to the switch, so
    /// the host asks the user first.
    pub async fn takeover_change(&self) -> crate::Result<TermChange> {
        let slot = self.held.read().await;
        Ok(running(&slot)?
            .takeover_change()
            .await
            .map_err(HostError::refused)?)
    }

    /// Become the deployment's validator in the term `authorization`
    /// starts: a [`TermCertificate`] the account key approved, or a
    /// [`HybridTermAuthorization`](vera_node::HybridTermAuthorization) a
    /// majority of the listed devices approved. The device validates under
    /// its own voter key; no key moves. The committee of the epoch after the
    /// cut must list that key: a key enrolled during an epoch counts from the
    /// next one, and before then the call is refused with
    /// [`TermRefusal::NotListed`](vera_node::TermRefusal::NotListed). The
    /// node restarts in place, within the start deadline, and the host's
    /// transports reach the new node. A hybrid authorization is routed
    /// through the shared endpoint ([`with_hybrid_rpc`](Self::with_hybrid_rpc))
    /// when the host set one.
    ///
    /// A refusal leaves the backup running. An error after the certificate
    /// was accepted, or the deadline, leaves the node stopped
    /// ([`HostError::node_runs`]); [`complete_switch`](Self::complete_switch)
    /// starts it as the active device. A stop that begins meanwhile
    /// abandons the switch.
    ///
    /// Submissions in flight on the backup were refused and stay owed by
    /// the document ACP provider; the node does not send them by itself
    /// until its next start, so a host sends them once the device is active
    /// (`defra_node::Node::take_over_embedded_vera` does).
    pub async fn take_over(
        &self,
        authorization: impl Into<TermAuthorization>,
    ) -> crate::Result<()> {
        let authorization = match authorization.into() {
            TermAuthorization::Classical(certificate)
                if self.config.transport.device.is_some()
                    && !certificate.approvals.is_empty()
                    && certificate.devices.is_empty() =>
            {
                self.account_transport_authorization(certificate)
                    .await?
                    .into()
            }
            authorization => authorization,
        };
        let change = *authorization.change();
        let record = self.record.clone();
        let heading = move |device: &HostDevice| activated(device, record);
        let routed = self.routed(authorization);
        Ok(self
            .switch(heading, change, routed, |routed, node| match routed {
                Routed::Direct(authorization) => Box::pin(node.take_over(authorization)),
                Routed::Hybrid(authorization, endpoint) => {
                    Box::pin(node.take_over_routed(*authorization, endpoint))
                }
            })
            .await?)
    }

    /// Follow the device that holds the term `authorization` starts, a
    /// certificate or a hybrid authorization as for
    /// [`take_over`](Self::take_over). The node restarts in place as its
    /// backup, within the start deadline, and the host's transports reach
    /// the new node. Returns the submissions this device finalized above the
    /// certificate's cut, which the term voided.
    ///
    /// A refusal leaves the node running. An error after the certificate was
    /// accepted while the replacement starts, or the deadline, leaves the node
    /// stopped ([`HostError::node_runs`]); [`complete_switch`](Self::complete_switch)
    /// starts it as the holder's backup. A replacement that starts and then
    /// cannot read its discarded report stays in the slot as the holder's
    /// backup, behind the host's transports, and this call returns that report
    /// error with [`HostError::node_runs`] true. A stop that begins meanwhile
    /// abandons the switch.
    ///
    /// A submission in flight when the node stops for the switch gets no
    /// answer, and one made after the switch is refused by the backup: both
    /// stay owed by the document ACP provider, and are sent once this
    /// device is active again.
    pub async fn follow(
        &self,
        authorization: impl Into<TermAuthorization>,
    ) -> crate::Result<Vec<DiscardedSubmission>> {
        let authorization = authorization.into();
        let change = *authorization.change();
        let record = self.record.clone();
        let heading =
            move |device: &HostDevice| following(device, record, change.holder.as_slice());
        let routed = self.routed(authorization);
        Ok(self
            .switch(heading, change, routed, |routed, node| match routed {
                Routed::Direct(authorization) => Box::pin(node.follow(authorization)),
                Routed::Hybrid(authorization, endpoint) => {
                    Box::pin(node.follow_routed(*authorization, endpoint))
                }
            })
            .await?)
    }

    /// `authorization` with the shared endpoint a hybrid one is routed
    /// through, when the host set one.
    fn routed(&self, authorization: TermAuthorization) -> Routed {
        match (authorization, self.hybrid_rpc()) {
            (TermAuthorization::Hybrid(authorization), Some(endpoint)) => {
                Routed::Hybrid(authorization, endpoint.clone())
            }
            (authorization, _) => Routed::Direct(authorization),
        }
    }

    /// The finalized submissions that switches voided on this device and the
    /// host has not acknowledged, in the order they had executed.
    pub async fn discarded(&self) -> crate::Result<Vec<DiscardedSubmission>> {
        Ok(running(&*self.held.read().await)?
            .discarded()
            .map_err(HostError::refused)?)
    }

    /// Forget the report [`discarded`](Self::discarded) returns.
    pub async fn acknowledge_discarded(&self) -> crate::Result<()> {
        Ok(running(&*self.held.read().await)?
            .acknowledge_discarded()
            .map_err(HostError::refused)?)
    }

    /// Resolves when the active device learns that another device holds a
    /// later term, with that term's certificate; the host then calls
    /// [`follow`](Self::follow). It watches whichever node runs, across
    /// switches, and resolves to `None` once the node is stopped.
    pub async fn demoted(&self) -> Option<TermCertificate> {
        self.held.watch(|node, _| Box::pin(node.demoted())).await
    }

    /// Resolves when another device answers this active device as the
    /// deployment's validator and no certificate settles which of them holds
    /// the term. Like [`demoted`](Self::demoted), it watches across switches
    /// and resolves to `None` once the node is stopped.
    pub async fn contested(&self) -> Option<Contest> {
        self.held.watch(|node, _| Box::pin(node.contested())).await
    }

    /// Undo a handover the node in `config`'s directory announced before it
    /// stopped, for a handover whose certificate was never issued, so the
    /// device can start as the active device again. No node may run there.
    pub fn resume_stopped(config: &HostConfig) -> crate::Result<()> {
        EmbeddedNode::resume_stopped(&device::settings(config)?).map_err(|source| {
            HostError::Switch {
                source,
                running: false,
            }
            .into()
        })
    }

    /// Replace the node with the one `switch` starts in its place, and point
    /// the host's transports at it. `heading` names the device the switch
    /// makes of the slot's, and `committed` the term change it accepts.
    async fn switch<T, H, State>(
        &self,
        heading: H,
        committed: TermChange,
        state: State,
        switch: SwitchNode<State, T>,
    ) -> Result<T, HostError>
    where
        H: DeviceHeading,
    {
        if self.stopping.is_set() {
            return Err(HostError::NotRunning);
        }
        let replaced = self.held.replace().await;
        if replaced.node.is_none() {
            return Err(HostError::NotRunning);
        }
        let target = heading(&replaced.device);
        let mut held = Settling::new(
            replaced,
            target,
            committed,
            &self.link,
            &self.bound,
            &self.finality,
        );
        let node = held.node.as_mut().ok_or(HostError::NotRunning)?;
        // A stop that began, also before the slot was free, drops the switch
        // where it stands, as Vera recovers an interruption: the stop, or
        // the reaper it leaves at its deadline, takes whatever is left once
        // this call lets go.
        let ended = self.unless_stopped(switch(state, node)).await;
        held.switched = matches!(ended, Bounded::Done(Ok(_)));
        let running = held.settle();
        match ended {
            Bounded::Done(Ok(value)) => Ok(value),
            Bounded::Done(Err(source)) => Err(HostError::Switch { source, running }),
            Bounded::Elapsed => Err(HostError::SwitchElapsed {
                deadline: self.start_deadline,
                running,
            }),
            Bounded::Stopped => Err(HostError::NotRunning),
            Bounded::Runtime(error) => Err(HostError::Runtime(error)),
        }
    }
}

/// An authorization and how the switch carries it.
enum Routed {
    Direct(TermAuthorization),
    Hybrid(
        Box<vera_node::HybridTermAuthorization>,
        vera_client::HybridRpcEndpoint,
    ),
}

/// The slot a switch writes, settled even when its caller drops the switch.
struct Settling<'held> {
    slot: Replacing<'held>,
    target: HostDevice,
    committed: TermChange,
    link: &'held Link,
    bound: &'held Atom<SocketAddr>,
    finality: &'held super::finality::HomeFinality,
    switched: bool,
    settled: bool,
}

impl<'held> Settling<'held> {
    fn new(
        slot: Replacing<'held>,
        target: HostDevice,
        committed: TermChange,
        link: &'held Link,
        bound: &'held Atom<SocketAddr>,
        finality: &'held super::finality::HomeFinality,
    ) -> Self {
        Self {
            slot,
            target,
            committed,
            link,
            bound,
            finality,
            switched: false,
            settled: false,
        }
    }

    fn settle(&mut self) -> bool {
        self.settled = true;
        if !self.switched {
            self.switched = self.slot.node.as_ref().is_some_and(|node| {
                let accepted = node.accepted_term_change();
                committed(
                    accepted.as_ref(),
                    node.is_backup(),
                    &self.committed,
                    &self.target,
                )
            });
        }
        let running = settle(&mut self.slot, self.target.clone(), self.switched);
        if let Some(node) = self.slot.node.as_ref().filter(|_| running) {
            self.bound.store(node.p2p_addr());
            if let Err(error) = self.finality.refresh_from(node) {
                self.link.close();
                tracing::warn!(%error, "accepted home terms unavailable after switch settlement");
            } else {
                self.link.open(node, self.slot.device.is_backup());
            }
        }
        running
    }
}

impl std::ops::Deref for Settling<'_> {
    type Target = Slot;

    fn deref(&self) -> &Self::Target {
        &self.slot
    }
}

impl std::ops::DerefMut for Settling<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.slot
    }
}

impl Drop for Settling<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.settle();
        }
    }
}

/// A switch committed if the node accepted the exact change and runs in
/// the target role (proofs/tla/EmbeddedVeraSwitch.tla, MatchesHeld).
fn committed(
    held: Option<&TermChange>,
    node_is_backup: bool,
    change: &TermChange,
    target: &HostDevice,
) -> bool {
    held == Some(change)
        && (matches!(target, HostDevice::Alone) || node_is_backup == target.is_backup())
}

/// Whether the slot's node still runs after a switch ended, however it
/// ended; one that does not leaves the slot, which then names `target`, the
/// device the switch was heading to. A switch that `switched` runs its node
/// as `target`, which the slot then names too; a refused one leaves the
/// node running as it was (proofs/tla/EmbeddedVeraSwitch.tla, ClearsHalted
/// and RecordsTarget).
///
/// Vera stops the node before it starts the next one in its place. A
/// switch that failed or was dropped once Vera began that stop leaves the
/// node marked as interrupted, and its exit then completes at once
/// (`EmbeddedNode::failed` in vera.rs), whether or not the thread it was
/// stopping or starting has ended: that thread was told to stop, and
/// [`HostedNode::stop`] waits for it by the directory's lock. A running
/// node's exit is still to come. A node whose exit completed is dropped
/// unpolled again, as a completed exit must not be awaited twice.
pub(super) fn settle(slot: &mut Slot, target: HostDevice, switched: bool) -> bool {
    let running = slot
        .node
        .as_mut()
        .is_some_and(|node| node.failed().now_or_never().is_none());
    if !running {
        slot.node = None;
    }
    if !running || switched {
        slot.device = target;
    }
    running
}

/// The device a take-over makes of `device`, the deployment's genesis
/// record being `record`. A backup without switching is refused the
/// take-over before the node stops, so it stays as it is.
fn activated(device: &HostDevice, record: Vec<u8>) -> HostDevice {
    match device {
        HostDevice::Alone
        | HostDevice::Active { .. }
        | HostDevice::Backup {
            switching: None, ..
        } => device.clone(),
        HostDevice::Backup {
            switching: Some(switching),
            ..
        } => HostDevice::Active {
            record: Some(record),
            switching: Some(switching.clone()),
        },
    }
}

/// The device following the holder `holder` (a certificate names a device
/// by its transport key's encoding) makes of `device`, the deployment's
/// genesis record being `record`. A holder that is not one of the account's
/// devices is refused before the node stops, so the device stays as it is.
fn following(device: &HostDevice, record: Vec<u8>, holder: &[u8]) -> HostDevice {
    let switching = match device {
        HostDevice::Alone => return HostDevice::Alone,
        HostDevice::Active { switching, .. } | HostDevice::Backup { switching, .. } => {
            switching.as_ref()
        }
    };
    let Some(active) = switching.and_then(|switching| {
        switching
            .devices
            .iter()
            .find(|device| device.key.encode().as_ref() == holder)
            .map(|device| device.address)
    }) else {
        return device.clone();
    };
    HostDevice::Backup {
        record,
        active,
        switching: switching.cloned(),
    }
}

fn running(slot: &Slot) -> Result<&EmbeddedNode, HostError> {
    slot.node.as_ref().ok_or(HostError::NotRunning)
}

#[cfg(test)]
mod tests;
