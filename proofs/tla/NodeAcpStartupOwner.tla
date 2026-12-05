---- MODULE NodeAcpStartupOwner ----
\* The story, in plain words.
\*
\* An operator starts a node, stops it and starts it again, as many times as
\* they like, on the same store. Each start may ask for node access control
\* (NAC) and may name the DID that owns it: `defradb start --node-acp-owner`,
\* the C option `node_acp_owner`, `NodeBuilder::with_node_acp_owner`. Naming
\* an owner also asks for NAC. Between starts the owner may turn NAC off and
\* on again, and in development may purge it, which wipes it back to never
\* set up.
\*
\* The store remembers NAC's status and its owner. The first start that sets
\* NAC up records the owner that start named. A start without an owner cannot
\* set NAC up: it fails. A later start that names a different owner still
\* starts, keeps the recorded owner and logs a warning.
\*
\* What must never happen:
\*   1. a restart replaces the recorded owner with the one it names, handing
\*      the node to whoever restarts it - INV_OwnerIsFirst;
\*   2. NAC is set up with nobody owning it, so nobody can manage it -
\*      INV_SetUpHasOwner;
\*   3. a restart names another owner and the operator is not told it was
\*      ignored - INV_OtherOwnerWarned.
\*
\* The Rust code this models:
\*   crates/database/db/src/nac/mod.rs NacManager::initialize: the
\*     NotConfigured branch enables NAC with the given owner or fails
\*     ("can not start nac without identity"); the Enabled and
\*     DisabledTemporarily branches keep the stored owner and call
\*     NacManager::warn_on_another_owner;
\*   crates/entry-points/defra-node/src/assemble.rs nac_owner and
\*     crates/entry-points/cli/src/commands/start/server_acp.rs
\*     Node::setup_nac_manager: naming an owner asks for NAC
\*     (AcpConfig::node_enabled_at_start, NodeBuilder::with_node_acp_owner).
\*
\* Out of the model: who may disable, re-enable or purge (Nac.tla checks
\* that), and the storage under the status (one atomic write each).

EXTENDS Naturals  \* counting starts

CONSTANTS
  Owners,      \* the DIDs a start may name as the owner
  NoOwner,     \* the value standing for "no owner named" or "none recorded"
  MaxStarts,   \* how many starts the model tries
  Mode         \* "Correct", or the one bug a RED configuration plants

\* The bugs a RED configuration can plant, one at a time.
Modes == {"Correct", "BugRestartOverwrites", "BugEnableWithoutOwner", "BugSilent"}

\* NoOwner is not one of the DIDs, and Mode names a known bug or none.
ASSUME NoOwner \notin Owners /\ Mode \in Modes

\* What a start may name as the owner: one of the DIDs, or none.
Given == Owners \cup {NoOwner}

\* What the store can say about NAC.
Statuses == {"NotConfigured", "Enabled", "Disabled"}

VARIABLES
  status,   \* the stored NAC status
  owner,    \* the stored owner, NoOwner while NAC was never set up
  first,    \* (bookkeeping) the owner named by the start that set NAC up
  missed,   \* (bookkeeping) TRUE once a start ignored an owner without warning
  starts    \* how many starts have run

vars == <<status, owner, first, missed, starts>>

\* Every variable holds a value of the right kind.
TypeOK ==
  /\ status \in Statuses                 \* a known status
  /\ owner \in Given                     \* a DID or none
  /\ first \in Given                     \* a DID or none
  /\ missed \in BOOLEAN                  \* a flag
  /\ starts \in 0..MaxStarts             \* a bounded count

\* A new store: NAC never set up, no owner, nothing started yet.
Init ==
  /\ status = "NotConfigured"            \* never set up
  /\ owner = NoOwner                     \* nobody owns it
  /\ first = NoOwner                     \* no start has set it up
  /\ missed = FALSE                      \* no warning owed yet
  /\ starts = 0                          \* no start has run

\* Whether a start asks for NAC: by the enable option, or by naming an owner.
Asks(enable, given) == enable \/ given # NoOwner

\* Whether a start on a store already set up names an owner other than the
\* recorded one: the case the warning is for.
OtherOwner(given) == status # "NotConfigured" /\ given # NoOwner /\ given # owner

\* A start with the enable option `enable` naming `given`.
\* - Not asking for NAC: the stored NAC loads as it is.
\* - First setup with an owner: NAC is enabled and the owner recorded.
\* - First setup without an owner: the start fails and nothing changes,
\*   unless BugEnableWithoutOwner sets NAC up owned by nobody.
\* - A store set up before: the stored owner stays, and a different named
\*   owner is warned about, unless BugRestartOverwrites records it or
\*   BugSilent says nothing.
Start(enable, given) ==
  /\ starts < MaxStarts                                     \* a start is left to try
  /\ starts' = starts + 1                                   \* this one runs
  /\ IF ~Asks(enable, given)
       THEN UNCHANGED <<status, owner, first, missed>>      \* NAC loads as stored
     ELSE IF status = "NotConfigured"
       THEN IF given # NoOwner
              THEN /\ status' = "Enabled"                   \* first setup
                   /\ owner' = given                        \* records the named owner
                   /\ first' = given                        \* remember who set it up
                   /\ UNCHANGED missed
            ELSE IF Mode = "BugEnableWithoutOwner"
              THEN /\ status' = "Enabled"                   \* bug: set up anyway
                   /\ UNCHANGED <<owner, first, missed>>    \* owned by nobody
            ELSE UNCHANGED <<status, owner, first, missed>> \* the start fails
     ELSE /\ owner' = IF Mode = "BugRestartOverwrites" /\ given # NoOwner
                        THEN given                          \* bug: the restart takes over
                        ELSE owner                          \* the first owner stays
          /\ missed' = (missed \/ (Mode = "BugSilent" /\ OtherOwner(given))) \* a skipped warning
          /\ UNCHANGED <<status, first>>                    \* the status loads as stored

\* The owner turns NAC off for a while.
Disable ==
  /\ status = "Enabled"                  \* only an enabled NAC turns off
  /\ status' = "Disabled"                \* it is now off, still set up
  /\ UNCHANGED <<owner, first, missed, starts>>

\* The owner turns NAC back on.
ReEnable ==
  /\ status = "Disabled"                 \* only a disabled NAC turns back on
  /\ status' = "Enabled"                 \* it is on again, same owner
  /\ UNCHANGED <<owner, first, missed, starts>>

\* A development purge wipes NAC back to never set up, so the next start
\* that names an owner sets it up afresh.
Purge ==
  /\ status # "NotConfigured"            \* there is something to purge
  /\ status' = "NotConfigured"           \* never set up again
  /\ owner' = NoOwner                    \* no owner recorded
  /\ first' = NoOwner                    \* no start has set this one up
  /\ UNCHANGED <<missed, starts>>

\* Anything that can happen next.
Next ==
  \/ \E enable \in BOOLEAN, given \in Given : Start(enable, given) \* a start
  \/ Disable                                                        \* turn off
  \/ ReEnable                                                       \* turn on
  \/ Purge                                                          \* wipe

\* The whole behaviour: start new, then take steps.
Spec == Init /\ [][Next]_vars

\* A store with NAC set up is owned by the owner named by the start that set
\* it up, whatever later starts named.
INV_OwnerIsFirst == status # "NotConfigured" => owner = first

\* A store with NAC set up always has an owner who can manage it.
INV_SetUpHasOwner == status # "NotConfigured" => owner # NoOwner

\* No start ignored the owner it named without warning.
INV_OtherOwnerWarned == ~missed

====
