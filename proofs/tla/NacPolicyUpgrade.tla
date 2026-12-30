---- MODULE NacPolicyUpgrade ----           \* the model's name
\* The story, in plain words.
\*
\* A node that ran an older build has a node-access-control (NAC) policy in its
\* store whose body predates the `collection` resource, or has it but predates
\* node permissions added since (`backup-export`, `backup-import`,
\* `backup-store`, `list-view`): either is
\* "the old body" here, since the rewrite treats every body a build wrote
\* alike. At startup the node publishes the current body for decisions and
\* rewrites the stored body in place, in one transaction, leaving every
\* relationship tuple alone: the owner, the admins and the permission grants
\* keep working, and the permissions the old body lacked (`create-collection`,
\* `backup-export`, `backup-import`, `backup-store`, `list-view`) can be
\* granted afterwards.
\*
\* The body and the relationships live under separate keys. The rewrite reads
\* the body and writes it, if it differs, in the same transaction, so a
\* concurrent write either commits first (the rewrite sees its result) or loses
\* to it: its commit conflicts, the whole start runs again, and the second try
\* sees the body the winner left. A node whose NAC was never configured stores
\* no policy: there is no key to rewrite, the upgrade writes nothing, and the
\* node stays not configured. A node already on the current body writes nothing
\* either, so a second start is a no-op.
\*
\* What must never happen:
\*   1. a relationship the store held before the upgrade is gone after it
\*      (INV_GrantsSurvive);
\*   2. a permission check, running beside the upgrade, reads a store with no
\*      policy body while NAC is configured (INV_BodyAlwaysPresent);
\*   3. the upgrade changes NAC's status or its owner: a configured store
\*      keeps the status and owner it started with, a never-configured one
\*      stays not configured with no owner (INV_StatusAndOwnerKept);
\*   4. the store takes a second policy-body write, the second one writing a
\*      body that was already current: a second start, or a start that lost
\*      its commit to a rival's write and committed anyway (INV_Idempotent);
\*   5. a store NAC was never configured on takes a policy body, a tuple or a
\*      body write (INV_NeverConfiguredStoresNothing);
\*   6. a stored body that does not parse as a policy, bytes no build of this
\*      code wrote, is overwritten: the start refuses it and writes nothing
\*      (INV_UnparsedBodyKept).
\* Each invariant reads `start`, how the store began, not the status it has
\* now: a bug that clears the status must not turn a configured store into
\* one the never-configured branch accepts.
\*
\* The Rust code this models, as of the commit this model ships with:
\*   crates/engine/acp/src/nac/node_acp/mod.rs NodeACP::load,
\*     NodeACP::upgrade_policy;
\*   crates/database/db/src/nac/mod.rs NacManager::initialize (through
\*     NacManager::in_write, so a commit conflict runs the whole start again);
\*   crates/engine/acp/src/zanzibar/store/transaction.rs
\*     TransactionZanzibarStore::replace_policy (the store `initialize` writes
\*     through): read and write in one transaction, false when the key is
\*     absent or the body equal, an error when the stored body does not
\*     parse as a policy;
\*   crates/engine/acp/src/zanzibar/store/persistent.rs
\*     PersistentZanzibarStore::replace_policy and ::get_policy (a body kept
\*     apart from the `/rel/` relationship keys).
\*
\* The bug each RED configuration plants (the `Mode` constant):
\*   "BugDropGrants"  the rewrite clears the object's relationships as well;
\*   "BugTornWrite"   the rewrite clears the body, then writes the new one in a
\*                    second step, so a check in between sees no policy;
\*   "BugResetStatus" the rewrite stamps the status and owner again from the
\*                    start's arguments, so a temporarily disabled NAC or a
\*                    different owner named at startup takes;
\*   "BugRewriteAgain" the rewrite writes even when the body is already
\*                    current, so a second start writes again;
\*   "BugBlindCommit" the commit does not check the body key its transaction
\*                    read, so a start that read the old body still writes
\*                    after a rival start has written the current one;
\*   "BugClearStatus" the rewrite clears the status and the owner, so a
\*                    configured store looks never configured;
\*   "BugWriteAbsent" the upgrade writes the current body over a key it read
\*                    as absent, so a never-configured store gains a policy;
\*   "BugOverwriteUnparsed" the upgrade writes the current body over a stored
\*                    body that does not parse as a policy instead of
\*                    refusing it.
EXTENDS Naturals, TLC                       \* numbers and TLC's model checking

CONSTANTS                                    \* the knobs each config sets
  Held,         \* the relationships a configured store holds before the upgrade
  Owner0,       \* the owner recorded before the upgrade
  OwnerAtStart, \* a different DID a restart names; the upgrade must ignore it
  Status0,      \* the stored status of a configured node; the upgrade keeps it
  Mode          \* "Correct", or the bug a RED configuration plants

