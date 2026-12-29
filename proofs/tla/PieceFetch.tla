---------------------------- MODULE PieceFetch ----------------------------
\* The story, in plain words.
\*
\* Who acts: one client that reads large values, two peers that serve a value's
\* pieces, and a network between them. Each large value is a list of two pieces,
\* and two documents (0 and 1) hold the same value, so the same two pieces.
\* Each piece's good bytes have a hash; a bad answer is bytes whose hash does
\* not match. A client keeps an OWNERSHIP record per <<document, piece>>: the
\* piece came with that document. Bytes held for document 1 are not document
\* 0's, however equal they are, and a piece missing for one document is
\* fetched for that document only.
\*
\* What can happen: the client starts with the pieces of document 1 (from an
\* earlier write) and nothing of document 0. Two reads of document 0 (reads 0
\* and 1) each start whenever they like, and either may be cancelled by its
\* caller. For each piece missing for document 0, a read starts a
\* fetch, which waits for a free slot; at most SLOTS fetches run at once on the
\* node, and a read sends no new fetch while it holds READSLOTS of them; two
\* reads missing the same <<document, piece>> share one fetch, which belongs to
\* the read that started it. When a read ends, a fetch of its own that the
\* other running read still needs passes to that read, and its other fetches
\* are dropped. Only when it gets
\* its slot does a fetch pick its peer, one that has not already failed for it:
\* a peer can be caught sending bad bytes while the fetch waits. Peer 0 is honest and owns both pieces of
\* both documents, peer 1 owns <<0,1>>, <<1,0>> and <<1,1>> but never <<0,0>>,
\* and may send bad bytes. A peer answers a request naming a document, a piece
\* and the asking peer: it checks the asking peer may read that document now
\* and that it holds an ownership record for <<document, piece>>, and then it
\* sends the bytes; otherwise it refuses with no bytes. Access to a document
\* may be revoked once, at any time, and the client may crash once, dropping
\* every fetch and read in progress while keeping stored pieces and ownership
\* records (after a crash the caller re-issues its reads, which find what was
\* kept). What it knew about its peers was in memory, so a crash forgets it. A connection may drop or a peer may never answer, so every fetch has
\* a deadline; a refusal or a timeout marks that peer as failed for that
\* <<document, piece>> and moves the fetch to another peer. A link that is seen
\* to have ended says less: the peer may have restarted and be back. So that
\* peer is asked for the piece once more, after every other peer that may be
\* asked, and only a second lost link marks it as failed.
\* That mark lasts as long as some read still wants the document: a peer that
\* was busy once may be asked again by a later read.
\* A good answer stores the bytes and the ownership record in one commit. Bad
\* bytes are thrown away and that peer is asked for no piece of any document
\* again. When no peer is left to ask for a missing piece, the read ends as
\* unavailable.
\*
\* What must never happen: bytes are never sent for a document the asking peer
\* could not read at that moment (ServedOnlyToReaders); bytes are never sent
\* for a <<document, piece>> the server had no ownership record for
\* (ServedOnlyOwned); the client stores no bad bytes (StoredIsVerified); an
\* ownership record never names a piece the client does not hold
\* (OwnedIsStored); a read that answered had every piece owned for ITS document
\* (ReadIsWhole); no more than SLOTS fetches run at once (SlotsBounded); a read
\* that holds READSLOTS running fetches never sends one more
\* (ReadSlotsBounded); no fetch outlives the reads that need it, or it would
\* hold a slot for nobody (FetchIsWanted); a peer's failure is not held
\* against it once nobody reads the document (FailuresAreCurrent); one lost link
\* never makes a peer count as failed (OneLossIsForgiven), and a peer whose link
\* was lost is not asked again while another may be (LostAskedLast); there
\* is never more than one fetch for a <<document, piece>> (OneFetchPerPiece);
\* a peer that sent bad bytes is never asked for any piece again until the
\* client restarts (LiarNotAskedAgain); every read that starts also ends:
\* answered, failed as unavailable or cancelled (EveryReadEnds).
\*
\* What this model trusts. A piece is a token (piece number plus good or bad
\* bytes) rather than a value, because every property is about which pieces are
\* sent, verified, stored and owned. The server's ownership records do not
\* change here (only the client's do). The two reads both read document 0:
\* that is what lets two reads miss the same <<document, piece>> and share a
\* fetch, which one read per document could not show. The deadline is not a
\* clock: while a request waits, the deadline step is enabled, and weak
\* fairness makes it happen. Nothing promises that a peer ever answers, so the
\* client's own steps alone must end every read.
EXTENDS Naturals, FiniteSets, TLC

\* The guards. Each RED configuration turns one off.
CONSTANTS
  CheckAccess,    \* the server checks the asking peer may read that document now
  CheckOwnership, \* the server checks its ownership record for <<document, piece>>
  VerifyBytes,    \* the client checks an answer against the piece's hash
  OneCommit,      \* good bytes and the ownership record land in one commit
  OwnDocOnly,     \* a read counts pieces owned for its own document only
  RespectSlots,   \* at most SLOTS fetches run at once
  RespectReadSlots, \* a read holding READSLOTS running fetches sends no more
  ReleaseAtEnd,   \* a read that ends hands over or drops the fetches it holds
  RememberFailures, \* a refusal or a timeout is held against the peer
  ForgetAtEnd,    \* failures are forgotten when nobody reads the document
  ForgiveOneLoss, \* the first lost link is not held against the peer
  CountLosses,    \* the second lost link is a failure
  LostGoLast,     \* a peer whose link was lost is asked after every other
  ShareFetch,     \* two reads missing the same <<document, piece>> share one fetch
  AskLiarOnce,    \* a peer that sent bad bytes is never asked for a piece again
  EnforceDeadline \* a waiting fetch times out and moves to another peer

\* What the world may do. Every safety configuration allows all of it; the check
\* that every read ends takes it in two parts, or it would run for minutes.
CONSTANTS
  LinksBreak, \* a link may be seen to have ended before an answer
  Upheavals   \* the client may crash and lose the right to a document

\* The two limits: fetches running at once on the node, and for one read.
CONSTANTS SLOTS, READSLOTS

\* Two documents and two pieces shared by both; the pieces are numbered 0 and 1.
DOCS == {0, 1}
PIECES == {0, 1}
\* The two peers: peer 0 is honest, peer 1 (the liar) may send bad bytes.
PEERS == {0, 1}
Liar == 1
\* What a fetch names as its peer while it still waits for a slot.
Nobody == 2
\* The reads: read 0 and read 1, so two reads miss the same pieces at once.
Reads == {0, 1}
\* Both reads read document 0's value (see the story).
DocOf == [r \in Reads |-> 0]
\* The other document, document 1: the one holding the same pieces already.
Other(doc) == 1 - doc

VARIABLES
  access,        \* the documents the client may read at the server now: a subset of DOCS
  revoked,       \* whether the one revocation has happened
  serverOwned,   \* the server's ownership records: triples <<peer, doc, piece>>
  owned,         \* the client's ownership records: pairs <<doc, piece>>
  stored,        \* the good bytes the client holds: pairs <<doc, piece>>
  pendingBytes,  \* pieces whose ownership record was committed and bytes not yet
  badStored,     \* pieces whose bad bytes the client stored
  failedPeers,   \* triples <<peer, doc, piece>> a peer refused, timed out or dropped
  lostPeers,     \* triples <<peer, doc, piece>> whose link ended once before an answer
  badPeers,      \* the peers that sent bad bytes since the client started
  fetches,       \* the fetches: records [doc, p, r, q, phase]
  rstat,         \* each read's state: "idle", "running", "answered", "failed" or "cancelled"
  crashed,       \* whether the one client crash has happened
  sentUnreadable,\* whether the server ever sent bytes for a document not readable then
  sentUnowned,   \* whether the server ever sent bytes for a <<doc, piece>> it did not own
  askedLiar,     \* whether a request ever went to a peer already in badPeers
  overReadSlots, \* whether a read holding READSLOTS running fetches ever sent one more
  failedByOneLoss, \* whether a first lost link ever marked a peer as failed
  askedLostEarly \* whether a lost peer was ever asked while another could be

vars == <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, failedPeers, lostPeers, badPeers, fetches, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, failedByOneLoss, askedLostEarly>>

\* The variables only a lost link and the choice of a peer change.
losses == <<lostPeers, failedByOneLoss, askedLostEarly>>

\* The phases a fetch passes through: "new" (waiting for a slot), "pending"
\* (request sent, waiting for an answer) or "stalled" (connection dropped, only
\* the deadline can end it).
Phases == {"new", "pending", "stalled"}

\* A piece missing for document doc: the client has no ownership record for it.
Missing(doc, p) == <<doc, p>> \notin owned

\* The fetches running for <<doc, p>>.
FetchFor(doc, p) == {f \in fetches : /\ f.doc = doc /\ f.p = p}
\* <<doc, p>> has no fetch at all: what sharing checks before starting one.
NoFetchFor(doc, p) == FetchFor(doc, p) = {}
\* Read r has no fetch for <<doc, p>>: what the unshared bug checks instead.
NoFetchForRead(r, doc, p) == \A f \in fetches : ~((f.doc = doc) /\ (f.p = p) /\ (f.r = r))

\* How many fetches run at once: the ones already sent or waiting on a deadline;
\* a fetch still queued locally for a slot is not yet running.
Running == Cardinality({f \in fetches : f.phase /= "new"})
\* How many of them read r holds.
RunningOf(r) == Cardinality({f \in fetches : f.phase /= "new" /\ f.r = r})

\* The running reads of document doc other than read r.
OtherReaders(r, doc) == {o \in Reads \ {r} : rstat[o] = "running" /\ DocOf[o] = doc}

\* The fetches left when read r ends: its own pass to another running read of
\* the same document, or are dropped when there is none. With the guard off
\* they stay with the ended read.
AfterEnd(r) ==
  IF ReleaseAtEnd
  THEN {f \in fetches : f.r /= r}
       \cup {[f EXCEPT !.r = CHOOSE o \in OtherReaders(r, f.doc) : TRUE] :
               f \in {g \in fetches : g.r = r /\ OtherReaders(r, g.doc) /= {}}}
  ELSE fetches

\* The failures still held when read r ends: those of its document go when no
\* other running read wants that document.
FailuresAfterEnd(r) ==
  IF ForgetAtEnd /\ OtherReaders(r, DocOf[r]) = {}
  THEN {t \in failedPeers : t[2] /= DocOf[r]}
  ELSE failedPeers
\* The lost links still remembered when read r ends: they go with the failures.
LostAfterEnd(r) ==
  IF OtherReaders(r, DocOf[r]) = {}
  THEN {t \in lostPeers : t[2] /= DocOf[r]}
  ELSE lostPeers
\* The failures held after peer q failed for <<doc, p>>.
WithFailure(q, doc, p) ==
  IF RememberFailures THEN failedPeers \cup {<<q, doc, p>>} ELSE failedPeers

\* A peer may be asked for <<doc, p>> when it has not failed for it, and (when
\* the guard is on) has never sent bad bytes.
AllowedPeer(q, doc, p) ==
  /\ <<q, doc, p>> \notin failedPeers
  /\ (AskLiarOnce => q \notin badPeers)

\* Peer q may be asked for <<doc, p>> now: one whose link was lost waits until
\* no other peer may be asked.
Turn(q, doc, p) ==
  \/ <<q, doc, p>> \notin lostPeers
  \/ \A o \in PEERS : AllowedPeer(o, doc, p) => <<o, doc, p>> \in lostPeers

\* The server may read document doc for the asking peer: only checked when the
\* guard is on.
MayRead(doc) == (~CheckAccess) \/ (doc \in access)
\* The server holds an ownership record for <<q, doc, p>>: only checked when
\* the guard is on.
ServerOwns(q, doc, p) == (~CheckOwnership) \/ (<<q, doc, p>> \in serverOwned)

\* Every piece of document doc is owned: when the guard is on, pieces of doc
\* only; when it is off, a piece owned for the other document is counted too.
OwnedWhole(doc) ==
  IF OwnDocOnly
  THEN \A p \in PIECES : <<doc, p>> \in owned
  ELSE \A p \in PIECES : (<<doc, p>> \in owned) \/ (<<Other(doc), p>> \in owned)

\* The client starts with both pieces of document 1 (from an earlier write),
\* may read both documents, has no fetch, no read has started, nothing has
\* crashed or been revoked, and the liar owns all triples but <<1, 0, 0>>.
Init ==
  /\ access = DOCS
  /\ revoked = FALSE
  /\ serverOwned = {<<0, 0, 0>>, <<0, 0, 1>>, <<0, 1, 0>>, <<0, 1, 1>>,
                    <<1, 0, 1>>, <<1, 1, 0>>, <<1, 1, 1>>}
  /\ owned = {<<1, 0>>, <<1, 1>>}
  /\ stored = {<<1, 0>>, <<1, 1>>}
  /\ pendingBytes = {}
  /\ badStored = {}
  /\ failedPeers = {}
  /\ lostPeers = {}
  /\ failedByOneLoss = FALSE
  /\ askedLostEarly = FALSE
  /\ badPeers = {}
  /\ fetches = {}
  /\ rstat = [r \in Reads |-> "idle"]
  /\ crashed = FALSE
  /\ sentUnreadable = FALSE
  /\ sentUnowned = FALSE
  /\ askedLiar = FALSE
  /\ overReadSlots = FALSE

\* A caller starts a read.
StartRead ==
  \E r \in Reads :
    /\ rstat[r] = "idle"
    /\ rstat' = [rstat EXCEPT ![r] = "running"]
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, failedPeers, badPeers, fetches, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, losses>>

\* The caller of a running read gives up: it went away or its own time ran out.
CancelRead ==
  \E r \in Reads :
    /\ rstat[r] = "running"
    /\ rstat' = [rstat EXCEPT ![r] = "cancelled"]
    /\ fetches' = AfterEnd(r)
    /\ failedPeers' = FailuresAfterEnd(r)
    /\ lostPeers' = LostAfterEnd(r)
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, badPeers, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, failedByOneLoss, askedLostEarly>>

\* The client starts a fetch for a missing piece of a running read while some
\* peer may still be asked: one fetch per <<document, piece>> when sharing is
\* on, one per read when it is off. It names no peer yet.
StartFetch ==
  \E r \in Reads, p \in PIECES :
    /\ rstat[r] = "running"
    /\ Missing(DocOf[r], p)
    /\ \E q \in PEERS : AllowedPeer(q, DocOf[r], p)
    /\ (ShareFetch => NoFetchFor(DocOf[r], p))
    /\ ((~ShareFetch) => NoFetchForRead(r, DocOf[r], p))
    /\ fetches' = fetches \cup {[doc |-> DocOf[r], p |-> p, r |-> r, q |-> Nobody, phase |-> "new"]}
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, failedPeers, badPeers, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, losses>>

\* A waiting fetch gets a slot, picks a peer that may be asked now, and sends
\* it the request. When the slot guards are on, it waits until the node has a
\* free slot and the read it belongs to holds fewer than READSLOTS.
SendFetch ==
  \E f \in fetches, q \in PEERS :
    /\ f.phase = "new"
    /\ AllowedPeer(q, f.doc, f.p)
    /\ (LostGoLast => Turn(q, f.doc, f.p))
    /\ (RespectSlots => Running < SLOTS)
    /\ (RespectReadSlots => RunningOf(f.r) < READSLOTS)
    /\ fetches' = (fetches \ {f}) \cup {[f EXCEPT !.phase = "pending", !.q = q]}
    /\ askedLostEarly' = (askedLostEarly \/ ~Turn(q, f.doc, f.p))
    /\ askedLiar' = (askedLiar \/ (q \in badPeers))
    /\ overReadSlots' = (overReadSlots \/ (RunningOf(f.r) >= READSLOTS))
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, failedPeers, badPeers, rstat, crashed, sentUnreadable, sentUnowned, lostPeers, failedByOneLoss>>

\* A waiting fetch ends when no peer is left that it may ask.
DropFetch ==
  \E f \in fetches :
    /\ f.phase = "new"
    /\ \A q \in PEERS : ~AllowedPeer(q, f.doc, f.p)
    /\ fetches' = fetches \ {f}
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, failedPeers, badPeers, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, losses>>

\* The connection drops for a pending request: no answer can come; only the
\* deadline can end the fetch.
Stall ==
  \E f \in fetches :
    /\ f.phase = "pending"
    /\ fetches' = (fetches \ {f}) \cup {[f EXCEPT !.phase = "stalled"]}
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, failedPeers, badPeers, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, losses>>

\* The deadline fires: the fetch ends, its peer is marked failed for that
\* <<document, piece>>, and a later StartFetch picks another peer. Only
\* possible when the deadline guard is on.
TimeOut ==
  /\ EnforceDeadline
  /\ \E f \in fetches :
       /\ f.phase \in {"pending", "stalled"}
       /\ fetches' = fetches \ {f}
       /\ failedPeers' = WithFailure(f.q, f.doc, f.p)
       /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, badPeers, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, losses>>

\* The link of a request is seen to have ended before the answer: the peer died,
\* restarted or went away. A request that moves to a newer link of the same peer
\* is no loss: it stays the one pending request under the one deadline
\* (crates/surfaces/p2p-adapter/src/pieces/client/link.rs PincLink::ask).
\* The first time that is only remembered, the second time the peer is marked
\* failed for that <<document, piece>>.
LinkLost ==
  /\ LinksBreak
  /\ \E f \in fetches :
       LET t == <<f.q, f.doc, f.p>>
           again == t \in lostPeers
           fails == IF again THEN CountLosses ELSE ~ForgiveOneLoss
       IN
       /\ f.phase \in {"pending", "stalled"}
       /\ fetches' = fetches \ {f}
       /\ lostPeers' = lostPeers \cup {t}
       /\ failedPeers' = IF fails THEN WithFailure(f.q, f.doc, f.p) ELSE failedPeers
       /\ failedByOneLoss' = (failedByOneLoss \/ (fails /\ ~again))
       /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, badPeers, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, askedLostEarly>>

\* The server refuses a pending request: the asking peer may not read the
\* document now or the server has no ownership record for it. No bytes are sent
\* and the peer is marked failed for that <<document, piece>>.
AnswerRefuse ==
  \E f \in fetches :
    /\ f.phase = "pending"
    /\ ~(MayRead(f.doc) /\ ServerOwns(f.q, f.doc, f.p))
    /\ fetches' = fetches \ {f}
    /\ failedPeers' = WithFailure(f.q, f.doc, f.p)
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, badPeers, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, losses>>

\* The server sends the bytes for a pending request: good bytes from either
\* peer, bad bytes only from the liar. A bad answer is thrown away and the peer
\* recorded in badPeers when verification is on; when verification is off the
\* bad bytes and the ownership record are stored. A good answer stores bytes
\* and ownership record in one commit when the one-commit guard is on, or the
\* record now and the bytes at CommitBytes when it is off.
AnswerBytes ==
  \E f \in fetches, bytes \in {"good", "bad"} :
    /\ f.phase = "pending"
    /\ MayRead(f.doc)
    /\ ServerOwns(f.q, f.doc, f.p)
    /\ (bytes = "bad" => f.q = Liar)
    /\ fetches' = fetches \ {f}
    /\ sentUnreadable' = (sentUnreadable \/ (f.doc \notin access))
    /\ sentUnowned' = (sentUnowned \/ (<<f.q, f.doc, f.p>> \notin serverOwned))
    /\ badStored' = IF (bytes = "bad") /\ (~VerifyBytes) THEN badStored \cup {<<f.doc, f.p>>} ELSE badStored
    /\ owned' = IF (bytes = "bad") /\ VerifyBytes THEN owned ELSE owned \cup {<<f.doc, f.p>>}
    /\ stored' = IF (bytes = "good") /\ OneCommit THEN stored \cup {<<f.doc, f.p>>} ELSE stored
    /\ pendingBytes' = IF (bytes = "good") /\ (~OneCommit) THEN pendingBytes \cup {<<f.doc, f.p>>} ELSE pendingBytes
    /\ badPeers' = IF (bytes = "bad") /\ VerifyBytes THEN badPeers \cup {f.q} ELSE badPeers
    /\ UNCHANGED <<access, revoked, serverOwned, failedPeers, rstat, crashed, askedLiar, overReadSlots, losses>>

\* The second commit when bytes and record are not committed together: the
\* bytes of a recorded piece land in stored.
CommitBytes ==
  \E pair \in pendingBytes :
    /\ pendingBytes' = pendingBytes \ {pair}
    /\ stored' = stored \cup {pair}
    /\ UNCHANGED <<access, revoked, serverOwned, owned, badStored, failedPeers, badPeers, fetches, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, losses>>

\* The one crash: every fetch in progress is dropped and reads in progress
\* restart; stored pieces, ownership records and bad bytes stay. What the
\* client knew about its peers is forgotten.
Crash ==
  /\ Upheavals
  /\ ~crashed
  /\ crashed' = TRUE
  /\ fetches' = {}
  /\ failedPeers' = {}
  /\ lostPeers' = {}
  /\ badPeers' = {}
  /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, rstat, sentUnreadable, sentUnowned, askedLiar, overReadSlots, failedByOneLoss, askedLostEarly>>

\* The one revocation: the client loses the right to read one document at the
\* server from now on.
Revoke ==
  /\ Upheavals
  /\ ~revoked
  /\ \E doc \in access :
       /\ revoked' = TRUE
       /\ access' = access \ {doc}
       /\ UNCHANGED <<serverOwned, owned, stored, pendingBytes, badStored, failedPeers, badPeers, fetches, rstat, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, losses>>

\* A running read answers: allowed only when every piece of its document (and,
\* when the guard is off, of the other document) is owned.
AnswerRead ==
  \E r \in Reads :
    /\ rstat[r] = "running"
    /\ OwnedWhole(DocOf[r])
    /\ rstat' = [rstat EXCEPT ![r] = "answered"]
    /\ fetches' = AfterEnd(r)
    /\ failedPeers' = FailuresAfterEnd(r)
    /\ lostPeers' = LostAfterEnd(r)
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, badPeers, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, failedByOneLoss, askedLostEarly>>

\* A running read fails as unavailable: some piece of its document is missing
\* and no peer is left that may be asked for it.
FailRead ==
  \E r \in Reads, p \in PIECES :
    /\ rstat[r] = "running"
    /\ Missing(DocOf[r], p)
    /\ \A q \in PEERS : ~AllowedPeer(q, DocOf[r], p)
    /\ rstat' = [rstat EXCEPT ![r] = "failed"]
    /\ fetches' = AfterEnd(r)
    /\ failedPeers' = FailuresAfterEnd(r)
    /\ lostPeers' = LostAfterEnd(r)
    /\ UNCHANGED <<access, revoked, serverOwned, owned, stored, pendingBytes, badStored, badPeers, crashed, sentUnreadable, sentUnowned, askedLiar, overReadSlots, failedByOneLoss, askedLostEarly>>

\* What may happen next: any one of the steps above.
Next ==
  \/ StartRead
  \/ CancelRead
  \/ StartFetch
  \/ SendFetch
  \/ DropFetch
  \/ Stall
  \/ TimeOut
  \/ LinkLost
  \/ AnswerRefuse
  \/ AnswerBytes
  \/ CommitBytes
  \/ Crash
  \/ Revoke
  \/ AnswerRead
  \/ FailRead

\* Weak fairness: a step that stays enabled forever happens. Only the client's
\* own steps get it. No peer has to answer, and no connection has to drop, no
\* crash or revocation has to come, and no caller has to start or cancel a
\* read: a read that started must end without them.
Fairness ==
  /\ WF_vars(StartFetch)
  /\ WF_vars(SendFetch)
  /\ WF_vars(DropFetch)
  /\ WF_vars(TimeOut)
  /\ WF_vars(CommitBytes)
  /\ WF_vars(AnswerRead)
  /\ WF_vars(FailRead)

\* The whole behaviour: start in Init, take Next steps, and be fair.
Spec == Init /\ [][Next]_vars /\ Fairness

\* Every variable stays in its intended shape.
TypeOK ==
  /\ access \subseteq DOCS
  /\ revoked \in BOOLEAN
  /\ serverOwned \subseteq PEERS \X DOCS \X PIECES
  /\ owned \subseteq DOCS \X PIECES
  /\ stored \subseteq DOCS \X PIECES
  /\ pendingBytes \subseteq DOCS \X PIECES
  /\ badStored \subseteq DOCS \X PIECES
  /\ failedPeers \subseteq PEERS \X DOCS \X PIECES
  /\ lostPeers \subseteq PEERS \X DOCS \X PIECES
  /\ badPeers \subseteq PEERS
  /\ \A f \in fetches : /\ f.doc \in DOCS /\ f.p \in PIECES /\ f.r \in Reads /\ f.q \in PEERS \cup {Nobody} /\ f.phase \in Phases
  /\ \A r \in Reads : rstat[r] \in {"idle", "running", "answered", "failed", "cancelled"}
  /\ crashed \in BOOLEAN
  /\ sentUnreadable \in BOOLEAN
  /\ sentUnowned \in BOOLEAN
  /\ askedLiar \in BOOLEAN
  /\ overReadSlots \in BOOLEAN
  /\ failedByOneLoss \in BOOLEAN
  /\ askedLostEarly \in BOOLEAN

\* No bytes were sent for a document the asking peer could not read then.
ServedOnlyToReaders == sentUnreadable = FALSE
\* No bytes were sent for a <<document, piece>> the server had no record for.
ServedOnlyOwned == sentUnowned = FALSE
\* The client stores no bad bytes.
StoredIsVerified == badStored = {}
\* An ownership record never names a piece whose bytes the client lacks.
OwnedIsStored == owned \subseteq stored
\* A read that answered had every piece owned for ITS document.
ReadIsWhole == \A r \in Reads : (rstat[r] = "answered") => (\A p \in PIECES : <<DocOf[r], p>> \in owned)
\* At most SLOTS fetches run at once.
SlotsBounded == Running <= SLOTS
\* A read holding READSLOTS running fetches never sent one more. It may hold
\* more for a moment, when another read's fetch passes to it.
ReadSlotsBounded == overReadSlots = FALSE
\* Every fetch belongs to a read that is still running.
FetchIsWanted == \A f \in fetches : rstat[f.r] = "running"
\* A failure is only held while some read wants the document.
FailuresAreCurrent == \A t \in failedPeers : \E r \in Reads : rstat[r] = "running" /\ DocOf[r] = t[2]
\* One lost link never made a peer count as failed.
OneLossIsForgiven == failedByOneLoss = FALSE
\* A peer whose link was lost was never asked while another could be.
LostAskedLast == askedLostEarly = FALSE
\* Never more than one fetch for a <<document, piece>>.
OneFetchPerPiece == \A f1, f2 \in fetches : ((f1.doc = f2.doc) /\ (f1.p = f2.p)) => (f1 = f2)
\* A peer caught sending bad bytes is asked for no piece again.
LiarNotAskedAgain == askedLiar = FALSE
\* Every read that starts ends: answered, failed as unavailable or cancelled.
EveryReadEnds == \A r \in Reads : (rstat[r] = "running") ~> (rstat[r] /= "running")

=======================================================================
