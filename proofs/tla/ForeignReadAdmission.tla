------------------------- MODULE ForeignReadAdmission -------------------------
\* A reader fetches evidence from a foreign home and then checks ancestry.
\* The verified header can move during either request. The home can answer at
\* a newer proven revision first. A separate observer can prove the home wrong
\* during either request. An accepted answer must be current or newer in the
\* held term, and a home once refused stays refused.
\* Rust owners: vera/src/vera_rs/provider/foreign.rs, ForeignProvider::read,
\* descends, serves_given and decision_state; foreign_observer.rs, check_genesis.
\* VeraProvider::verify_access_for_cache and RemoteDecisions::cache_bytes
\* only remember a proof under the term and root it read.
\* ForeignProvider::query_object_owner uses the same rule for both a
\* live owner and a proven absence.
EXTENDS Naturals

\* A RED run skips one check.
CONSTANT Bug

VARIABLES
  head,        \* The certified term and root.
  headHeight,  \* The certified revision's height.
  requested,   \* The key selected before fetching the proof.
  answer,      \* The header used by the ongoing read, or no read.
  answerHeight, \* The revision height the answer was made at.
  refused,     \* Whether the home has been found to serve another history.
  wasRefused,  \* Whether a refusal ever happened.
  badAnswer    \* Whether a read was admitted against the rules.

\* Changes to either header component can overtake a read.
Headers == (0..1) \X (0..1)
\* Two heights are enough to tell the held revision from a newer one.
Heights == 1..2
\* The full state of this model.
vars == <<head, headHeight, requested, answer, answerHeight, refused,
          wasRefused, badAnswer>>

\* The reader starts idle, with one of the possible certified headers.
Init ==
  /\ head \in Headers
  /\ headHeight \in Heights
  /\ requested = "idle"
  /\ answer = "idle"
  /\ answerHeight = 0
  /\ refused = FALSE
  /\ wasRefused = FALSE
  /\ badAnswer = FALSE

\* The light client receives another certified header.
Move ==
  /\ head' \in Headers
  /\ headHeight' \in Heights
  /\ UNCHANGED <<requested, answer, answerHeight, refused, wasRefused, badAnswer>>

\* The reader picks a cache key before it calls the home.
Start ==
  /\ requested = "idle"
  /\ ~refused
  /\ requested' = head
  /\ UNCHANGED <<head, headHeight, answer, answerHeight, refused, wasRefused,
                 badAnswer>>

\* The proof is answered at some header the home has verified.
Fetch ==
  /\ requested # "idle"
  /\ answer = "idle"
  /\ answer' \in Headers
  /\ answerHeight' \in Heights
  /\ UNCHANGED <<requested, head, headHeight, refused, wasRefused, badAnswer>>

\* The observer proves that the home serves another history.
Refuse ==
  /\ refused' = TRUE
  /\ wasRefused' = TRUE
  /\ UNCHANGED <<head, headHeight, requested, answer, answerHeight, badAnswer>>

\* Whether an answer is allowed by the real rule: its term matches, and its
\* root is the held one or it is a newer proof in that term.
Valid ==
  /\ ~refused
  /\ answer[1] = head[1]
  /\ (answer[2] = head[2] \/ answerHeight > headHeight)

\* Once the requests finish, check the term, root, refusal and cache key.
Finish ==
  /\ answer # "idle"
  /\ LET admit == /\ (answer[1] = head[1] \/ Bug = "oldTerm")
                   /\ (answer[2] = head[2]
                       \/ (Bug # "aheadRefused" /\ answerHeight > headHeight)
                       \/ Bug = "oldRoot")
                   /\ (~refused \/ Bug = "readRefused")
         current == answer[1] = head[1] /\ answer[2] = head[2]
         cache == admit /\ current /\ (answer = requested \/ Bug = "wrongCacheKey")
     IN badAnswer' = ((admit /\ ~Valid) \/ (~admit /\ Valid)
                       \/ (cache /\ answer # requested))
  /\ requested' = "idle"
  /\ answer' = "idle"
  /\ answerHeight' = 0
  /\ refused' = IF Bug = "resurrect" THEN FALSE ELSE refused
  /\ UNCHANGED <<head, headHeight, wasRefused>>

\* Either actor can take its available step.
Next == Move \/ Start \/ Fetch \/ Refuse \/ Finish
\* The system starts idle, then takes any number of steps.
Spec == Init /\ [][Next]_vars
\* Every answer was accepted exactly when valid, and uses its own cache key.
INV_Current == ~badAnswer
\* A successful response cannot undo an earlier refusal.
INV_Sticky == wasRefused => refused
=============================================================================