Modes == {"Correct", "BugDropGrants", "BugTornWrite", "BugResetStatus",
          "BugRewriteAgain", "BugBlindCommit", "BugClearStatus",
          "BugWriteAbsent", "BugOverwriteUnparsed"}  \* every mode the model runs
Statuses == {"NotConfigured", "Enabled", "DisabledTemporarily"}  \* every status a store starts in
Bodies == {"old", "current", "absent", "unparsed"}  \* "absent" is a key no write ever put there, or a torn clear; "unparsed" is bytes that are not a policy
Holdable == {"owner", "patch-collection", "create-collection"}  \* the relations a tuple can name

ASSUME Mode \in Modes                        \* a known bug, or none
ASSUME Held \subseteq Holdable               \* relationships name known relations
ASSUME "owner" \in Held                      \* a configured NAC has its owner
ASSUME Status0 \in {"Enabled", "DisabledTemporarily"}  \* a configured node is enabled or disabled
ASSUME OwnerAtStart # Owner0                 \* a restart names another owner

VARIABLES
  body,       \* the stored policy body: the old one, the current one, or none
  grants,     \* the relationship tuples, as the relation names they grant
  status,     \* the stored NAC status
  owner,      \* the stored owner DID, or "none"
  seen,       \* the body the open upgrade transaction read
  phase,      \* "idle", "upgrading" while a transaction is open, "torn" mid-clear
  writes,     \* how many body writes ran on this store, every start's (bounded)
  checked,    \* the body the most recent permission check read
  start       \* how the store began, "configured", "never" or "unparsed"; no step changes it

vars == <<body, grants, status, owner, seen, phase, writes, checked, start>>  \* the whole state

TypeOK ==
  /\ body \in Bodies                         \* a known body
  /\ grants \subseteq Holdable               \* only known relations
  /\ status \in Statuses                     \* a known status
  /\ owner \in {"none", Owner0, OwnerAtStart}  \* no owner, or one of the two
  /\ seen \in Bodies \cup {"none"}           \* the read body, or nothing read yet
  /\ phase \in {"idle", "upgrading", "torn"} \* between transactions, inside one, or mid-clear
  /\ writes \in 0..2                         \* the write bound
  /\ checked \in Bodies                      \* a body a check could read
  /\ start \in {"configured", "never", "unparsed"}  \* one of the three starting stores

\* A store an older node configured: the old body, its tuples, its status, its
\* owner.
Configured ==
  /\ body = "old"                            \* the older build's body
  /\ grants = Held                           \* with its relationships
  /\ status = Status0                        \* NAC's status, as the store recorded
  /\ owner = Owner0                          \* and its owner

\* A store NAC was never set up on: no body, no tuples, no owner, no status.
NeverConfigured ==
  /\ body = "absent"                         \* no stored body
  /\ grants = {}                             \* no relationship tuples
  /\ status = "NotConfigured"                \* NAC off, never set up
  /\ owner = "none"                          \* no owner

\* A configured store whose body key holds bytes that do not parse as a
\* policy: its tuples, status and owner are as a configured store's.
Unparsed ==
  /\ body = "unparsed"                       \* bytes no build of this code wrote
  /\ grants = Held                           \* with its relationships
  /\ status = Status0                        \* NAC's status, as the store recorded
  /\ owner = Owner0                          \* and its owner

Init ==
  /\ \/ Configured /\ start = "configured"   \* an existing node upgrades
     \/ NeverConfigured /\ start = "never"   \* a fresh node writes nothing
     \/ Unparsed /\ start = "unparsed"       \* a store holding a body that is not a policy
  /\ seen = "none"                           \* no transaction has read yet
  /\ phase = "idle"                          \* no upgrade is running
  /\ writes = 0                              \* nothing written yet
  /\ checked = body                          \* the last check saw this body

\* The startup upgrade's read, in the transaction that will write: it records
\* the body it read. Reading changes nothing on the store.
BeginUpgrade ==
  /\ phase = "idle"                          \* only when no transaction is open
  /\ seen' = body                            \* the transaction read the body
  /\ phase' = "upgrading"                    \* the transaction is open
  /\ UNCHANGED <<body, grants, status, owner, writes, checked>>  \* a read stores nothing

