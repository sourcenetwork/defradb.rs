---- MODULE ViewBuiltSources ----
\* THE STORY. A node computed a view's output from a source collection, and
\* sends that output to peers. It must not once the source is under a policy:
\* the output shows what the policy protects. The node looks the source up by
\* its name when it is about to send. A source can stop being found (it is
\* deactivated, or deleted), and another collection can take its name, with no
\* policy; the output is still the one computed from the first. So a build
\* writes down which collections it read, by their short IDs, which no later
\* collection ever gets again, and a send checks that the names still lead to
\* those very collections.
\*
\* WHO ACTS. An administrator binds a policy to the source (it can never be
\* taken off again), deactivates it, activates it again, and deletes it and adds
\* another of the same name. The node builds the view, from whatever collection has the name.
\* Peers can ask for the output at any moment.
\*
\* WHAT MUST NEVER HAPPEN. The node would send output computed from a
\* collection that has a policy. And the other way round: the node refuses
\* output of a source that never changed and has no policy.
\*
\* RUST CORRESPONDENCE. crates/database/views/src/generation/record.rs
\* Generation::sources (built); crates/database/db/src/view/paged.rs
\* DB::start_builds (Build); crates/database/views/src/eligibility/mod.rs
\* built_sources_refusal and definition_refusal (MaySend).
EXTENDS Integers

\* How many collections can take the name, one after the other.
CONSTANTS MaxRoot
\* TRUE (correct): a source that is not found stops the send. FALSE is the bug:
\* a source that is not found has no policy anyone could see.
CONSTANTS CheckMissing
\* TRUE (correct): the collection found must be the one the build read.
CONSTANTS CheckRoot

\* The short ID of the collection that last had the name.
VARIABLES root
\* Whether that collection is active, so found by its name.
VARIABLES active
\* policy[r]: whether the collection r has a policy.
VARIABLES policy
\* The collection the served output was computed from; 0 before a first build.
VARIABLES built

\* All the variables.
vars == <<root, active, policy, built>>

\* The administrator binds a policy to the source, for good.
Bind == active /\ policy' = [policy EXCEPT ![root] = TRUE] /\ UNCHANGED <<root, active, built>>
\* The source is deactivated: its name leads nowhere.
Deactivate == active /\ active' = FALSE /\ UNCHANGED <<root, policy, built>>
\* It is activated again: the same collection, with its policy if it has one.
Reactivate == ~active /\ active' = TRUE /\ UNCHANGED <<root, policy, built>>
\* It is deleted, and another collection of its name is added, with a new short ID.
Replace == root < MaxRoot /\ root' = root + 1 /\ active' = TRUE /\ UNCHANGED <<policy, built>>
\* The view is built from the collection its source's name leads to.
Build == active /\ built' = root /\ UNCHANGED <<root, active, policy>>

\* At first the source is there, with no policy, and no output is served.
Init == root = 1 /\ active = TRUE /\ policy = [r \in 1..MaxRoot |-> FALSE] /\ built = 0
\* Any of the actions.
Next == Bind \/ Deactivate \/ Reactivate \/ Replace \/ Build
\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Whether the node would send the output it serves, asked now.
MaySend ==
  /\ built # 0
  \* The source is found, or in the bug it need not be.
  /\ CheckMissing => active
  \* The collection found is the one the output was computed from.
  /\ (CheckRoot /\ active) => root = built
  \* The collection found has no policy.
  /\ active => ~policy[root]

\* Output of a collection under a policy is never sent.
NothingProtectedSent == MaySend => ~policy[built]
\* Output of an unchanged source with no policy is sent.
UnchangedSourceSent == (built # 0 /\ active /\ root = built /\ ~policy[root]) => MaySend
====
