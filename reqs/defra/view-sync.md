# `defra.view.sync`: View sync for views over public sources

- **Parents:** ["defra.view"]

How nodes send and receive a view's output over P2P, with its versions unsigned, for views over sources with no policy (stage 2 of #3647, with #3725 for pushes and #3726 for pulls). A view's output travels as its group versions: a group header and its view items, named by CIDs that are the same whichever node computed them. A node maintains a view when every collection the view's query reads, through relations and migrations included, exists on it; otherwise it is a view-only peer for that view: it never computes the view, holds its output only as it receives it from peers, and pulls where a maintaining node rebuilds. Each build decides this from the node's definitions when it starts, so a node that later adds the missing collections maintains the view from its next activation or refresh, and one that has them computes the view even if it holds none of their documents. Signing view versions is #4055 and is not part of this stage: every receiver admits versions unsigned. The messages that carry them are signed (`defra.view.sync.messages_signed`).

# `defra.view.sync.messages_signed`: Every view sync message is signed by its sender

- **Parents:** ["defra.view.sync"]

Every message view sync sends (a push, a view pull and its answer, a deferred group fetch and its reply, a request for the changes a version records and its reply) is a DAG-CBOR map carrying its sender's peer ID under `SenderID`, its public key under `Pubkey`, and under `Signature` a signature by that key over the message's bytes written with the signature empty: the keys `PushLogRequest` and `DocSyncRequest` use. Where those messages may go unsigned, a view sync message may not: a receiver takes a view sync message whose `Signature` is missing or empty, or does not verify against its `Pubkey` over those bytes, as never received. It admits nothing the message carries, answers no request it makes, and takes no reply it holds as an answer, so a requester waiting on that reply asks the next peer as it would after no answer. The signature says which peer sent the message, not who produced the view output it carries: the versions a message carries are unsigned until #4055.

# `defra.view.sync.eligibility`: Which views sync

- **Parents:** ["defra.view.sync"]

A view is eligible for sync on a node when, by that node's own definitions, the view has no policy, no source collection its query reads, through relations and migrations included, has a policy. Its output is then the same under any identity and holds nothing private. Encryption does not decide eligibility: every view skips encrypted source documents on every node (`defra.view.encrypted_skip`), so its output holds no encrypted value. A view with a policy of its own is always stored `OnDemand`, the only storage that allows one (`defra.view.settings.storage.wire`), and is covered by `defra.view.sync.on_demand`. Until the sync of every scope is built, a view must also be Single scope (`defra.view.sync.eligibility.scope_refusal`). A view stored `OnDemand` and a truncated view sync nothing either (`defra.view.sync.on_demand`, `defra.view.sync.eligibility.truncated`). When more than one of these applies, a refused call and the view listing's `Sync` give only the first in this order: a source under a policy (`defra.view.sync.eligibility.policy_refusal`), then a scope that does not sync yet (`defra.view.sync.eligibility.scope_refusal`), then `OnDemand` storage (`defra.view.sync.on_demand`), then a truncate (`defra.view.sync.eligibility.truncated`). The order names the cause that would remain after the others are fixed: with `User` under a policy and `UserView` over `User { name }` stored `OnDemand` and truncated, adding `UserView` to the P2P collections fails with the policy refusal, and `Sync` shows the same text. Local maintenance and queries of a view are the same whether or not it is eligible.

# `defra.view.sync.eligibility.policy_refusal`: A view reading a source under a policy is refused for sync

- **Parents:** ["defra.view.sync.eligibility"]

Adding a view to the node's P2P collections (`AddP2PCollections`), or to a replicator's collections, when the view reads a source collection that has a policy on this node fails, whatever else applies (`defra.view.sync.eligibility`), with `view <view name> cannot be synced yet: it reads <collection name>, which has a policy; syncing views over sources under a policy needs #3856`, where `<collection name>` is the first such source collection in name order, and the call adds nothing. With `User` under a policy and `UserView` over `User { name }`, adding `UserView`'s collection ID to the P2P collections fails with `view UserView cannot be synced yet: it reads User, which has a policy; syncing views over sources under a policy needs #3856`. This refusal turns away a feature not built yet, a temporary exception to the house rules kept so that no data a policy protects leaves the node before #3856 decides how views over such sources are built and who may read them; the change that builds #3856 removes it, with this requirement and its testo test.

# `defra.view.sync.eligibility.scope_refusal`: A view that is not Single scope is refused for sync

- **Parents:** ["defra.view.sync.eligibility"]