\* The commit of a transaction that read an old body: it decides on what it
\* read, not on the store as it stands at commit, and the commit succeeds only
\* if the body key it read is unchanged (the store's conflict check). The
\* relationships, the status and the owner are untouched by the real code;
\* each RED bug changes exactly one of those, or skips the conflict check.
\* RED BugClearStatus clears both the status and the owner.
CommitRewrite ==
  /\ phase = "upgrading"                     \* a transaction is open
  /\ seen = "old"                            \* it read an older body, so it writes
  /\ (Mode = "BugBlindCommit" \/ body = seen)  \* nothing changed the body since the read; RED: not checked
  /\ writes < 2                              \* keep the model bounded
  /\ phase' = "idle"                         \* the transaction commits
  /\ writes' = writes + 1                    \* one body write ran
  /\ body' = "current"                       \* the write of the body key
  /\ grants' = IF Mode = "BugDropGrants"     \* RED: the rewrite wipes the tuples
                 THEN {}
                 ELSE grants                 \* the real code: relationships untouched
  /\ status' = CASE Mode = "BugResetStatus" -> "Enabled"  \* RED: the start's arguments win
                 [] Mode = "BugClearStatus" -> "NotConfigured"  \* RED: the status is cleared
                 [] OTHER -> status          \* the real code: the stored status stays
  /\ owner' = CASE Mode = "BugResetStatus" -> OwnerAtStart  \* RED: the restart's owner wins
                [] Mode = "BugClearStatus" -> "none"  \* RED: the owner is cleared
                [] OTHER -> owner            \* the real code: the stored owner stays
  /\ UNCHANGED <<seen, checked>>             \* the read is consumed; a check does not run

\* Nothing older to rewrite: the transaction read a current body, none, or one
\* that does not parse, and commits having written nothing (on an unparsed
\* body the real `replace_policy` returns an error, so the start fails having
\* written nothing). No step writes over a body read as current, absent or
\* unparsed, so this commit has no conflict to lose. RED BugRewriteAgain
\* writes a body that is already current, twice on one store if started twice,
\* which INV_Idempotent catches. RED BugWriteAbsent writes the current body over
\* a key it read as absent, which INV_NeverConfiguredStoresNothing catches; the
\* real `replace_policy` writes nothing when the key is absent. RED
\* BugOverwriteUnparsed writes over a body that does not parse, which
\* INV_UnparsedBodyKept catches.
RewritesCurrent == Mode = "BugRewriteAgain" /\ seen = "current"  \* RED: rewrite a current body
WritesAbsent == Mode = "BugWriteAbsent" /\ seen = "absent"  \* RED: write over an absent key
OverwritesUnparsed == Mode = "BugOverwriteUnparsed" /\ seen = "unparsed"  \* RED: write over bytes that are not a policy
WritesAnyway == RewritesCurrent \/ WritesAbsent \/ OverwritesUnparsed  \* a RED write the real code never makes

CommitNoWrite ==
  /\ phase = "upgrading"                     \* a transaction is open
  /\ seen # "old"                            \* it read nothing older to rewrite
  /\ ~WritesAnyway \/ writes < 2             \* bound the RED writes in the model
  /\ phase' = "idle"                         \* the transaction commits
  /\ body' = IF WritesAnyway THEN "current" ELSE body  \* RED writes, the real code does not
  /\ writes' = IF WritesAnyway THEN writes + 1 ELSE writes  \* count the write, if any
  /\ UNCHANGED <<grants, status, owner, seen, checked>>  \* nothing else moves

\* Another write committed its body between this transaction's read and its
\* commit: the commit conflicts, the transaction is dropped, and the retrying
\* start runs again from the top on what the winner left.
Conflict ==
  /\ phase = "upgrading"                     \* a transaction is open
  /\ body # seen                             \* the body moved under the read
  /\ phase' = "idle"                         \* the transaction is dropped
  /\ UNCHANGED <<body, grants, status, owner, seen, writes, checked>>  \* it wrote nothing

\* A second start's upgrade commits its rewrite while this transaction is open.
\* It is the concurrent write the retry path exists for. Its write is a body
\* write on this store too, so `writes` counts it: the transaction that lost
\* its commit (Conflict) writes nothing, and one that commits without checking
\* (RED BugBlindCommit) writes the body a second time.
RivalRewrite ==
  /\ phase = "upgrading"                     \* a transaction is open
  /\ body = "old"                            \* it has an older body to rewrite
  /\ body' = "current"                       \* its committed write
  /\ writes' = writes + 1                    \* the rival's one body write
  /\ UNCHANGED <<grants, status, owner, phase, seen, checked>>  \* nothing else moves

\* RED BugTornWrite: the rewrite clears the body in one step and would write
\* the new one in a second. The real code does neither: the read and the write
\* are one transaction. This step leaves the store with no body.
Tear ==
  /\ phase = "upgrading"                     \* a transaction is open
  /\ Mode = "BugTornWrite"                   \* only the bug reaches here
  /\ body = "old"                            \* only an old body is cleared
  /\ body = seen                             \* the clear belongs to the open transaction
  /\ phase' = "torn"                         \* the bug's first step done, second pending
  /\ body' = "absent"                        \* the body is gone for a moment
  /\ UNCHANGED <<grants, status, owner, seen, writes, checked>>  \* nothing else moves

\* RED BugTornWrite's second step: the torn clear finishes by writing the new
\* body, so the store does end on the current body. What the bug loses is the
\* body a check seen between the two steps reads, not the final body.
FinishTorn ==
  /\ phase = "torn"                          \* the bug's clear is waiting on its write
  /\ writes < 2                              \* keep the model bounded
  /\ phase' = "idle"                         \* the second step commits
  /\ body' = "current"                       \* the new body lands
  /\ writes' = writes + 1                    \* one more body write ran
  /\ UNCHANGED <<grants, status, owner, seen, checked>>  \* nothing else moves

\* A permission check beside the upgrade. It reads the body as it stands; a
\* configured store whose body is missing is the bug. The check reads no
\* tuple, so it changes none.
Check ==
  /\ checked' = body                         \* what the check read
  /\ UNCHANGED <<body, grants, status, owner, seen, phase, writes>>  \* a check moves nothing

\* A grant lands beside the upgrade (the owner grants `create-collection`, say).
\* It needs a stored body to write against and adds one tuple; nothing else
\* moves. A store holding every relation already has nothing to add.
Grant ==
  /\ body # "absent"                         \* a grant needs a policy to name
  /\ \E relation \in Holdable \ grants:      \* any relation the store does not hold
       grants' = grants \cup {relation}      \* one tuple lands
  /\ UNCHANGED <<body, status, owner, seen, phase, writes, checked>>  \* nothing else moves

\* No step changes how the store began.
Next ==
  /\ \/ BeginUpgrade                         \* read the body
     \/ CommitRewrite                        \* rewrite an old body
     \/ CommitNoWrite                        \* a transaction that writes nothing
     \/ Conflict                             \* a lost commit, run again
     \/ RivalRewrite                         \* a concurrent start writes first
     \/ Tear                                 \* RED: clear the body first
     \/ FinishTorn                           \* RED: the clear's second step
     \/ Check                                \* a check beside the upgrade
     \/ Grant                                \* a grant beside the upgrade
  /\ UNCHANGED start                         \* the starting store is fixed

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)  \* the runs the model checks

