---- MODULE P2pRpcSubscription ----
\* The story. A peer keeps a subscription open on the target for hours: each
\* change that matches is sent when it commits. The peer was allowed when it
\* opened the subscription, but that can stop being true: its token expires, or
\* the operator switches node access control (NAC) off, or purges it. The
\* stream must then end, even if no change comes along to make the node look
\* again. So the stream watches a clock for the token and listens for "NAC
\* changed" news, and looks at NAC again for each change it sends.
\*
\* What can happen: NAC is switched off and on, and purged; the token expires;
\* changes commit; all of it before, while and after the stream opens. NAC may be
\* on again before the stream wakes: it still ends, since NAC may have another
\* owner by then. The node counts how often NAC went off; the stream keeps the
\* count it opened at.
\*
\* A look reads a copy of NAC kept in memory, not the store. A change commits
\* first; then the node throws the old copy away, counts and tells, in one go; a
\* new copy is read later, and until then a look reads the store. So while a
\* change is committed and not told yet, a look may still see NAC as it was. A
\* stream that opens or sends then is told a moment later, and ends.
\*
\* What must never happen:
\*   - a change is sent that was read after the token expired, or after NAC went
\*     off and that was told;
\*   - a stream opens although its first look saw NAC off or the token expired;
\*   - a quiet stream stays open although the token expired, or although NAC
\*     went off;
\*   - a stream ends without telling the peer why.
\*
\* Whether the caller may see one result, by its node permissions and the
\* document's own access, is not in this model: the query that reads the result
\* asks in the snapshot it reads (NodeAcpRequired for the node's part). Here is
\* only what ends a whole stream.
\*
\* A development node serves with NAC off, so this story is about other nodes.
\* A subscription that opens is also SubscriptionOpenCheck's business.
\*
\* Built in #3705 (specified in #3703). The news of a NAC change, the clock and an
\* error before the end are
\*   crates/database/db/src/nac/watch.rs NacWatch (tell, listener, off_count: Change
\*     and Listen; the count is what a stream compares), told by
\*   crates/database/db/src/nac/mod.rs NacManager::enable, NacManager::purge, both by
\*     News::tell in crates/database/db/src/nac/news.rs (it withdraws the copy, then
\*     tells: TellChange; the change's own transaction runs it as it commits, News::owe,
\*     so it happens also when whoever asked for the change is gone), and
\*   crates/database/db/src/nac/toggle.rs NacManager::disable_as,
\*     NacManager::re_enable_as (each tells once it committed);
\*   crates/database/db/src/nac/edge.rs EdgeGrants (the copy: withdraw, publish),
\*     NacManager::refresh_edge (Refresh);
\*   crates/surfaces/p2p-adapter/src/rpc/stream/ending.rs ends (Expire, Wake: what
\*     ends a stream and with which error) and
\*   crates/surfaces/p2p-adapter/src/rpc/stream/serve.rs serve_watch, deliver (the
\*     listener is made before the first look, and the error comes before the end),
\*   crates/surfaces/p2p-adapter/src/rpc/stream/open.rs open_watch (FirstLook).
\* It builds on
\*   crates/database/db/src/stream/delivery/graphql.rs graphql, and
\*   crates/database/db/src/stream/delivery/event_bus.rs events (the loops of a
\*     subscription and of the event stream; Send looks at the caller's node
\*     permission and document access again for each result).
EXTENDS Naturals

CONSTANTS
  MaxChanges, \* how many times the operator may change NAC
  MaxSends,   \* how many changes may be sent
  Bug         \* "None" for the design; otherwise the one guard a RED config breaks

\* Each RED value plants one bug:
\*   NoTimer      the token's expiry is noticed only when a change comes
\*   LookFirst    the stream looks at NAC first and starts listening after
\*   TellFirst    the news goes out before the change is committed
\*   SilentPurge  purging NAC tells no one
\*   ForgetOff    disabling NAC is not counted
\*   LookNow      a stream that wakes asks whether NAC is off now, not whether it went off
\*   OpenAnyway   the stream opens whatever its first look saw
\*   SilentEnd    the stream ends without an error
\*   WrongReason  a stream whose token expired says that NAC went off
\*   StaleCopy    the news goes out while a look still reads the copy from before the change
\*   DroppedCaller whoever asked for the change tells it, and may be gone after the commit
\*   FreshContext each change is sent under a new context that forgot the token's end and the rule
ASSUME Bug \in {"None", "NoTimer", "LookFirst", "TellFirst", "SilentPurge", "ForgetOff",
               "LookNow", "OpenAnyway", "SilentEnd", "WrongReason", "StaleCopy", "FreshContext",
               "DroppedCaller"}

VARIABLES
  nac,       \* NAC as committed: "unset", "on" or "off"
  next,      \* the status a change is about to commit, or "none"
  copy,      \* what the copy in memory says NAC is, or "none" when there is no copy
  offs,      \* how often NAC went off, by disabling or purging, as counted so far
  owed,      \* how many of those committed and are not counted yet
  since,     \* the count the stream opened at
  wentOff,   \* TRUE once NAC went off after the first look: what is true, not what the node counted
  untold,    \* TRUE when a committed change has not been told yet
  changes,   \* how many changes the operator started
  expired,   \* TRUE once the token's end passed
  stream,    \* "asked", "between" (one of the two opening steps done), "open" or "closed"
  listening, \* TRUE once the stream hears news about NAC
  news,      \* TRUE when news waits for the stream
  sends,     \* how many changes were sent
  said,      \* the error sent before the end: "none", "expired" or "refused"
  badSend    \* TRUE once one was sent that should not have been

\* All of them, for steps that change nothing.
vars == <<nac, next, copy, offs, owed, since, wentOff, untold, changes, expired, stream, listening, news, sends, said, badSend>>

\* NAC is on when the peer asks, and its token is good.
Init ==
  /\ offs = 0 /\ owed = 0 /\ since = 0 /\ wentOff = FALSE              \* never off
  /\ copy = "on"                                                        \* the copy is right
  /\ nac = "on" /\ next = "none" /\ untold = FALSE /\ changes = 0       \* on, and quiet
  /\ expired = FALSE                                                    \* a good token
  /\ stream = "asked" /\ listening = FALSE /\ news = FALSE              \* not open yet
  /\ sends = 0 /\ said = "none" /\ badSend = FALSE                      \* nothing sent

\* News reaches the stream only if it listens.
Tell == news' = (news \/ listening)

\* The operator starts a change: off, on again, purge, or set up anew. RED
\* TellFirst tells now, before anything is committed.
StartChange ==
  /\ next = "none" /\ changes < MaxChanges                              \* one at a time
  /\ next' \in CASE nac = "on" -> {"off", "unset"}                      \* off, or purged
                 [] nac = "off" -> {"on", "unset"}                      \* on again, or purged
                 [] OTHER -> {"on"}                                     \* set up
  /\ changes' = changes + 1                                             \* counted
  /\ IF Bug = "TellFirst" THEN Tell ELSE UNCHANGED news                 \* RED: too early
  /\ UNCHANGED <<nac, copy, offs, owed, since, wentOff, untold, expired, stream, listening, sends, said, badSend>>

\* A change that is not told after its commit: RED TellFirst told it before,
\* RED SilentPurge never does for a purge.
Untellable == Bug = "TellFirst" \/ (Bug = "SilentPurge" /\ next = "unset")

\* What a commit adds to the count: one if NAC goes off (RED ForgetOff: not for
\* a disable).
Counts == IF next = "on" \/ (Bug = "ForgetOff" /\ next = "off") THEN 0 ELSE 1

\* The change commits. From here it must be told. One that will not be told is
\* counted and shown at once, so only the missing news is the bug.
CommitChange ==
  /\ next # "none"                                                      \* one was started
  /\ nac' = next /\ next' = "none"                                      \* it is true now
  /\ wentOff' = (wentOff \/ next # "on")                                \* it is off, counted or not
  /\ IF Untellable                                                      \* RED: no news will come
       THEN offs' = offs + Counts /\ copy' = "none" /\ UNCHANGED <<owed, untold>>
       ELSE owed' = owed + Counts /\ untold' = TRUE /\ UNCHANGED <<offs, copy>>  \* news is owed
  /\ UNCHANGED <<since, changes, expired, stream, listening, news, sends, said, badSend>>

\* The news goes out, after the commit: the old copy goes, what went off is
\* counted, and who listens is told (RED StaleCopy: the old copy stays).
TellChange ==
  /\ untold /\ untold' = FALSE /\ Tell                                  \* told once
  /\ offs' = offs + owed /\ owed' = 0                                   \* counted before the news
  /\ copy' = IF Bug = "StaleCopy" THEN copy ELSE "none"                 \* a look reads the store
  /\ UNCHANGED <<nac, next, since, wentOff, changes, expired, stream, listening, sends, said, badSend>>

\* RED DroppedCaller: whoever asked for the change went away after its commit and
\* takes the news along. In the design the change itself tells, so nobody can.
LoseNews ==
  /\ Bug = "DroppedCaller" /\ untold /\ untold' = FALSE                 \* no one will tell now
  /\ owed' = 0 /\ copy' = "none"                                       \* never counted; the copy goes
  /\ UNCHANGED <<nac, next, offs, since, wentOff, changes, expired, stream, listening, news, sends, said, badSend>>

\* A new copy is read from the store.
Refresh ==
  /\ copy # nac /\ copy' = nac                                          \* it says what is committed
  /\ UNCHANGED <<nac, next, offs, owed, since, wentOff, untold, changes, expired, stream, listening, news, sends, said, badSend>>

\* The token's end passes.
Expire ==
  /\ ~expired /\ expired' = TRUE                                        \* once
  /\ UNCHANGED <<nac, next, copy, offs, owed, since, wentOff, untold, changes, stream, listening, news, sends, said, badSend>>

\* What a look sees: the copy, or the store when there is none.
Seen == IF copy = "none" THEN nac ELSE copy

\* Whether NAC went off since the stream opened (RED LookNow: whether it is off now).
WentOff == IF Bug = "LookNow" THEN Seen # "on" ELSE offs # since

\* Whether the stream may go on, on what a look sees now.
Good == Seen = "on" /\ offs = since /\ ~expired

\* Whether a change read now may be sent, judged by what is true. While a change
\* of NAC is not told yet, the operator has no answer either, so what is read then
\* counts as read before it.
MaySend == ~expired /\ (untold \/ (nac = "on" /\ ~wentOff))

\* The error a stream sends as it ends for `why`, and only if it ends (RED
\* SilentEnd: none).
Say(why) == said' = IF stream' = "closed" /\ Bug # "SilentEnd" THEN why ELSE said

\* Why a stream that looks now would end: the token first, then NAC.
Why == IF expired THEN "expired" ELSE "refused"

\* Opening, one step: start listening for news.
Listen ==
  /\ ~listening /\ stream = IF Bug = "LookFirst" THEN "between" ELSE "asked"  \* first (RED: second)
  /\ listening' = TRUE                                                  \* news arrives from here
  /\ stream' = IF Bug = "LookFirst" THEN "open" ELSE "between"          \* on to the next step
  /\ UNCHANGED <<nac, next, copy, offs, owed, since, wentOff, untold, changes, expired, news, sends, said, badSend>>

\* Opening, the other step: the first look at NAC and the token.
FirstLook ==
  /\ stream = IF Bug = "LookFirst" THEN "asked" ELSE "between"          \* second (RED: first)
  /\ since' = offs                                                      \* the count it opens at
  /\ wentOff' = (nac # "on" \/ owed > 0)                                 \* off and not told yet counts
  /\ stream' = IF (Seen # "on" \/ expired) /\ Bug # "OpenAnyway" THEN "closed"  \* refused (RED: not)
               ELSE IF Bug = "LookFirst" THEN "between" ELSE "open"     \* or on to the next step
  /\ Say(Why)                                                            \* and the peer is told why
  /\ UNCHANGED <<nac, next, copy, offs, owed, untold, changes, expired, listening, news, sends, badSend>>

\* News woke the open stream: it looks again, and ends if it may not go on.
Wake ==
  /\ stream = "open" /\ news /\ news' = FALSE                           \* the news is read
  /\ stream' = IF WentOff THEN "closed" ELSE "open"                     \* NAC decides
  /\ Say("refused")                                                      \* and the peer is told why
  /\ UNCHANGED <<nac, next, copy, offs, owed, since, wentOff, untold, changes, expired, listening, sends, badSend>>

\* The clock for the token's end ends the stream (RED NoTimer: there is none).
Timer ==
  /\ Bug # "NoTimer" /\ stream = "open" /\ expired                      \* its time came
  /\ stream' = "closed"                                                 \* over
  /\ Say(IF Bug = "WrongReason" THEN "refused" ELSE "expired")           \* and the peer is told why (RED: wrongly)
  /\ UNCHANGED <<nac, next, copy, offs, owed, since, wentOff, untold, changes, expired, listening, news, sends, badSend>>

\* A change that matches commits. The stream reads it and checks NAC and the token
\* in one state, so this is one step: what was read while allowed may still be on
\* its way when NAC goes off. It ends if the check fails (RED FreshContext: the check has nothing to go by).
Send ==
  /\ stream = "open" /\ sends < MaxSends                                \* a change to send
  /\ IF Good \/ Bug = "FreshContext"
       THEN /\ sends' = sends + 1 /\ badSend' = (badSend \/ ~MaySend)      \* sent; was it allowed?
            /\ UNCHANGED stream
       ELSE stream' = "closed" /\ UNCHANGED <<sends, badSend>>          \* refused: the stream ends
  /\ Say(Why)                                                            \* and the peer is told why
  /\ UNCHANGED <<nac, next, copy, offs, owed, since, wentOff, untold, changes, expired, listening, news>>

\* Any one step.
Next == \/ StartChange \/ CommitChange \/ TellChange \/ LoseNews \/ Refresh \/ Expire
        \/ Listen \/ FirstLook \/ Wake \/ Timer \/ Send

\* The node's own steps happen in the end. Changes to send may never come, so
\* nothing may depend on Send.
Spec == /\ Init /\ [][Next]_vars                                        \* any order
        /\ WF_vars(CommitChange) /\ WF_vars(TellChange)                 \* a change lands and is told
        /\ WF_vars(Refresh)                                             \* the copy is made again
        /\ WF_vars(Listen) /\ WF_vars(FirstLook)                        \* the stream opens
        /\ WF_vars(Wake) /\ WF_vars(Timer)                              \* news and clock are served

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ nac \in {"unset", "on", "off"} /\ next \in {"none", "unset", "on", "off"}  \* known statuses
  /\ {wentOff, untold, expired, listening, news, badSend} \subseteq BOOLEAN              \* true or false
  /\ copy \in {"none", "unset", "on", "off"} /\ owed \in 0..MaxChanges       \* a copy or none; counted
  /\ offs \in 0..MaxChanges /\ since \in 0..MaxChanges                    \* counted
  /\ changes \in 0..MaxChanges /\ sends \in 0..MaxSends                         \* counted
  /\ said \in {"none", "expired", "refused"}                                    \* a known error or none
  /\ stream \in {"asked", "between", "open", "closed"}                          \* a known phase

\* Nothing is sent that was read after the token expired or NAC went off.
INV_NothingSentUnauthorized == ~badSend

\* A stream that ended told the peer why, and blames the token only if it expired.
INV_EndSaysWhy == (stream = "closed" => said # "none") /\ (said = "expired" => expired)

\* A stream that blames NAC as it ends does so only while NAC is not on, after it went
\* off, or while a change is not told yet (a look may see it off a moment longer).
PROP_BlamesNacOnlyWhenOff ==
  [][(said = "none" /\ said' = "refused") => (nac # "on" \/ wentOff \/ untold)]_vars

\* A stream opens only in a step that finds NAC on and the token good. If NAC is off
\* then, that is not told yet, and PROP_NacOffEnds ends the stream once it is.
PROP_OpensOnlyAllowed == [][(stream # "open" /\ stream' = "open") => ((nac = "on" \/ untold) /\ ~expired)]_vars

\* A stream whose token expired ends, with no change to wake it.
PROP_ExpiryEnds == expired ~> (stream = "closed")

\* An open stream ends once NAC went off, even if it is on again, with no change to wake it.
PROP_NacOffEnds == (stream = "open" /\ wentOff) ~> (stream = "closed")
====
