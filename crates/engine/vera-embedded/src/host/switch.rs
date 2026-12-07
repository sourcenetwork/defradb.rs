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
use vera_node::{Contest, DiscardedSubmission, EmbedError, EmbeddedNode, SoloDeployment, SoloKeys};

use crate::link::Link;

use super::held::{Replacing, Slot};
use super::{device, Bounded, HostConfig, HostDevice, HostError, HostedNode};

/// A switch made on the node: a future that borrows it to replace it.
type Switch<'node, T> = Pin<Box<dyn Future<Output = Result<T, EmbedError>> + Send + 'node>>;

trait DeviceHeading: FnOnce(&HostDevice) -> HostDevice {}

impl<F> DeviceHeading for F where F: FnOnce(&HostDevice) -> HostDevice {}

type SwitchNode<State, T> = for<'node> fn(State, &'node mut EmbeddedNode) -> Switch<'node, T>;
type HybridPromotion = (
    SoloKeys,
    vera_node::HybridTermAuthorization,
    Option<vera_client::HybridRpcEndpoint>,
);

impl HostedNode {
    /// The deployment's genesis record and key material, as
    /// [`HostDevice::Active`](super::HostDevice::Active) takes them on
    /// another device. Whoever holds the result can finalize blocks for the
    /// deployment. A backup holds no key material and fails.
    pub async fn export(&self) -> crate::Result<SoloDeployment> {
        let slot = self.held.read().await;
        Ok(running(&slot)?.export().map_err(HostError::Export)?)
    }

    /// The key the account's other devices know this node by: the
    /// validator key on the active device, the transport key on a backup.
    pub async fn identity(&self) -> crate::Result<PublicKey> {
        Ok(running(&*self.held.read().await)?.identity().clone())
    }

    /// Whether the node runs as the deployment's validator: as its only
    /// device or as the active one. `false` for a backup and once stopped.
    pub async fn is_active(&self) -> bool {
        if self.planned_retirement().is_some() {
            return false;
        }
        let slot = self.held.read().await;
        running(&slot).is_ok() && !matches!(slot.device, HostDevice::Backup { .. })
    }

    /// Read the currently hosted thread's certified retirement without taking the slot lock.
    #[must_use]
    pub fn planned_retirement(&self) -> Option<vera_node::PlannedVoterRetirement> {
        self.link.planned_retirement()
    }

    /// Clone the retirement watch of the linked thread without waiting on the slot.
    ///
    /// The watch stays attached to that thread across a switch. Poll the hosted
    /// slot again for the replacement's watch.
    #[must_use]
    pub fn retirement_watch(&self) -> Option<vera_node::RetirementWatch> {
        self.link.retirement_watch()
    }

    /// Wait for a planned retirement across switches, or `None` on host stop.
    ///
    /// A pending wait yields the hosted slot when a switch or stop needs it.
    pub async fn wait_for_planned_retirement(&self) -> Option<vera_node::PlannedVoterRetirement> {
        self.held
            .watch(|node, _| {
                let watch = node.retirement_watch();
                Box::pin(async move {
                    match watch.wait().await {
                        Some(retirement) => retirement,
                        None => std::future::pending().await,
                    }
                })
            })
            .await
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

    /// Announce that `successor`, one of the configured devices that the
    /// deployment's device list holds, takes the deployment over, and return
    /// the term change to certify: this device and the successor approve it
    /// ([`approve_term`](Self::approve_term)), or the account key does. A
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

    /// Become the deployment's validator, with `keys`, in the term
    /// `certificate` starts. The node restarts in place, within the start
    /// deadline, and the host's transports reach the new node.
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
        keys: SoloKeys,
        certificate: TermCertificate,
    ) -> crate::Result<()> {
        let kept = keys.clone();
        let heading = move |device: &HostDevice| activated(device, &kept);
        let change = certificate.change;
        Ok(self
            .switch(
                heading,
                change,
                (keys, certificate),
                |(keys, certificate), node| Box::pin(node.take_over(keys, certificate)),
            )
            .await?)
    }

