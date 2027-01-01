-------------------------- MODULE LensFeedWake --------------------------
\* A source pump waits inside a wake-driven join, not directly on the outer task.
\* The caller supplies one document or the end signal and must wake that child.
\* Rust: crates/foundation/lens/src/feed.rs SlotStream::poll_next, LensFeed::push.
EXTENDS Naturals
\* RED omits the ready signal after supplying input.
CONSTANT Signal
\* The child starts, waits, receives input, and can run again.
VARIABLES phase, ready
\* Every state variable belongs to the next-state relation.
vars == <<phase, ready>>
\* No input is ready before the child asks for it.
Init == /\ phase = 0 /\ ready = 0
\* Register the child waiter before telling the caller that input is wanted.
Wait == /\ phase = 0 /\ phase' = 1 /\ UNCHANGED ready
\* Publishing a document or end signal also makes the child runnable.
Push == /\ phase = 1 /\ phase' = 2 /\ ready' = IF Signal THEN 1 ELSE 0
\* The child consumes its one notification and proceeds.
Take == /\ phase = 2 /\ ready = 1 /\ phase' = 3 /\ ready' = 0
\* The environment can pause between any two steps.
Next == Wait \/ Push \/ Take \/ UNCHANGED vars
\* Supplied input must not be stranded behind an unwoken child future.
INV_FeedWake == phase = 2 => ready = 1
\* This checks the wake obligation, not fairness of the caller's scheduler.
Spec == Init /\ [][Next]_vars
=========================================================================
