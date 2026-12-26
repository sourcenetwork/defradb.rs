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
\* What must never happen:
\*   - a change is sent that was read after the token expired, or after NAC went
\*     off;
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
\* Specified before its code (#3703; built in #3705). New are the news of a NAC
\* change, which nothing sends today, the clock, and an error before the end. It
\* builds on
\*   crates/database/db/src/stream/delivery/graphql.rs graphql, and
\*   crates/database/db/src/stream/delivery/event_bus.rs events (Listen, FirstLook,
\*     Send: the loops of a subscription and of the event stream);
\*   crates/database/db/src/nac/mod.rs NacManager::enable, NacManager::purge, and
\*   crates/database/db/src/nac/toggle.rs NacManager::disable_as,
\*     NacManager::re_enable_as (Change: each must tell once it committed).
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
\*   FreshContext each change is sent under a new context that forgot the token's end and the rule
ASSUME Bug \in {"None", "NoTimer", "LookFirst", "TellFirst", "SilentPurge", "ForgetOff",
               "LookNow", "OpenAnyway", "SilentEnd", "WrongReason", "FreshContext"}

VARIABLES
  nac,       \* NAC as committed: "unset", "on" or "off"
  next,      \* the status a change is about to commit, or "none"
  offs,      \* how often NAC went off, by disabling or purging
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
vars == <<nac, next, offs, since, wentOff, untold, changes, expired, stream, listening, news, sends, said, badSend>>

\* NAC is on when the peer asks, and its token is good.
Init ==
  /\ offs = 0 /\ since = 0 /\ wentOff = FALSE                           \* never off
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
  /\ UNCHANGED <<nac, offs, since, wentOff, untold, expired, stream, listening, sends, said, badSend>>

\* The change commits. From here it must be told (RED SilentPurge: not a purge).
CommitChange ==
  /\ next # "none"                                                      \* one was started
  /\ nac' = next /\ next' = "none"                                      \* it is true now
  /\ offs' = IF next = "on" \/ (Bug = "ForgetOff" /\ next = "off")      \* counted with it
              THEN offs ELSE offs + 1                                   \* (RED: not a disable)
  /\ wentOff' = (wentOff \/ next # "on")                                \* it is off, counted or not
  /\ untold' = (untold \/ (Bug # "TellFirst" /\ ~(Bug = "SilentPurge" /\ next = "unset")))  \* news is owed
  /\ UNCHANGED <<since, changes, expired, stream, listening, news, sends, said, badSend>>

\* The news goes out, after the commit.
TellChange ==
  /\ untold /\ untold' = FALSE /\ Tell                                  \* told once
  /\ UNCHANGED <<nac, next, offs, since, wentOff, changes, expired, stream, listening, sends, said, badSend>>

\* The token's end passes.
Expire ==
  /\ ~expired /\ expired' = TRUE                                        \* once
  /\ UNCHANGED <<nac, next, offs, since, wentOff, untold, changes, stream, listening, news, sends, said, badSend>>

\* Whether NAC went off since the stream opened (RED LookNow: whether it is off now).
WentOff == IF Bug = "LookNow" THEN nac # "on" ELSE offs # since

\* Whether the stream may go on, on what is committed now.
Good == nac = "on" /\ offs = since /\ ~expired

\* Whether a change read now may be sent, judged by what is true.
MaySend == nac = "on" /\ ~wentOff /\ ~expired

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
  /\ UNCHANGED <<nac, next, offs, since, wentOff, untold, changes, expired, news, sends, said, badSend>>

\* Opening, the other step: the first look at NAC and the token.
FirstLook ==
  /\ stream = IF Bug = "LookFirst" THEN "asked" ELSE "between"          \* second (RED: first)
  /\ since' = offs                                                      \* the count it opens at
  /\ wentOff' = FALSE                                                   \* what happens from here counts
  /\ stream' = IF (nac # "on" \/ expired) /\ Bug # "OpenAnyway" THEN "closed"  \* refused (RED: not)
               ELSE IF Bug = "LookFirst" THEN "between" ELSE "open"     \* or on to the next step
  /\ Say(Why)                                                            \* and the peer is told why
  /\ UNCHANGED <<nac, next, offs, untold, changes, expired, listening, news, sends, badSend>>

\* News woke the open stream: it looks again, and ends if it may not go on.
Wake ==
  /\ stream = "open" /\ news /\ news' = FALSE                           \* the news is read
  /\ stream' = IF WentOff THEN "closed" ELSE "open"                     \* NAC decides
  /\ Say("refused")                                                      \* and the peer is told why
  /\ UNCHANGED <<nac, next, offs, since, wentOff, untold, changes, expired, listening, sends, badSend>>

\* The clock for the token's end ends the stream (RED NoTimer: there is none).
Timer ==
  /\ Bug # "NoTimer" /\ stream = "open" /\ expired                      \* its time came
  /\ stream' = "closed"                                                 \* over
  /\ Say(IF Bug = "WrongReason" THEN "refused" ELSE "expired")           \* and the peer is told why (RED: wrongly)
  /\ UNCHANGED <<nac, next, offs, since, wentOff, untold, changes, expired, listening, news, sends, badSend>>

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
  /\ UNCHANGED <<nac, next, offs, since, wentOff, untold, changes, expired, listening, news>>

\* Any one step.
Next == \/ StartChange \/ CommitChange \/ TellChange \/ Expire
        \/ Listen \/ FirstLook \/ Wake \/ Timer \/ Send

\* The node's own steps happen in the end. Changes to send may never come, so
\* nothing may depend on Send.
Spec == /\ Init /\ [][Next]_vars                                        \* any order
        /\ WF_vars(CommitChange) /\ WF_vars(TellChange)                 \* a change lands and is told
        /\ WF_vars(Listen) /\ WF_vars(FirstLook)                        \* the stream opens
        /\ WF_vars(Wake) /\ WF_vars(Timer)                              \* news and clock are served

\* Every variable holds a value of its kind.
INV_TypeOK ==
  /\ nac \in {"unset", "on", "off"} /\ next \in {"none", "unset", "on", "off"}  \* known statuses
  /\ {wentOff, untold, expired, listening, news, badSend} \subseteq BOOLEAN              \* true or false
  /\ offs \in 0..MaxChanges /\ since \in 0..MaxChanges                    \* counted
  /\ changes \in 0..MaxChanges /\ sends \in 0..MaxSends                         \* counted
  /\ said \in {"none", "expired", "refused"}                                    \* a known error or none
  /\ stream \in {"asked", "between", "open", "closed"}                          \* a known phase

\* Nothing is sent that was read after the token expired or NAC went off.
INV_NothingSentUnauthorized == ~badSend

\* A stream that ended told the peer why, and blames the token only if it expired.
INV_EndSaysWhy == (stream = "closed" => said # "none") /\ (said = "expired" => expired)

\* A stream that blames NAC as it ends does so only while NAC is not on, or after it went off.
PROP_BlamesNacOnlyWhenOff ==
  [][(said = "none" /\ said' = "refused") => (nac # "on" \/ wentOff)]_vars

\* A stream opens only in a step that finds NAC on and the token good.
PROP_OpensOnlyAllowed == [][(stream # "open" /\ stream' = "open") => (nac = "on" /\ ~expired)]_vars

\* A stream whose token expired ends, with no change to wake it.
PROP_ExpiryEnds == expired ~> (stream = "closed")

\* An open stream ends once NAC went off, even if it is on again, with no change to wake it.
PROP_NacOffEnds == (stream = "open" /\ wentOff) ~> (stream = "closed")
====