    /// Follow a hybrid holder and rebind the document provider before reopening its link.
    pub async fn follow_hybrid(
        &self,
        authorization: vera_node::HybridTermAuthorization,
    ) -> crate::Result<Vec<DiscardedSubmission>> {
        let endpoint = self.hybrid_rpc().cloned().ok_or_else(|| {
            HostError::refused(
                vera_node::TermRefusal::Policy("hybrid follower has no shared RPC endpoint".into())
                    .into(),
            )
        })?;
        let change = authorization.certificate.change;
        let heading = move |device: &HostDevice| following(device, change.holder.as_slice());
        Ok(self
            .switch_from_retirement(
                heading,
                change,
                (authorization, endpoint),
                |(authorization, endpoint), node| {
                    Box::pin(node.follow_hybrid_routed(authorization, endpoint))
                },
                Some(|(authorization, endpoint), node| {
                    Box::pin(node.follow_retired_hybrid_routed(authorization, endpoint))
                }),
            )
            .await?)
    }

    /// Promote the embedded device using a hybrid authorization.
    pub async fn take_over_hybrid(
        &self,
        keys: SoloKeys,
        authorization: vera_node::HybridTermAuthorization,
    ) -> crate::Result<()> {
        self.promote_hybrid(
            keys,
            authorization,
            |(keys, authorization, endpoint), node| {
                Box::pin(node.take_over_hybrid_with_rpc(keys, authorization, endpoint))
            },
        )
        .await
    }

    /// Promote at the certified successor boundary with a rotated local finality key.
    pub async fn take_over_hybrid_planned(
        &self,
        keys: SoloKeys,
        authorization: vera_node::HybridTermAuthorization,
    ) -> crate::Result<()> {
        self.promote_hybrid(
            keys,
            authorization,
            |(keys, authorization, endpoint), node| {
                Box::pin(node.take_over_hybrid_planned_with_rpc(keys, authorization, endpoint))
            },
        )
        .await
    }

    async fn promote_hybrid(
        &self,
        keys: SoloKeys,
        authorization: vera_node::HybridTermAuthorization,
        promote: SwitchNode<HybridPromotion, ()>,
    ) -> crate::Result<()> {
        let kept = keys.clone();
        let heading = move |device: &HostDevice| activated(device, &kept);
        let change = authorization.certificate.change;
        let endpoint = self.hybrid_rpc().cloned();
        Ok(self
            .switch(heading, change, (keys, authorization, endpoint), promote)
            .await?)
    }

    /// Follow the device that holds the term `certificate` starts. The node
    /// restarts in place as its backup, within the start deadline, and the
    /// host's transports reach the new node. Returns the submissions this
    /// device finalized above the certificate's cut, which the term voided.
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
        certificate: TermCertificate,
    ) -> crate::Result<Vec<DiscardedSubmission>> {
        let change = certificate.change;
        let heading = move |device: &HostDevice| following(device, change.holder.as_slice());
        Ok(self
            .switch(heading, change, certificate, |certificate, node| {
                Box::pin(async move {
                    node.follow(certificate).await?;
                    node.discarded()
                })
            })
            .await?)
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
        self.switch_from_retirement(heading, committed, state, switch, None)
            .await
    }

    async fn switch_from_retirement<T, H, State>(
        &self,
        heading: H,
        committed: TermChange,
        state: State,
        switch: SwitchNode<State, T>,
        follow_retired: Option<SwitchNode<State, T>>,
    ) -> Result<T, HostError>
    where
        H: DeviceHeading,
    {
        if self.stopping.is_set() {
            return Err(HostError::NotRunning);
        }
        let replaced = self.held.replace().await;
        let node = replaced.node.as_ref().ok_or(HostError::NotRunning)?;
        let retirement = node.retirement_watch().current();
        let switch = match retirement {
            Some(retired) => follow_retired.ok_or(HostError::Retired(retired))?,
            None => switch,
        };
        let target = heading(&replaced.device);
        if retirement.is_some() && !target.is_backup() {
            return Err(HostError::refused(
                vera_node::TermRefusal::Policy(
                    "retired voter has no configured route to the replacement".into(),
                )
                .into(),
            ));
        }
        let mut held = Settling::new(
            replaced,
            target,
            committed,
            &self.link,
            &self.bound,
            retirement.is_some(),
        );
        let node = held.node.as_mut().ok_or(HostError::NotRunning)?;
        // A stop that began, also before the slot was free, drops the switch
        // where it stands, as Vera recovers an interruption: the stop, or
        // the reaper it leaves at its deadline, takes whatever is left once
        // this call lets go.
        let ended = self.unless_stopped(switch(state, node)).await;
        held.switched = matches!(ended, Bounded::Done(Ok(_)));
        let running = held.settle();
        if let Some(retired) = self.planned_retirement().filter(|_| retirement.is_none()) {
            return Err(HostError::Retired(retired));
        }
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

/// The slot a switch writes, settled even when its caller drops the switch.
struct Settling<'held> {
    slot: Replacing<'held>,
    target: HostDevice,
    committed: TermChange,
    link: &'held Link,
    bound: &'held Atom<SocketAddr>,
    switched: bool,
    retired_follow: bool,
    settled: bool,
}

