---------------------------- MODULE StatementPortalClose ----------------------------
\* A driver closes a prepared statement while portals are still bound to it.
\* Only its own portals and their pending row counts must disappear before the reply.
\* A reused statement name must never take an older statement's remaining rows.
\* Rust: crates/database/pg-compat/src/wire/connection.rs
\* `remember_binding`, `forget_binding`, `clear_bindings`, `close_statement_portals`
\* Rust: crates/database/pg-compat/src/wire/process.rs
\* `dispatch`
EXTENDS Naturals                                                   \* Use numbers to distinguish preparations.
CONSTANT Fault                                                     \* A red run introduces just one bad decision.
VARIABLES phase, target, live, pages, rebound                       \* Track bindings and occupied paging slots separately.
vars == <<phase, target, live, pages, rebound>>                     \* Nothing else changes during this exchange.
All == {"a", "b", "other", "old", "unnamed"}                        \* Three dependents, one unrelated portal and one older generation.
Init == /\ phase = "bind" /\ live = {} /\ pages = {}                \* Start without live portals or counters.
        /\ target \in {0, 1, 2}                                    \* Close a missing, current or unrelated statement.
        /\ rebound \in BOOLEAN                                     \* The unnamed portal can change owners before Close.
Owner(p) == CASE p = "old" -> 3                                    \* A former preparation used the same name as number one.
              [] p = "other" \/ (p = "unnamed" /\ rebound) -> 2     \* A successful rebind replaces ownership.
              [] OTHER -> 1                                        \* Both named dependents share the current statement.
Bind == /\ phase = "bind" /\ phase' = "close"                      \* Finish binding before processing Close.
        /\ live' = All /\ pages' = {"a", "other", "old"}            \* Three portals have already sent their first page.
        /\ UNCHANGED <<target, rebound>>                            \* The requested operation is fixed.
Drop(p) == CASE Fault = "skip" -> FALSE                            \* Removing only the statement leaks its portals.
             [] Fault = "all" -> TRUE                              \* Clearing the connection loses unrelated results.
             [] Fault = "name" /\ p = "old" -> target = 1           \* Name equality is not preparation identity.
             [] Fault = "first" /\ p = "b" -> FALSE                 \* Closing just the first dependent leaves a sibling.
             [] Fault = "unnamed" /\ p = "unnamed" -> FALSE         \* The unnamed portal also has an owner.
             [] Fault = "stale" /\ p = "unnamed" -> target = 1      \* The previous binding must not survive a rebind.
             [] OTHER -> Owner(p) = target                         \* Otherwise close exactly the target's dependents.
Close == /\ phase = "close" /\ phase' = "done"                     \* Reply only after removing dependent state.
         /\ live' = {p \in live : ~Drop(p)}                         \* Future lookups see only survivors.
         /\ pages' = IF Fault = "count" THEN pages ELSE pages \cap live'  \* Reclaim each retired paging slot.
         /\ UNCHANGED <<target, rebound>>                           \* Do not change which statement the driver closed.
Next == Bind \/ Close                                               \* The client has not sent Sync yet.
\* Every surviving portal and paging slot must belong to a different preparation.
INV_Close == phase = "done" =>                                      \* Observe the state at CloseComplete.
    /\ live = {p \in All : Owner(p) # target}                        \* No dependent is usable and unrelated portals remain usable.
    /\ pages = {p \in {"a", "other", "old"} : Owner(p) # target}      \* Do not leak capacity or reset surviving counts.
Spec == Init /\ [][Next]_vars                                       \* Pauses do not alter ownership.
=====================================================================================