\* --------------------------------------------------------------------------
\* INVARIANTS

\* Every relationship that was there before an upgrade is there after it. The
\* statement is about the state, not the mode: it fails in the first state
\* where a tuple the store held is gone, whichever bug got it there.
INV_GrantsSurvive ==
  start # "never" => Held \subseteq grants   \* every old tuple still there

\* A configured store always has a policy body, and a check never read a
\* missing one: the rewrite is one transaction, never a clear-then-write.
INV_BodyAlwaysPresent ==
  start = "configured" =>
    /\ body # "absent"                       \* the body is there
    /\ checked # "absent"                    \* and no check ever saw it missing

\* The upgrade changes neither NAC's status nor its owner: a temporarily
\* disabled NAC stays disabled, the first owner stays the owner, and a node
\* never configured stays not configured with no owner. Which pair is right
\* is decided by how the store began, so a configured store whose status and
\* owner were cleared fails here.
INV_StatusAndOwnerKept ==
  IF start = "never"
  THEN /\ status = "NotConfigured"           \* never configured stays so
       /\ owner = "none"                     \* with no owner
  ELSE /\ status = Status0                   \* configured: the status as stored
       /\ owner = Owner0                     \* and the owner as stored

\* One store takes at most one policy-body write per upgrade, whichever start
\* makes it: a body already current is never rewritten, so a second start
\* leaves the store as it found it, and when two starts race the rival's write
\* is the one write and the start that lost its commit writes nothing.
INV_Idempotent == writes <= 1

\* A store NAC was never configured on stores no policy: the upgrade writes no
\* body over the absent key, so no grant can land against one either.
INV_NeverConfiguredStoresNothing ==
  start = "never" =>
    /\ body = "absent"                       \* no body was written
    /\ grants = {}                           \* no tuple landed
    /\ writes = 0                            \* no body write ran

\* A stored body that does not parse as a policy is refused, never
\* overwritten: the start writes no body over it.
INV_UnparsedBodyKept ==
  start = "unparsed" =>
    /\ body = "unparsed"                     \* the stored bytes are kept
    /\ writes = 0                            \* no body write ran

====