impl<'held> Settling<'held> {
    fn new(
        slot: Replacing<'held>,
        target: HostDevice,
        committed: TermChange,
        link: &'held Link,
        bound: &'held Atom<SocketAddr>,
        retired_follow: bool,
    ) -> Self {
        Self {
            slot,
            target,
            committed,
            link,
            bound,
            switched: false,
            retired_follow,
            settled: false,
        }
    }

    fn settle(&mut self) -> bool {
        self.settled = true;
        if !self.switched {
            self.switched = self.slot.node.as_ref().is_some_and(|node| {
                let accepted = node.accepted_term_change();
                if self.retired_follow {
                    return self.target.is_backup() && accepted == Some(self.committed);
                }
                committed(
                    accepted.as_ref(),
                    node.export().is_ok(),
                    &self.committed,
                    &self.target,
                )
            });
        }
        let running = settle(&mut self.slot, self.target.clone(), self.switched);
        if let Some(node) = self.slot.node.as_ref().filter(|_| running) {
            self.bound.store(node.p2p_addr());
            self.link.open(node, self.slot.device.is_backup());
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

/// Whether a node that holds `held` and can (`exports`) or cannot export
/// key material runs as the switch to `target` that accepted `change`
/// left it: it holds that certificate and runs in that role. A refused
/// certificate of any term or holder records nothing, also one whose term
/// is at or below the node's (proofs/tla/EmbeddedVeraSwitch.tla,
/// MatchesHeld).
fn committed(
    held: Option<&TermChange>,
    exports: bool,
    change: &TermChange,
    target: &HostDevice,
) -> bool {
    held == Some(change)
        && match target {
            HostDevice::Active { .. } => exports,
            HostDevice::Backup { .. } => !exports,
            HostDevice::Alone => true,
        }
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
    if slot
        .node
        .as_ref()
        .and_then(|node| node.retirement_watch().current())
        .is_some()
    {
        if switched && target.is_backup() {
            slot.node = None;
            slot.device = target;
        }
        return false;
    }
    if !running {
        slot.node = None;
    }
    if !running || switched {
        slot.device = target;
    }
    running
}

/// The device a take-over with `keys` makes of `device`. A backup without
/// switching is refused the take-over before the node stops, so it stays as
/// it is.
fn activated(device: &HostDevice, keys: &SoloKeys) -> HostDevice {
    let (record, switching) = match device {
        HostDevice::Alone => return HostDevice::Alone,
        HostDevice::Active {
            deployment,
            switching,
        } => (deployment.record().to_vec(), switching.clone()),
        HostDevice::Backup {
            record,
            switching: Some(switching),
            ..
        } => (record.clone(), Some(switching.clone())),
        HostDevice::Backup {
            switching: None, ..
        } => return device.clone(),
    };
    HostDevice::Active {
        deployment: Box::new(SoloDeployment::new(record, keys.clone())),
        switching,
    }
}

/// The device following the holder `holder` (a certificate names a device
/// by its transport key's encoding) makes of `device`. A holder that is not
/// one of the account's devices is refused before the node stops, so the
/// device stays as it is.
fn following(device: &HostDevice, holder: &[u8]) -> HostDevice {
    let (record, switching) = match device {
        HostDevice::Alone => return HostDevice::Alone,
        HostDevice::Active {
            deployment,
            switching,
        } => (deployment.record().to_vec(), switching.as_ref()),
        HostDevice::Backup {
            record, switching, ..
        } => (record.clone(), switching.as_ref()),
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
    let node = slot.node.as_ref().ok_or(HostError::NotRunning)?;
    if let Some(retirement) = node.retirement_watch().current() {
        return Err(HostError::Retired(retirement));
    }
    Ok(node)
}

#[cfg(test)]
mod tests;
