---- MODULE ViewStagedOwner ----
\* THE STORY. A node holds a view version it cannot complete yet, because
\* another node, the sender, pushed it directly or broadcast it. The two are
\* different promises. A direct push was answered "taken", so the sender never
\* sends it again: the node must keep it while the sender may still have it,
\* also while the sender is away. A broadcast was never answered, so nothing
\* is owed: the node drops it once no peer it is connected to has it.
\*
\* WHO ACTS. The sender, which pushes, broadcasts, moves on to a newer version
\* (it no longer has this one), goes away and comes back; and the receiver,
\* which writes the marker and asks its peers in rounds.
\*
\* WHAT MUST NEVER HAPPEN. A version that was pushed directly is dropped though
\* the sender never said it no longer has it (INV_OwedKept).
\*
\* WHAT MUST HAPPEN. A version that was only broadcast does not stay for good
\* once the sender no longer has it or is away for good (PROP_BroadcastEnds).
\*
\* ONE SENDER. The marker names one sender, the latest that pushed the version
\* directly, so that it does not grow with the peers that push it. This model
\* therefore has one. If the latest stops serving the version while an earlier
\* one is away, the version is dropped though the earlier one may have it.
\* That is accepted: the latest then usually serves a newer version, which is
\* taken instead, and a pull brings what is still missing.
\*
\* THE CODE. crates/database/views/src/sync/staging.rs: stage_version is Direct
\* and Broadcast, StagedMarker::direct is the marker's word.
\* crates/surfaces/p2p-adapter/src/view_push/intake.rs: PushIntake::peers says
\* who is asked, PushIntake::round and PushIntake::fetch_step are Round.
\* Fetching and admitting the version is ViewPush's; here it never completes.

\* Integers for the counts.
EXTENDS Integers

\* MaxSend: how many times the version is pushed or broadcast at most.
CONSTANTS MaxSend
\* The bug switches. GREEN sets every one to TRUE; each RED sets one to FALSE.
\* KeepDirect: a broadcast leaves the marker of a direct push as it is.
CONSTANTS KeepDirect
\* AskAbsent: a direct push's sender that is away counts as "maybe has it".
CONSTANTS AskAbsent
\* LetGo: a broadcast's sender that is away is not waited for.
CONSTANTS LetGo

\* The constants hold sensible values.
ASSUME MaxSend \in Nat \ {0} /\ {KeepDirect, AskAbsent, LetGo} \subseteq BOOLEAN

VARIABLES
  mark,   \* the marker: "none", "direct" or "broadcast"
  owed,   \* ghost: a direct push was taken and its sender has not let it go
  has,    \* the sender still has the version
  up,     \* the sender is connected
  sent,   \* how often it was sent
  broken  \* ghost: an owed version was dropped

\* Every variable.
vars == <<mark, owed, has, up, sent, broken>>

\* Every variable holds a value of its kind.
TypeOK ==
  /\ mark \in {"none", "direct", "broadcast"}          \* the marker's words
  /\ {owed, has, up, broken} \subseteq BOOLEAN         \* yes or no
  /\ sent \in 0..MaxSend                               \* a count

\* At the start nothing was sent, and the sender is here with the version.
Init ==
  /\ mark = "none" /\ owed = FALSE /\ broken = FALSE   \* nothing staged or owed
  /\ has = TRUE /\ up = TRUE /\ sent = 0               \* the sender is ready

\* The sender pushes the version directly, and is told it was taken.
Direct ==
  /\ has /\ up /\ sent < MaxSend /\ sent' = sent + 1   \* it can send
  /\ mark' = "direct" /\ owed' = TRUE                  \* the marker says so
  /\ UNCHANGED <<has, up, broken>>                     \* nothing else

\* The sender broadcasts it. A marker that says "direct" stays (RED
\* KeepDirect: it is overwritten).
Broadcast ==
  /\ has /\ up /\ sent < MaxSend /\ sent' = sent + 1   \* it can send
  /\ mark' = IF mark = "direct" /\ KeepDirect THEN "direct" ELSE "broadcast" \* the marker
  /\ UNCHANGED <<owed, has, up, broken>>               \* nothing else

\* The sender moves on to a newer version of the group.
MoveOn == has /\ has' = FALSE /\ UNCHANGED <<mark, owed, up, sent, broken>>

\* The sender goes away, or comes back.
Leave == up /\ up' = FALSE /\ UNCHANGED <<mark, owed, has, sent, broken>>
Return == ~up /\ up' = TRUE /\ UNCHANGED <<mark, owed, has, sent, broken>>

\* Whether the round waits for the sender though it is away: only for a direct
\* push (RED AskAbsent: not even then; RED LetGo: for a broadcast as well).
Waits == ~up /\ ((mark = "direct" /\ AskAbsent) \/ (mark = "broadcast" /\ ~LetGo))

\* A round of asking ends with nobody having the version: it is dropped. No
\* step at all while the sender has it and is here, or is waited for.
Round ==
  /\ mark # "none" /\ ~(up /\ has) /\ ~Waits           \* nobody asked has it
  /\ mark' = "none" /\ owed' = FALSE                   \* dropped
  /\ broken' = (broken \/ (owed /\ ~up))               \* its sender never answered
  /\ UNCHANGED <<has, up, sent>>                       \* nothing else

\* Every step the system can take.
Next == Direct \/ Broadcast \/ MoveOn \/ Leave \/ Return \/ Round

\* The receiver keeps asking.
Spec == Init /\ [][Next]_vars /\ WF_vars(Round)

\* A version a sender was told is taken is dropped only on that sender's word.
INV_OwedKept == ~broken

\* If the sender no longer has a version that was only broadcast, or is away
\* for good, the version goes, unless it is pushed directly meanwhile.
PROP_BroadcastEnds ==
  (<>[](~up \/ ~has)) => ((mark = "broadcast") ~> (mark # "broadcast"))
====
