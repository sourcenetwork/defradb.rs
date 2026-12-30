----------------------------- MODULE BusClose -------------------------------
\* Rust: crates/foundation/events/src/channel_bus.rs, ChannelBus::close.
\* Two callers close subscriptions while either caller can pause inside a receiver wake.
\* Neither caller may return with a receiver still connected, even when a wake pauses the other caller.
CONSTANT Fault                                                 \* Choose a faulty close protocol.
VARIABLES phase, pc, accepting, visible, connected                \* Caller stages and the two held senders.
vars == <<phase, pc, accepting, visible, connected>>             \* Full state.
Callers == {1,2}                                               \* Either caller may run first.
Kinds == {"raw", "observer"}                                   \* One empty receiver of each kind.
Init == /\ phase = "run" /\ pc = [i \in Callers |-> "start"]   \* Neither caller has started.
        /\ accepting = TRUE /\ visible = Kinds /\ connected = Kinds    \* Both registers contain open senders.
Begin(i) == /\ pc[i] = "start"                                \* Stop admission before walking the maps.
            /\ accepting' = (Fault = "admit")                   \* Never accept a new subscription afterwards.
            /\ pc' = [pc EXCEPT ![i] = IF Fault = "early" /\ ~accepting THEN "return" ELSE "raw"] \* Everyone helps.
            /\ UNCHANGED <<visible, connected, phase>>          \* The flag alone closes nothing.
Walk(i,k) == /\ pc[i] = k /\ k \in Kinds                        \* Publish emptiness only after disconnecting the snapshot.
             /\ LET detach == Fault = "detach" /\ k = "raw" /\ k \in visible IN \* Model a private open sender.
                  /\ visible' = visible \ {k}                   \* The committed registry is empty.
                  /\ connected' = IF detach \/ k \notin visible \/ Fault = k THEN connected ELSE connected \ {k} \* Close what is still visible.
                  /\ pc' = [pc EXCEPT ![i] = IF detach THEN "late" ELSE IF k = "raw" THEN "observer" ELSE "return"] \* Yield between maps.
             /\ UNCHANGED <<accepting, phase>>                 \* Admission remains stopped.
Late(i) == /\ pc[i] = "late"                                   \* Only the broken detach-first path owns a private sender.
           /\ connected' = connected \ {"raw"}                  \* A concurrent caller could have missed it.
           /\ pc' = [pc EXCEPT ![i] = "observer"]               \* Continue after the delayed wake.
           /\ UNCHANGED <<accepting, visible, phase>>            \* Do not reattach.
Return(i) == /\ pc[i] = "return"                              \* Observe each return separately.
             /\ pc' = [pc EXCEPT ![i] = "done"]                \* This caller can now inspect both receivers.
             /\ phase' = IF (\A j \in Callers : pc'[j] = "done") THEN "done" ELSE "run" \* Finish after both.
             /\ UNCHANGED <<accepting, visible, connected>>     \* No late cleanup in a correct return.
Next == \E i \in Callers : Begin(i) \/ Late(i) \/ Return(i) \/ (\E k \in Kinds : Walk(i,k)) \* All interleavings.
\* After either close returns no registry or receiver may remain live.
INV_Closed == (\E i \in Callers : pc[i] = "done") => (~accepting /\ visible = {} /\ connected = {}) \* Check even while the other caller is paused.
Spec == Init /\ [][Next]_vars                                  \* The scheduler may pause either closer.
=============================================================================