A view syncs only when its scope (`defra.view.grouping.combined`) is Single: one output group per source document, from a Single query and a Single lens, or no lens. Adding any other view to the node's P2P collections (`AddP2PCollections`), or to a replicator's collections, fails, unless a source it reads has a policy (`defra.view.sync.eligibility`), with `view <view name> cannot be synced yet: its outputs are <grouping>; only views whose every output comes from one source document sync so far (#3647)`, and the call adds nothing. `<grouping>` names the view's scope: `computed together (All scope)` for All, `grouped by its lens's group export` for an Fn lens, `grouped by their groupBy values` for `groupBy`, `grouped by the documents their aggregates hang off` for more than one aggregate host, `grouped by the document their aggregate hangs off` for one, and `grouped by their root document` for relations without aggregates. With `UserView` over `Author { name books { title } }`, adding `UserView`'s collection ID to the P2P collections fails with `view UserView cannot be synced yet: its outputs are grouped by their root document; only views whose every output comes from one source document sync so far (#3647)`; with `UserView` over `User { name }` and a lens whose modules all export `shared_state` returning `1`, it succeeds. The scope is read from the view's active definition, its query's shape and its lens modules' declarations, so a view-only peer, which holds the definition and not the sources, decides it as a maintaining node does, and two nodes serving the same definition agree. A node whose activation of a new view definition version changes the view's scope to or from Single stops or resumes syncing it from that commit (`defra.view.sync.eligibility.becomes_ineligible`). This refusal turns away a feature not built yet, a temporary exception to the house rules kept so that a view whose sync is not built is refused rather than added and then silently never synced; it is lifted one scope at a time, as each scope's sync is built, the requirements that describe that scope's sync applying from then, and the change that builds the last scope removes it, with this requirement and its testo test.

# `defra.view.sync.eligibility.own_definitions`: Each node decides from its own definitions, in both directions

- **Parents:** ["defra.view.sync.eligibility"]

A collection's policy is local to each node and never synced, so two nodes can disagree about whether a view is eligible. Each node decides from what it holds, and refuses in both directions: a node on which the view is not eligible sends nothing of it, even to a peer on which it is, and takes nothing of it, even from a peer that sent it as eligible. With node A holding `User` without a policy and node B holding `User` under a policy, both with `UserView` over `User { name }`: a version A pushes directly to B is refused with `ViewNotSyncable` (`defra.view.sync.push.refusal`) and B's `UserView` returns only what B computed from its own documents; a broadcast A publishes is dropped by B; B pushes and broadcasts nothing of `UserView`, and answers a pull of it from A saying that it serves no definition of it.

# `defra.view.sync.eligibility.ineligible`: An ineligible view is neither sent nor taken

- **Parents:** ["defra.view.sync.eligibility"]

A node on which a view is not eligible sends no push, broadcast or retry replay of it, answers a view pull of it saying that it serves no definition of the view, a request for the changes a version of it records with no list, and a deferred group fetch of it saying that it does not serve the group, so the fetching node asks the next peer that serves the version (`defra.view.sync.push.large_version`), does not subscribe to the view's topic, admits no version of it, answering a direct push with `ViewNotSyncable` and dropping a broadcast, and starts no view pull of it: `SyncDocuments` naming the view fails with the reason the view listing's `Sync` gives (`defra.view.status.listing.fields`). A refresh or an activation on a node maintaining the view rebuilds locally, as on a node without view sync. On a view-only peer where a source the view reads has a policy, or whose active definition is not Single scope, an activation or a refresh starts a switch that waits, pulling nothing, with the reason in its action (`defra.view.sync.view_only.switch_status`), until the view is eligible again. A view that is not eligible only because it is truncated is still pulled by that switch, whose completion makes it eligible again (`defra.view.sync.eligibility.truncated`).

# `defra.view.sync.eligibility.becomes_ineligible`: A view that becomes ineligible stops syncing at the activating commit

- **Parents:** ["defra.view.sync.eligibility"]

When activating a source collection version that has a policy makes an eligible view ineligible on a node, the node sends and takes nothing of the view from the commit of that activation on, as `defra.view.sync.eligibility.ineligible` describes, and unsubscribes from the view's topic; a push or broadcast of it that arrives after that commit is refused or dropped, and a retry of a push to a replicator due after it sends nothing, the retry being kept, not dropped, so that it is sent once the view is eligible again. The node logs once at warn level the refusal text of `defra.view.sync.eligibility.policy_refusal`, naming the view and the source collection, and the view listing's `Sync` shows the same text from that commit on. The view stays in the node's P2P collections and replicators' collections. What was sent before the commit stays sent. When a later activation makes the view eligible again, sending and taking resume from that commit, the node subscribes to the view's topic again and sends the retries it kept; versions missed meanwhile arrive by the group's next version or a user's `SyncDocuments`. Activating a version of the view's own definition whose scope is not Single (`defra.view.sync.eligibility.scope_refusal`) makes the view ineligible the same way, from that commit, logging that refusal's text once instead, and activating one that is Single again makes it eligible again from that commit; on a view-only peer, the activation's switch to a definition that is not Single waits, as `defra.view.sync.eligibility.ineligible` describes.

# `defra.view.sync.eligibility.truncated`: A truncated view does not sync

- **Parents:** ["defra.view.sync.eligibility"]

While a view is truncated on a node (`defra.view.truncate.view`), the node treats it as not eligible: it sends nothing of the view, a direct push of it is refused with `ViewNotSyncable`, a broadcast is dropped, and no view pull starts except the full pull a refresh or an activation starts on a view-only peer (`defra.view.sync.view_only.refresh`). Unless an earlier refusal applies (`defra.view.sync.eligibility`), the view listing's `Sync` reads `view <view name> is truncated; it syncs again once a refresh or an activation completes`. Syncing resumes in the commit that clears the truncated mark.

# `defra.view.sync.eligibility.every_collection`: A replicator for every collection leaves out the views that do not sync

- **Parents:** ["defra.view.sync.eligibility"]

A replicator set with no collections (`SetReplicator` with `Collections: []`) takes every collection of the node as its collections, except a view whose adding the refusals of `defra.view.sync.eligibility` would turn away: each such view is left out, the node logs at warn level that refusal's text followed by `; a replicator for every collection leaves it out`, and the replicator is set for every other collection. A view left out is never pushed to that replicator, and stays out of its collections when it later becomes eligible; naming it in a later `SetReplicator` adds it once it is eligible. A view named in `Collections` is still refused with its refusal's text, and the call adds nothing. With `UserView` over `User { name }` and `ShelfView` over `User { name books { title } }`, setting a replicator with `Collections: []` succeeds, logs `view ShelfView cannot be synced yet: its outputs are grouped by their root document; only views whose every output comes from one source document sync so far (#3647); a replicator for every collection leaves it out`, and lists `UserView` and not `ShelfView` among the replicator's collections. A truncated view is not left out, as it is not refused (`defra.view.sync.eligibility.truncated`).

# `defra.view.sync.on_demand`: An `OnDemand` view is never synced

- **Parents:** ["defra.view.sync"]

A view stored `OnDemand` writes no blocks, so a node holding it `OnDemand` sends and takes nothing of it, as for an ineligible view (`defra.view.sync.eligibility.ineligible`). Unless a source it reads has a policy (`defra.view.sync.eligibility`), adding it to the node's P2P collections or a replicator's collections fails with `view <view name> is not materialized; only materialized views sync`, and the call adds nothing; `SyncDocuments` naming it fails the same way, and the view listing's `Sync` shows the same text. A view in the node's P2P collections that is patched to `OnDemand`, or whose newly activated version is stored `OnDemand` (`defra.view.generation.activation_storage`), stops syncing from that commit, as `defra.view.sync.eligibility.becomes_ineligible` describes, and one patched back to a stored setting, or that activates a stored version, syncs again once its build completes. On a view-only peer that build is a switch (`defra.view.sync.view_only.switch`), whose full pull is not refused for the view being `OnDemand`, as a truncated view's is not (`defra.view.sync.eligibility.truncated`): it waits only for a policy that makes the view ineligible. Activating a version stored `OnDemand` starts no switch on a view-only peer: its queries run live over the documents the peer holds. Two nodes holding a view `Materialized` and `MaterializedPerPull` sync with each other and reach the same output (`defra.view.sync.pull.storage_settings`).

# `defra.view.sync.push`: Pushing and broadcasting view versions

- **Parents:** ["defra.view.sync"]

A node that writes a version of an eligible view's group, by maintenance, a rebuild or a merge, sends it to peers when the version commits, never inside the source write: directly to every replicator whose collections include the view, and as a broadcast on the view's topic.

# `defra.view.sync.push.topic`: A view's broadcasts reach the nodes subscribed to it

- **Parents:** ["defra.view.sync.push"]

Adding a view's collection ID to a node's P2P collections (`AddP2PCollections`) subscribes the node to the view's broadcasts, and `ListP2PCollections` lists it, as for a document collection; removing it unsubscribes. A view's topic is named by its collection ID, which stays the same across the view's versions, so a subscription keeps receiving the view after a new definition becomes active. With nodes A and B connected, `UserView` in B's P2P collections and B a view-only peer for it, holding no `User` collection, creating `John` on A makes B's `UserView` return `John`, once A has drained its maintenance and B has admitted the version. A node maintaining `UserView` that subscribes also receives A's versions, and reuses one whose members match what it would compute instead of computing it (`defra.view.sync.merge.equivalent`). A document collection's subscribers receive nothing of a view's broadcasts, and a view's subscribers nothing of the collection's. A broadcast a subscriber missed is not sent again; the group's next version repairs it, since it carries the group's whole output.

# `defra.view.sync.push.replicator`: Replicators receive a view's versions directly

- **Parents:** ["defra.view.sync.push"]

A replicator set with a view among its collections (`SetReplicator`) receives every version of the view's groups that the node writes from then on, as a direct push, whether or not it subscribes to the view's topic. With A replicating `UserView` to B, creating `John` on A makes B's `UserView` return `John` once A has drained its maintenance and B has admitted the version.

# `defra.view.sync.push.burst`: One push per burst of changes to a group

- **Parents:** ["defra.view.sync.push"]

Source writes drained together give one version per group they change (`defra.view.maintenance.grouped`), and the node sends one push per version to each replicator and one broadcast per version: ten updates to one author's books drained in one page give one push of the author's group to each replicator and one broadcast, not ten. A write that changes no field the view reads sends nothing.

# `defra.view.sync.push.large_version`: A large version arrives whole

- **Parents:** ["defra.view.sync.push"]

A version whose view items total more than 1 MiB, such as a refresh of an All-scope view with many outputs, is pushed with its header alone, and the receiver fetches its items from the pusher a page at a time, retrying a fetch that fails at the network edge, against the pusher and any peer that serves the version, across restarts of the receiver; a peer that answers that it does not serve the group, as a node on which the view is not eligible does (`defra.view.sync.eligibility.ineligible`), counts as one not serving the version, and the next is asked. The receiver admits the version only once every item it names is local (`defra.view.sync.admission.complete`); until then the view returns the group's previous output, and the view listing's `Staged` counts the version. If the pusher now serves a newer version of the group, or a competing one, the receiver takes that version instead, when it is under a definition the receiver serves or builds, and never admits the pushed version with another version's items; the pushed version is then dropped as `defra.view.sync.admission.staged_reclaim` describes. A version within 1 MiB arrives in one push, and is admitted at once.

# `defra.view.sync.push.not_served`: A push under a definition the receiver does not serve is not taken

- **Parents:** ["defra.view.sync.push"]

A receiver takes a pushed version only under the view definition it serves, its active one, or, while it is switching or rebuilding, the one it is building (`defra.view.generation`). A direct push under any other definition, one the receiver does not hold or holds inactive, newer, older or a sibling, is refused with `ViewDefinitionNotServed`, as is a direct push of a view the receiver does not hold at all, and a broadcast of either is dropped; a push of a view the receiver holds but on which the view is not eligible is refused with `ViewNotSyncable` whatever its definition; the receiver stores none of its blocks and fetches nothing it names. The version is not lost to a receiver that later serves its definition: once a user activates that definition there, the receiver's rebuild, or on a view-only peer its full pull (`defra.view.sync.view_only.switch`), brings the definition's output.

# `defra.view.sync.push.refusal`: Refusals are final and counted

- **Parents:** ["defra.view.sync.push"]

A direct push of a view version that the receiver will never take is answered with a refusal naming the reason: `ViewNotSyncable` when the view is not eligible for sync on the receiver (`defra.view.sync.eligibility`), `ViewMaintainedHere` when the receiver maintains the view and so takes no other node's versions of it yet (`defra.view.sync.admission.maintained_refusal`), `ViewDefinitionNotServed` when the receiver does not serve the version's definition (`defra.view.sync.push.not_served`), and `ViewBlockInvalid` when the version's header, or an item the push carries, is invalid (`defra.view.sync.admission.invalid`); when more than one applies, the first in that order is given, except that a view the receiver does not hold at all is always `ViewDefinitionNotServed`. The sender treats a refusal as final: it does not retry the push, and it raises the counter `defradb.view.push.refused`, labelled by view and by reason (`ViewNotSyncable`, `ViewMaintainedHere`, `ViewDefinitionNotServed`, `ViewBlockInvalid`), by one. A refusal whose words name none of these reasons, from a receiver that runs other code, is counted, and listed in the sender's sync status, under the reason `Unknown`, so no receiver's words add a label or a status entry. Later versions of the group are pushed as usual, and each refusal of them counts again. A push whose version the receiver already holds as a head is acknowledged as taken, not refused. A version pushed with its header alone (`defra.view.sync.push.large_version`) is acknowledged once its header is taken, so an invalid item found when the items are fetched is not reported to the sender: the sender counts no refusal and does not send that version again.

# `defra.view.sync.push.retry`: Pushes that fail for a transient reason are retried durably

- **Parents:** ["defra.view.sync.push"]

A direct push to a replicator that fails because the replicator is unreachable or answers that it is at capacity or rate-limited is retried by the replicator retry sweep, across restarts of the sender, as a document push is. A retry sends the group's current versions, the latest output the sender holds for the group, under the definition it serves and, while it rebuilds, the one it builds, never the version that failed: a replicator that was offline while a group changed five times receives the group's latest version once it is back, not five. A retry that finds the group has no version left to send, because the group ended and a rebuild wrote nothing for it, sends nothing and stops retrying. A retry refused with `ViewNotSyncable`, `ViewDefinitionNotServed` or `ViewBlockInvalid` stops as `defra.view.sync.push.refusal` describes.

# `defra.view.sync.push.retry_all_heads`: A retry stops only once every current version of the group was answered

- **Parents:** ["defra.view.sync.push"]

A group can have more than one current version on the sender at once: two competing versions, or, while the sender rebuilds or switches, one in the output it serves and one in the build. The sender stops retrying a group's push to a replicator only when the push or retry that the replicator took or refused carried every one of those current versions; otherwise it retries, and the retry sends all of them. With a sender serving version S1 of a group and building version B1 of it, a push of S1 that fails while a push of B1 succeeds leaves the group to be retried, and the replicator receives S1 by a later retry; a refusal of B1 alone does not stop the retry of S1 either. A push or retry that carried every current version and was taken or refused ends the retries, as `defra.view.sync.push.refusal` and `defra.view.sync.push.retry` describe.

# `defra.view.sync.pull`: Pulling a view with `SyncDocuments`

- **Parents:** ["defra.view.sync"]

A view's output can be pulled from connected peers: by a user's `SyncDocuments`, and, on a view-only peer, by the switch an activation or a refresh starts (`defra.view.sync.view_only`). A pull compares the two nodes' view-level trees and fetches only the view items and group headers whose entries differ, never the view's source documents or a group's history. A pull, or a request for the changes a version records (`defra.view.sync.merge.recorded_changes`), is answered by any connected peer that serves the view's definition, whether or not either node is subscribed to the view's topic, as a document sync is answered: subscribing only decides whether a node receives the view's broadcasts (`defra.view.sync.push.topic`).

# `defra.view.sync.pull.sync_documents`: `SyncDocuments` naming a view pulls its output

- **Parents:** ["defra.view.sync.pull"]

`SyncDocuments` with a view's name as its collection (`POST /api/v0/p2p/documents/sync` with `{"collectionName": "UserView", "docIDs": []}`, `defradb client p2p document sync`, the embedded API and the C API) pulls the view's output from the connected peers that serve the definition this node serves, into the output this node serves. It returns once a pull from such a peer has admitted, or superseded with a newer admitted version of the same group, every entry of the peer's answer; a call whose timeout passes first keeps the versions it admitted so far, and fails with `timeout while syncing doc` if it admitted none. A version the call fetched only in part is dropped when the call ends, unless a push of it is still being fetched, and a later call fetches it again. With node A holding `John` and `Fred` in `UserView` and node B, a view-only peer serving the same definition, holding nothing, B's `SyncDocuments` of `UserView` from A returns, and B's `UserView` then returns `John` and `Fred`. A group whose version on this node is newer than the peer's keeps its version. A view's items have no docIDs, so a call naming a view with a non-empty `docIDs` fails with `view <view name> is synced whole: SyncDocuments takes no docIDs for a view`. A view that is not eligible, or stored `OnDemand`, fails with the reason the view listing's `Sync` gives. On a node that maintains the view, the call fails with `view <view name> is maintained on this node, which takes no other node's versions of it yet` (`defra.view.sync.admission.maintained_refusal`). Under NAC the call needs the permission `SyncDocuments` already needs.

# `defra.view.sync.pull.answer_definition`: A pull is answered with the served definition only

- **Parents:** ["defra.view.sync.pull"]

A node answers a view pull only with the output of the definition it serves, and the answer names that definition's view CID and carries its entry count. A node that is rebuilding, or switching on a view-only peer, answers with the definition it still serves, never with a partial build. A puller takes an answer for the definition it serves, or the one it is building, into that output; an answer for any other definition, newer, older or a sibling, pulls nothing: the puller fetches that definition through collection version sync if it lacks it, where it arrives inactive and is not served until a user activates it. A node not serving the view yet, a view-only peer before its first switch completes, answers a pull of it saying that it serves no definition of the view, and the puller asks its next peer.

# `defra.view.sync.pull.absence`: A pull never removes output on absence

- **Parents:** ["defra.view.sync.pull"]

A `SyncDocuments` of a view never removes a group's output because the answering peer has no entry for the group: a lagging peer that has never heard of a group cannot make another node drop it. A group whose output disappeared on the peer, its source documents deleted or filtered out, arrives as an empty version of the group, and once it is admitted the group's output stops being returned. With A deleting `John` after B pulled `UserView`, B's next `SyncDocuments` of `UserView` from A makes B's `UserView` return only `Fred`. A peer that rebuilt the view keeps no entry for a group with no output, so a view-only peer that missed that group's empty version keeps returning the group's last output until it pulls from a peer that still holds the empty version, receives a new version of the group, or is refreshed (`defra.view.sync.view_only.refresh`); #4018 tracks this.

# `defra.view.sync.pull.not_automatic`: A view-only peer pulls by itself only on activation and refresh

- **Parents:** ["defra.view.sync.pull"]

A node starts a view pull by itself only on a view-only peer, after a view definition becomes active there or the view is refreshed there (`defra.view.sync.view_only`). Connecting to a peer pulls nothing. A group whose latest version's broadcast a view-only peer missed, and which does not change again, stays at the version the peer holds until a user's `SyncDocuments` of the view; pulling on connect is #4028.

# `defra.view.sync.pull.storage_settings`: Nodes with different storage settings sync

- **Parents:** ["defra.view.sync.pull"]

A node holding a view `Materialized` and one holding it `MaterializedPerPull` answer a pull of the same output with the same entries, so each can pull from the other, and a pull between two nodes holding the same output fetches no view item. `ViewStorage` changes only how much work answering a pull costs on the answering node, never what a puller receives.

# `defra.view.sync.admission`: Taking a received version

- **Parents:** ["defra.view.sync"]

A version received by push or pull changes what the view returns only once it is admitted.

# `defra.view.sync.admission.complete`: A version is admitted only with all of its items

- **Parents:** ["defra.view.sync.admission"]

A received version is admitted, and its output returned by queries of the view, only once its header and every view item its output count names are local; until then the view returns the group's previous output in full, never a mix of two versions, and the view listing's `Staged` counts each received version not yet admitted. Every block received is checked against its CID, and a block that does not match is not stored, nor is an invalid one (`defra.view.sync.admission.invalid`). A version admitted on a node is admitted whole: a query returns all of its items, at their positions, and none of the version it replaced.

# `defra.view.sync.admission.invalid`: An invalid block is refused, and what it is part of with it

- **Parents:** ["defra.view.sync.admission"]

A view block is invalid when its own bytes are wrong, whatever the receiving node holds: a header or item that is not the canonical encoding of what it says, a header that does not fit its view (`defra.view.sync.admission.header_fits_view`) or misnames the versions it follows (`defra.view.sync.admission.parents_once`), or an item whose header, definition or index is not the version's. A view's output stores either zero as `0.0`, since DAG-CBOR has no negative zero, so a receiver refuses a view item holding `-0.0` as invalid. A missing block, or one that only differs from the node's own documents, is not invalid. An invalid block is never stored, and the node logs its CID, the reason and the peer it came from.

- **An invalid header** refuses its whole version. Items of it already fetched by a pull are dropped.
- **An invalid item in a push** refuses the whole push, and nothing of it is stored. The version itself is not marked bad: the same version pushed or pulled with a valid item is admitted.
- **An invalid or incomplete copy fetched from a peer** counts as that peer not serving the version, and the items are fetched from another peer that does.
- **An invalid entry in a pull** does not stop the rest: the answer's other versions are admitted and kept, and the pull has not completed (`defra.view.sync.pull.sync_documents`, `defra.view.sync.view_only.switch`).
- **A later version that follows an invalid one** is not refused for it, since each version carries its group's whole output (`defra.view.sync.admission.ancestry_fetch`).

A direct push refused this way is answered with `ViewBlockInvalid` (`defra.view.sync.push.refusal`); a broadcast is dropped. With A holding a group at version V1 and receiving a push of V2 with one item that is not canonical, A's view still returns V1's output, A stores no block of V2, and the pusher counts one refusal.

# `defra.view.sync.admission.header_fits_view`: A header whose group the view cannot have is refused

- **Parents:** ["defra.view.sync.admission"]

A group header received by any route, a push, a pull or a fetch of missing history, is stored only if its group is one the view can have: its kind is the one kind the view's query and lens give all of its groups, and its key has that kind's form (16 docID bytes for a source document, a root or a host; one slot per host of the query for a host tuple; 32 bytes for a `groupBy` or lens function group; the view's own collection ID for an All-scope view). With `AgeView` over `User(groupBy: [age]) { age }`, a pushed version whose header has kind 7, kind 260, kind 0 with a 16-byte key, or kind 4 with a 31-byte key is never admitted: its header is not stored, `AgeView` returns what it returned before the push, and its groups' later versions are admitted as usual. A version of a real group of the view is never refused by this check, whichever node wrote it. The check does not prove that the group exists: a well-formed key for a document no node holds passes it.

# `defra.view.sync.admission.parents_once`: A header naming a previous version twice is refused

- **Parents:** ["defra.view.sync.admission"]

A group header names the versions it directly follows, each once and in the order of their CIDs' binary bytes, so one version of a group has one CID whichever node wrote it. A header received by any route that names one of them twice, or names them in another order, is refused: it is not stored or repaired, its version is never admitted, and the view returns what it returned before. With a group at version V1, a pushed version whose header names V1 twice is refused, while one whose header names V1 once, with the same output, is admitted.

# `defra.view.sync.admission.existence`: An old version never brings back superseded output

- **Parents:** ["defra.view.sync.admission"]

A version whose header the node already holds and has admitted is never taken again by a push, and never becomes a head: a lagging peer that pushes a group's older version leaves the group returning its newer output, whether or not the group has since ended. A version the node received but has not admitted, still waiting for its items, is taken when it arrives again, by any route, and admitted once its items are local. A pull into a new build (a view-only peer's switch or refresh, `defra.view.sync.view_only`) admits every entry the answering peer names, its headers already held from an earlier build included, so such a pull completes even when the node already holds every block.

# `defra.view.sync.admission.ancestry_fetch`: Missing history is fetched before a version is compared

- **Parents:** ["defra.view.sync.admission"]

A received version replaces an older version of its group even when the node lacks the versions between them: before admitting it, the node fetches from the sender, or any peer serving the group, the group headers it is missing between the received version and the group's current versions, headers only, and then compares them. With a view-only peer that pulled version a1 of a group and later pulls a3, never having received a2, a3 replaces a1: the group returns a3's output and is not counted in `SplitGroups`; a lagging peer that then pushes a1 changes nothing. When a missing header is invalid, or every connected peer serving the view has answered that it does not have it or has failed to answer, the version is admitted without it, beside the group's current versions it could not be compared with: with a view-only peer holding a1 and receiving a3, and no connected peer holding a2, the group returns a3's output and is counted in `SplitGroups`. The group then returns the version furthest along in its history (`defra.view.sync.merge.head_choice`), so never one that another of its versions follows. The comparison is made again when the group's next version arrives, with whatever headers can be fetched by then.

# `defra.view.sync.admission.every_generation`: A received version is admitted into every build of its definition

- **Parents:** ["defra.view.sync.admission"]

A received version, pushed or pulled, is admitted into the output the node serves and, while it rebuilds or switches under the same definition, into the build too. A version a view-only peer's refresh admits while it pulls is therefore returned by the view at once, without waiting for the refresh to complete, and is not lost if the refresh's switch is abandoned: with a view-only peer serving a1 of a group and refreshing, a push of a2 received during the refresh makes the view return a2's output at once, and a2 is still returned after an activation abandons the refresh. A version under a definition the node builds but does not serve is admitted only into that build.

# `defra.view.sync.admission.owes_drain`: Admitting a version on a maintaining node can owe a drain

- **Parents:** ["defra.view.sync.admission"]

On a node maintaining a view whose scope is not All, admitting a received version that leaves a group with a version whose members differ from the node's own source documents, in the changes to the fields the view reads, owes the group maintenance, as a source write does: `MaintenanceOwed` rises by one and, once drained, the group returns what the node's own documents give, and the node syncs that version, unless a version the node admitted before the drain ran already includes every change the node holds (`defra.view.sync.merge.adds_something`). Admitting a version owes nothing when its members match the node's own documents, or when a version in its history, itself included, has the members the node's own documents give: that version's writer already held every change the node holds. With nodes A and B maintaining a view over `User { name }` and syncing `User`: A renames `John` to `Johnny` and B, before receiving that, renames `John` to `Jon`; each drains and pushes its version. B admitting A's version before A's rename reaches it owes B a drain, which writes nothing: B's own version already returns `Jon`, and B cannot list A's version as a parent without A's rename (`defra.view.sync.merge.parent_check`), so the group stays split on B. A admitting B's version once it holds both renames owes A a drain, whose version follows both, and B takes that version in place of its own. A version written by a node that already held B's rename owes B nothing. Once both renames have reached both nodes and both have drained, neither node writes another version of the group until a source document changes again. Admitting a version of an All-scope view owes nothing (`defra.view.sync.admission.all_scope`).

# `defra.view.sync.admission.first_version`: A received first version never drops a member this node holds

- **Parents:** ["defra.view.sync.admission"]

On a node maintaining a view of a `groupBy` query or of a lens that declares `Fn`, a group can have members here before it has any output. Admitting another node's first version of that group, computed without some of those members, owes the group maintenance (`defra.view.sync.admission.owes_drain`), and once drained the group returns every member this node's own documents give, those it held before the version arrived included. With nodes A and B maintaining a view whose lens declares `Fn`, groups books by author and outputs an author's row only once the author has two books, and syncing `Book`: A creates `Ann`'s first book, and B, before receiving it, creates two books by `Ann` and pushes the group's first version. Once A holds B's books and has drained, A returns `Ann` with all three books and syncs that version, never `Ann` with B's two alone.

# `defra.view.sync.admission.all_scope`: An All-scope view returns a received version without a refresh

- **Parents:** ["defra.view.sync.admission"]

On a node maintaining an All-scope view, admitting a received version owes nothing: the view is not run, `MaintenanceOwed` stays 0, and the view returns the version the head choice serves (`defra.view.sync.merge.head_choice`), so its output can change on this node without a refresh here, as on a view-only peer. A source write still never changes it (`defra.view.maintenance.all_scope`): the node runs the view only when it is refreshed, and the refresh writes a version only as `defra.view.sync.merge.adds_something` describes, so what the view returns after a refresh is the refresh's output only when the head choice serves the refresh's version. With nodes A and B maintaining a view over `User(order: {name: ASC}) { name }`, both holding `John`, and syncing `User`: A creates `Fred` and refreshes, and once A's version reaches B, B returns `Fred` and `John` without refreshing, whether or not `Fred`'s document has reached it. With A and B not syncing `User`: B creates `Zoe` and refreshes, then A creates `Fred` and refreshes; the two versions compete, every node holding both returns the output of the one the head choice serves, `John` and `Zoe` or `Fred` and `John`, never all three, and counts the group in `SplitGroups`. A then creates `Shahzad` and refreshes: once A's new version reaches them, every node returns `Fred`, `John` and `Shahzad`, B included, and `Zoe` is in no node's output until a node holding both nodes' documents writes the view again, after syncing `User` or by merging with `ReExecute` (`defra.view.sync.merge.re_execute`).

# `defra.view.sync.admission.staged_reclaim`: Versions never completed are reclaimed

- **Parents:** ["defra.view.sync.admission"]

A received version that is not admitted is kept only while something is still bringing it in, and no elapsed time ever drops it. It is dropped in the background, and leaves `Staged`, when its definition is neither the one the node serves nor the one it is building, or once nothing is bringing it in any more:

- **A direct push** brings a version in until it is admitted, or until the peer that pushed it answers that it no longer serves that version and no connected peer serves it either. While that peer is offline the version is kept, since its push was acknowledged and will not be sent again. A peer whose copy is invalid does not serve it (`defra.view.sync.admission.invalid`).
- **A broadcast** brings a version in until it is admitted, or until no connected peer serves it.
- **A `SyncDocuments` call** brings a version in until the call ends, or the node restarts.
- **A view-only peer's switch or refresh** brings a version in until it completes or is abandoned, across its attempts and across restarts.

A version that a push and a pull are both bringing in is kept until neither is. A version dropped this way that arrives again is taken as new. With A pushing a large version V1 of a group to B and then writing V2 before B has fetched V1's items, B drops V1 and takes V2, and `Staged` returns to 0. A version pushed by a peer that never comes back, of a group that never gets a newer version, stays in `Staged` until its definition is replaced; the view's output is not affected.

A version that becomes an ancestor of an admitted version of its group, in the served output and in every build of its definition the node is running, leaves `Staged` too, its header kept and its fetched items dropped; being an ancestor in one of them is not enough, so a view-only peer's refresh answered by a lagging peer, which needs that version in its build, completes rather than fetching and losing its items again and again. Reclaim never drops the items of an admitted version: a query of the view returns the same output before and after it. The gauge `defradb.view.staged`, labelled by view, reports the number of staged versions, and the counter `defradb.view.staged.dropped`, labelled by case (`definition`, `ancestor`, `abandoned`), counts the versions reclaimed.

# `defra.view.sync.admission.maintained_refusal`: A node that maintains a view takes no other node's versions of it yet

- **Parents:** ["defra.view.sync.admission"]

Until admission on maintaining nodes is built, only a view-only peer takes view versions from peers. A node that maintains a view (`defra.view.sync.view_only.role`) admits none of its versions from another node, by push, broadcast or pull, into a build that rebuilds the view from its sources, or into an output such a build produced: it serves only the versions it writes itself. A direct push of the view to it is refused with `ViewMaintainedHere` (`defra.view.sync.push.refusal`), after `ViewNotSyncable` and before `ViewDefinitionNotServed`; a broadcast of it is dropped; `SyncDocuments` naming the view fails with `view <view name> is maintained on this node, which takes no other node's versions of it yet`; and it starts no request for the changes a version records (`defra.view.sync.merge.recorded_changes`). It still sends what it writes, by push, broadcast and retry, and answers pulls, deferred group fetches and requests for recorded changes, as `defra.view.sync.push` and `defra.view.sync.pull` describe. A view-only peer is unaffected: a switch's pull, `SyncDocuments`, pushes and broadcasts are admitted into an output a switch filled, or is filling, as before. A node that is view-only for a view and then gains its collections admits into the output it serves until the rebuild its next activation or refresh starts completes, and nothing after; one that loses a collection admits again once the switch its next build starts is filling. With nodes A and B maintaining `UserView` over `User { name }` and C a view-only peer, A's versions reach C, and a push of them to B is refused with `ViewMaintainedHere`: B returns only what its own documents give. Two maintaining nodes therefore never compete or merge (`defra.view.sync.merge`); each serves its own versions until its sources sync and its own maintenance writes the same version, and a view-only peer holding both nodes' versions serves the one the head choice picks (`defra.view.sync.merge.head_choice`). This keeps a version written by a node no one trusts out of the output of the nodes that compute the view, before #3856 says who may produce a view's output (`defra.view.sync.admission.adopt`). This refusal turns away a feature not built yet, a temporary exception to the house rules; the requirements that describe a maintaining node admitting a received version (`defra.view.sync.admission.owes_drain`, `defra.view.sync.admission.all_scope` on a maintaining node, `defra.view.sync.admission.first_version`, and the merges of `defra.view.sync.merge` a maintaining node writes) apply from the change that builds that admission, which removes this requirement and its testo test.

# `defra.view.sync.admission.adopt`: A node adopts another node's view output without its sources

- **Parents:** ["defra.view.sync.admission"]

A node admits another node's view items without running the view: a view-only peer, which holds none of the view's source collections, returns, once it has admitted them, exactly the view output the producing node returned, item for item and in the same order, and never fetches a source document for it. Nothing yet says which nodes may produce a view's output: until #3856 adds producer rules, any peer's unsigned version of an eligible view is admitted, so a view-only peer returns whatever output a peer sends it for the view, as a node admits any peer's unsigned document change today. The priority a version's header gives is not checked against the versions it follows, so a peer's version with a priority far above its group's, up to the largest a header can carry, is served by every node that admits it (`defra.view.sync.merge.head_choice`), and no later version can rise above it: the group returns that version's output until the view definition is replaced. Checking it would need each group's whole header history on every node.

# `defra.view.sync.view_only`: View-only peers and definitions

- **Parents:** ["defra.view.sync"]

A view-only peer serves a view's output only for the definition active on it, and moves to another definition only by a switch: a full pull of the new definition's output, served only once complete.

# `defra.view.sync.view_only.role`: A node maintains a view only when it holds every collection the view reads

- **Parents:** ["defra.view.sync.view_only"]

When a build of a view starts, by `AddView`, an activation, a refresh or a change of storage from `OnDemand`, the node maintains the view if every collection the view's query reads, through relations and migrations included, exists on it, and rebuilds it from the source documents it holds, however few; otherwise it is a view-only peer for that view and the build is a switch, a full pull from peers (`defra.view.sync.view_only.switch`). With `UserView` over `Author { name books { title } }` received on a node that holds `Author` and not `Book`, activating it starts a switch, listed as `defra.view.sync.view_only.switch_status` describes, and no rebuild; once the node adds `Book` (with no documents), the next activation or refresh of `UserView` rebuilds it, and the view then returns what the node's own documents give. A build already running when the missing collection is added goes on as it started, until a refresh or an activation: a refresh that finds a running full pull once the node holds every collection the view reads does not join it, but replaces it with a rebuild, and every refresh waiting on the pull waits on the rebuild instead and returns when the rebuild completes. Every source write the node commits from the moment the collection is added is in the rebuild's output.

# `defra.view.sync.view_only.serves_active`: A view-only peer serves only its active definition

- **Parents:** ["defra.view.sync.view_only"]

A view definition a node receives through collection version sync arrives inactive (`defra.view.generation.activation`), its first version included, so a view-only peer returns nothing for a view until a user activates one of its definitions there and that definition's switch completes. From then on it returns only the output of the definition active on it, and answers pulls only with it (`defra.view.sync.pull.answer_definition`). A peer that receives a new definition keeps serving the one active on it; nothing settles two nodes that activate different definitions.

# `defra.view.sync.view_only.embedded_types`: A view-only peer holds the types a view's output embeds

- **Parents:** ["defra.view.sync.view_only"]

Collection version sync of a view also syncs the definition of every type the view's output embeds, the `interface` types of the view's SDL, such as `BookView` in `type UserView { name: String books: [BookView] } interface BookView { title: String }`, before the view's own definition, by the collection ID the view's field block names, and so on for the types those embed. The node needs none of the view's sources for it. A view's field blocks name an embedded type by the ID its definition has without the view's query, so the node that adds the view also stores that definition's block, under that ID, beside the type's own version; a view added before this block was stored is synced without its embedded types, as before. It holds each such type embedded only, as the node that added the view does: `__type(name: "BookView")` resolves, `UserView`'s `books` is a list of `BookView`, and a query naming `BookView` at its root fails with `Cannot query field "BookView" on type "Query".`, as on that node. So a node that only received `UserView` answers a query of it once its switch completes, and resolves its type, exactly as the node it received it from. An embedded type that no connected peer serves is not synced, and the view's definition is synced without it.

# `defra.view.sync.view_only.list_fields`: A field block says when a relation field holds a list

- **Parents:** ["defra.view.sync.view_only"]

A list of an embedded type, such as a view's `books: [BookView]`, has a field definition block of its own, as a single-object relation's primary side does, though it is not primary: no field of the embedded type can carry it. A relation field that holds a list writes `isArray: true` in its field definition block, so a node that receives the definition rebuilds the field as a list without holding an earlier version of it (`defra.view.sync.view_only.embedded_types`). Every other list side of a relation still has no block of its own. A field that holds no list writes no `isArray` key, so every definition without such a field keeps the bytes, and the collection and version IDs, it had before the key existed; a definition with one gets a new version ID. A block written before the key existed, which states no `isArray`, keeps a replaced field's list-ness, since a patch never changes it. Go's field definition block has no such key, and Go rebuilds such a field from a block as a single object: a view with a list relation in its output has a version ID on Rust that Go does not compute for the same SDL.

# `defra.view.sync.view_only.switch`: Activation switches a view-only peer once a full pull completes

- **Parents:** ["defra.view.sync.view_only"]

Activating a view definition on a view-only peer starts a switch: a full pull of that definition's output from the connected peers that serve it, whether or not they subscribe to the view's topic, into a new build. With node A maintaining `UserView` and replicating it to B, a view-only peer, and neither subscribed to the view's topic, activating a new definition on both completes B's switch from A once A's rebuild under it completes. Until the switch completes, queries of the view return the previously served definition's output, or nothing for a view's first definition, never a mix of two definitions. The switch completes once every entry of a serving peer's answer is admitted into the new build, or superseded there by a newer admitted version of the same group, whether or not the peer's output changed meanwhile; at that moment queries return only the new definition's output. A pull attempt that fails, or finds no peer serving the definition, is retried with jittered backoff of at most 10 minutes between attempts, keeping what earlier attempts admitted and fetched, and asking another serving peer first when one is connected. An attempt whose answer names an invalid version or item (`defra.view.sync.admission.invalid`) fails, with the answer's valid versions admitted: the invalid entry is never skipped, so the switch completes only from an answer without it, or once a newer version of its group is admitted. A push under the new definition starts an attempt at once. The switch has no deadline: it ends only when it completes or another activation replaces it (`defra.view.sync.view_only.second_activation`). Pushes under the new definition received during the switch are admitted into the new build.

# `defra.view.sync.view_only.switch_status`: A switch is listed with what it waits on

- **Parents:** ["defra.view.sync.view_only", "defra.view.status.build_action"]

A view-only peer's switch is listed by `ListActions`, and in the view listing's `Execution`, as a build (`defra.view.status.build_action`) with `Subject` the view CID of the definition it switches to and `Status` 1 (`IN_PROGRESS`), and, unlike a rebuild, with a `Reason` and a `Pending`. While no connected peer serves the definition, `Reason` is `switching to definition <view CID>: waiting for a peer that serves definition <view CID>` and `Pending` is 0. While a pull runs, `Reason` is `switching to definition <view CID>: <n> of <N> versions admitted` and `Pending` is `N − n`, where `N` is the entry count the answering peer's answer carried and `n` the number of that answer's entries already admitted into the new build or superseded there by a newer version of the same group. Versions pushed into the new build for groups the answer does not name do not count, so `Pending` is never negative and reaches 0 only when the switch can complete. After an attempt that found an invalid block, `Reason` is followed by `, invalid block <CID> from peer <peer ID>` until an attempt finds none. While a source the view reads has a policy on the peer, or the definition it switches to is not Single scope (`defra.view.sync.eligibility.scope_refusal`), `Reason` is `switching to definition <view CID>: ` followed by the reason the view listing's `Sync` gives, and `Pending` is 0; a truncated view's switch pulls, and shows its progress as any switch does. The gauge `defradb.view.switch.pending`, labelled by view, is 1 while a switch runs and 0 otherwise, and the counter `defradb.view.switch.attempts`, labelled by view, counts its pull attempts. A completed switch is no longer listed.

# `defra.view.sync.view_only.second_activation`: The latest activation wins during a switch

- **Parents:** ["defra.view.sync.view_only", "defra.view.generation.latest_wins"]

On a view-only peer serving A and switching to B, activating C abandons B's switch, its action disappears, its pull retries stop, its admitted output is never served, and a switch to C starts; activating A abandons B's switch and starts nothing, A staying served; activating B again changes nothing. A refresh waiting on the abandoned switch fails as `defra.view.refresh` describes. Activating B again later starts a new switch, with a full pull. No activation is refused because a switch is running.

# `defra.view.sync.view_only.refresh`: A refresh on a view-only peer is a full pull

- **Parents:** ["defra.view.sync.view_only", "defra.view.refresh"]

`RefreshViews` of a view on a view-only peer starts a switch under the active definition, with the same completion, retries and status as an activation's (`defra.view.sync.view_only.switch`, `defra.view.sync.view_only.switch_status`), and returns once it completes; a refresh while a switch of the active definition runs joins it, and starts no second one, whatever the view's scope. For an All-scope view this overrides `defra.view.refresh.all_scope_follow_up`, which exists so a refresh includes the node's own source writes made after its build started; a view-only peer holds none of the view's sources, so no write of its own can be missing from the running pull. A joined refresh returns the answering peer's output together with every version received while the switch runs (`defra.view.sync.admission.every_generation`), and that answer can predate the refresh: a version a maintainer wrote after answering, and that did not reach this peer, is not returned until a later refresh or `SyncDocuments` brings it. Until it completes, the view returns its previous output, together with any version admitted meanwhile (`defra.view.sync.admission.every_generation`). Once it completes, it returns the answering peer's output, except that a group with a newer version admitted during the refresh returns that version; a group whose output only this peer still returned, after it missed the group's empty version, is returned no more. A refresh whose caller's deadline passes first stops waiting, and the switch goes on. A refresh transfers only the blocks the peer does not already hold. A refresh answered by a peer that lags behind this one can leave the view returning older output for a group than before the refresh; the group's next version, pushed or pulled, repairs it.

# `defra.view.sync.merge`: Merging a view's output across nodes

- **Parents:** ["defra.view.sync"]

Two nodes can write versions of one group concurrently. A view's output on every node is then decided by the same rules, whatever order blocks arrived in.

# `defra.view.sync.merge.convergence`: Nodes holding the same sources return the same output

- **Parents:** ["defra.view.sync.merge"]

Two nodes that serve the same view definition, sync its source collections with each other, and have drained their maintenance return the same output from the view, item for item and in the same order, once each has received the other's source changes and view versions. A node that writes a group from the same members another node's admitted version records reuses that version rather than computing its own, and does not count the group as split.

# `defra.view.sync.merge.head_choice`: Competing versions are served one whole version, the same on every node

- **Parents:** ["defra.view.sync.merge"]

While a group has competing versions on a node, its queries return one version's output in full, never a mix of two: the version furthest along in the group's history, and, between versions equally far along, the one whose CID is greater as binary bytes. Every node holding the same competing versions returns the same output for the group, view-only peers included, and a pull between two such nodes fetches nothing for the group.

# `defra.view.sync.merge.equivalent`: Versions computed from the same members do not compete

- **Parents:** ["defra.view.sync.merge"]

Two versions of a group under one definition whose members hold the same changes to the fields the view reads, such as one written by a node that drained two changes one at a time and one written by a node that drained them together, do not compete: neither is merged or re-executed, the group is not counted in `SplitGroups`, and the group's next change on any node follows both. Two versions whose members read the same values from different changes do compete: with two nodes that maintain a view and never receive each other's source changes each incrementing the same counter field once from the same starting value, both return the value after one increment, the group is counted in `SplitGroups` on every node that holds both versions, and it settles once a node holding both increments writes the group again, returning the value after two, or a node set to `ReExecute` merges it. Writing a field the value it already holds is no change. A version covered by another (`defra.view.sync.merge.covered`) no longer competes with it.

# `defra.view.sync.merge.covered`: A version a competing version's history already includes stops competing

- **Parents:** ["defra.view.sync.merge"]

A version H of a group stops competing with another version K, and leaves `SplitGroups` if no other version competes, only when all three hold: K is the version the head choice serves of the two (`defra.view.sync.merge.head_choice`); H's members and definition equal those of a version A that is an earlier version in K's history; and every version H follows is A itself or in A's history, so that H branched off K's line. With node A writing G1 → G2 → G3 and node B writing G2′ from G1, with G2′'s members equal to G3's, and A then writing G4 on G3 without having received G2′, a node holding G4 and G2′ serves G4 and does not count the group as split. Whatever order a node received the versions in, it reaches the same decision, so every node returns the same output for the group. H may follow A itself, on a node that could not walk the history between them: with maintainer Q missing a header of the group's history, Q can keep a version beside a version that descends from it, and its merge over both, with the newer one's members and following it, is H. Another node's next version K on that same newer version is as far along as H. On a node holding the whole history, when K's CID is the greater, K is served and H stops competing with it, and the group is not counted in `SplitGroups`; when H's is, H is served and keeps competing, until a version following both is written. Two versions never cover each other: with node A writing X → Y and node B writing X → Y → X′, where X′'s members equal X's, the group keeps a version to serve, and the one served is never the one removed. The covered version is kept in the group's history.

# `defra.view.sync.merge.stale`: A stale version is superseded by a merge version, never silently dropped

- **Parents:** ["defra.view.sync.merge"]

When a maintaining node holds competing versions of a group, and one of them has the members the node's own source documents give, every other version the node may follow under `defra.view.sync.merge.parent_check` is stale: the node has merged every change that version records, so the matching version already reflects them. The parent check is the only test. The node learns the changes a version records as `defra.view.sync.merge.recorded_changes` describes, and until it knows them the version is not stale and keeps competing. The node writes a new version of the group that follows the matching version and every stale one, with the matching version's members and output, without running the view's query or lens, and syncs it. A view-only peer, which cannot tell which version is stale, receives that version, which replaces them all, so it returns the same output as the maintaining node: with A writing a group's version from B's source change before B's own version of the group, built without a change A also holds, arrives, A writes a version following both, and every node then returns the same output and no longer counts the group in `SplitGroups`. The node never drops a stale version from its own versions without writing one.

# `defra.view.sync.merge.parent_check`: A version follows only versions whose inputs the writer held

- **Parents:** ["defra.view.sync.merge"]

A maintaining node writing a new version of a group lists a current version of the group as one it follows only when, for every member whose changes to the fields the view reads differ between that version and the version being written, it has merged every such change the current version records into its own copy of that source document; a change it has received but not yet merged does not count. This holds when the group has a single current version too. The node learns which changes a current version records as `defra.view.sync.merge.recorded_changes` describes. A current version it cannot list keeps competing with the new one, and the group stays counted in `SplitGroups`. When it can list none, the new version follows the last version the node itself wrote or reused for the group. With node A holding a group's version computed from a change to `John` that A has not received, A's next write to the group lists only its own previous version, the group stays split on A and on every view-only peer, and it settles once A receives `John`'s change and writes the group again, or a node holding both changes does.

# `defra.view.sync.merge.adds_something`: A refresh or drain writes a version only when it adds something

- **Parents:** ["defra.view.sync.merge"]

A refresh on a maintaining node, of a view of any scope, and the drain of maintenance a group is owed write no new version of the group when the members the node's own source documents give are those of a current version of the group, or of an earlier version in a current version's history: that version's writer held every change the node holds, so the node has nothing to add, and the group keeps returning what it returned before. The one exception is a current version with those members beside a competing version that is stale (`defra.view.sync.merge.stale`): the node then writes the version that follows both, as that requirement describes. A drain that writes nothing this way still completes, and `MaintenanceOwed` falls as for any drain. Otherwise the refresh or drain writes a version, following the versions `defra.view.sync.merge.parent_check` lets it follow. With nodes A and B maintaining an All-scope view over `User { name }`, both holding `John`, A receiving B's changes to `User` and B not receiving A's: B creates `Zoe` and refreshes; A creates `Fred`, receives `Zoe`'s change and refreshes, writing a version that follows B's. A refresh on B with no new change then writes nothing, and every node goes on returning `Fred`, `John` and `Zoe`, the output of the version A wrote. With nodes P and Q maintaining a view over `User { name }`, syncing `User`, and renaming `John` concurrently, P to `Johnny` and Q to `Jon`: Q writes V for `Jon`, receives P's version and so owes a drain, and before it runs receives P's merge M over P's version and V, which P wrote once Q's rename reached it. Q's drain then finds `Jon`'s members in V, in M's history, and writes nothing, so no node returns `Jon` once it holds M.

# `defra.view.sync.merge.split`: Split groups are counted

- **Parents:** ["defra.view.sync.merge"]

The view listing's `SplitGroups` counts the view's groups whose versions compete, with different members, on this node, and the gauge `defradb.view.groups.split`, labelled by view, reports the same number. The counters `defradb.view.group.splits` and `defradb.view.group.merges`, labelled by view, count groups as they become split and as they are settled, and reset on restart. A split persists while the nodes that wrote the competing versions never receive each other's source changes and no node that sees both merges them (`defra.view.sync.merge.re_execute`); meanwhile every node returns the output `defra.view.sync.merge.head_choice` picks. A split settles when a node holding the sources writes the group again, or a node set to `ReExecute` merges it, and its version reaches this node.

# `defra.view.sync.merge.recorded_changes`: A node learns the changes a version records from its peers

- **Parents:** ["defra.view.sync.merge"]

A version records, for each member, which changes to the fields the view reads it was computed from, as a hash of that list, without listing them. A maintaining node that needs a member's list to write a group (`defra.view.sync.merge.parent_check`) asks its connected peers for it, whether or not they subscribe to the view's topic, one member at a time: the request names the view, the definition, the group's grouping ID and the hash, and a peer answers with the list of changes that hash was computed from, or with no list when it keeps none for that hash. The node uses an answer only if it is exactly the list the version records: a peer answering with any other list never makes the node list the version, and the node asks another peer. A node on which the view is eligible for sync (`defra.view.sync.eligibility.ineligible`) keeps each list it wrote or was answered with, and answers with it, while a version of the group on that node records it and is a current version or is followed directly by one; under `PreserveHistory` (`defra.view.settings.source_retention.preserve_history`), while any version of the group it holds records it. A list is therefore kept for about two versions of a group, not for its whole history, unless the view is `PreserveHistory`. A node waiting for a version's lists that no peer keeps any more still closes the split: the writer's later versions follow that version, each one that reaches the node replaces it (`defra.view.sync.admission.ancestry_fetch`), and the node asks for the later version's lists instead, so once the group stops changing, a node that has merged every change lists the writer's last version. While no peer answers, the version keeps competing and the group stays counted in `SplitGroups`; nothing fails. A node that cannot fetch a header between that version and the writer's later one cannot tell that the later one follows it (`defra.view.sync.admission.ancestry_fetch`) and keeps the version beside it: the version is never returned, since the later one is further along, but unless the view is `PreserveHistory` the group stays counted in `SplitGroups` on that node until the view's next build.

# `defra.view.sync.merge.re_execute`: `ReExecute` merges competing versions by running the view

- **Parents:** ["defra.view.sync.merge", "defra.view.settings.head_merge"]

On a node whose `ViewHeadMerge` is `ReExecute`, a group whose versions compete because the node received them as view blocks, without the source changes behind them, is merged: the node fetches every source document version the merge needs that it does not hold, purged versions included, which are brought back, runs the view over the merged sources, and writes one version that follows the competing ones and is synced like any other. Once drained, the group returns what a node holding all the source changes returns, and leaves `SplitGroups`. Nodes that merge the same versions write the same version. A merge whose source versions cannot be fetched leaves the group split, returning the output `defra.view.sync.merge.head_choice` picks, and is tried again later; nothing fails. Under `Off`, the default, the node merges nothing and returns that output until a merged version arrives from elsewhere. A view-only peer, which holds none of the view's source collections, merges nothing and gets the same output under either value.
