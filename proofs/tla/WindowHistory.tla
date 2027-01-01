-------------------------- MODULE WindowHistory --------------------------
\* A reader refreshes a closed window twice, reopening the store in between.
\* It must reject a rival while the former owner is alive, but let a replacement
\* publish its later samples. An ownerless old target may acquire an owner
\* without another publication only when its whole covered history matches.
\* Rust: crates/database/db/src/downsample/execute.rs
\* `process_source_doc_for_plan`, `write`
EXTENDS Naturals, Sequences                       \* Heights and ordered samples.
CONSTANT Mode                                     \* One bad decision per negative control.
VARIABLES old, source, pair, initial, live, later,  \* The target on disk and the available histories.
          owner, height, total, count, writes, refused, phase \* Progress, publications and the caller's result.
request == <<old,source,pair,initial,live,later>>  \* Reopen with exactly the same source data.
window == <<height,total,count>>                   \* The public target, separate from its owner metadata.
vars == <<request,owner,window,writes,refused,phase>> \* Record both kinds of writes.

\* A target at height two or six may have no owner key or remember source one.
Init == /\ old \in {2,6} /\ source \in {1,2}      \* Source two can repeat the first genesis.
        /\ initial \in {0,1} /\ owner = initial   \* Zero means the pre-upgrade key is absent.
        /\ live \in {{source},{1,source}}         \* The former short ID may or may not still resolve.
        /\ later \in BOOLEAN /\ pair \in BOOLEAN  \* A covered prefix, or one or two new readings.
        /\ height=old /\ total=old+10 /\ count=1  \* One bucket has already closed.
        /\ writes = 0 /\ refused=FALSE /\ phase = "read" \* Neither refresh has run.

\* The original source covers the old height; a replacement repeats only the genesis.
Covered == IF source=1 THEN old ELSE 1             \* Last height inside the previously closed window.
First == Covered+1                                 \* First possible sample in a later bucket.
Tip == IF ~later THEN Covered ELSE IF pair THEN First+1 ELSE First \* Current last sample.
Start == IF owner=source \/ Mode="Reuse" THEN height ELSE 0 \* Do not borrow another history's progress.
Samples == (IF Start < First /\ First <= Tip THEN <<80>> ELSE <<>>) \o \* Discard the closed prefix.
           (IF pair /\ later /\ Start < Tip THEN <<7>> ELSE <<>>) \* Keep both samples when present.

\* Refuse a competing owner before reading samples, even if all samples are old.
Conflict == owner # 0 /\ owner # source /\ owner \in live /\ Mode # "Live" \* A retired owner no longer blocks the series.
\* Only an ownerless target with an exact covered prefix may acquire metadata alone.
Adopt == /\ owner=0 /\ Tip=Covered                 \* Nothing after the closed boundary.
         /\ (Tip=height \/ Mode="Short") /\ Mode # "Adopt" \* A shorter replay is not the original history.
\* A refusal leaves every stored field unchanged.
Refuse == /\ Conflict /\ refused'=TRUE             \* Return the live-source error.
          /\ UNCHANGED <<owner,window,writes>>     \* The rival gets neither the claim nor a new window.
\* Adopt without publishing a second copy of the existing bucket.
Bind == /\ ~Conflict /\ Adopt /\ refused'=FALSE    \* Metadata alone repairs the pre-upgrade target.
        /\ owner'=source /\ UNCHANGED window       \* Height, sum and count must stay as they were.
        /\ writes'=writes+(IF Mode="Rewrite" THEN 1 ELSE 0) \* Do not publish an identical commit.
\* A normal refresh publishes eligible samples once or leaves the old cursor alone.
Refresh == /\ ~Conflict /\ ~Adopt /\ refused'=FALSE \* Neither of the early returns applied.
           /\ LET publish == Samples # <<>> /\ (Mode # "Guard" \/ height < Tip) \* A replacement can start lower.
                  duplicate == phase="reopen" /\ Mode="Repeat" \* A replay must not write again.
              IN /\ height'=IF publish THEN Tip ELSE height \* The new position belongs to this source.
                 /\ total'=IF publish THEN (IF Samples[1]=80 THEN 80 ELSE 0) + (IF pair THEN 7 ELSE 0) ELSE total \* Sum fetched samples.
                 /\ count'=IF publish THEN Len(Samples) ELSE count \* Count each new sample once.
                 /\ owner'=IF publish /\ Mode # "Forget" THEN source ELSE owner \* Commit progress with the owner.
                 /\ writes'=writes+(IF publish \/ duplicate THEN 1 ELSE 0)+(IF Mode="Genesis" /\ Start=0 THEN 1 ELSE 0) \* Never replay the prefix.
\* Each completed refresh has exactly one outcome, including after reopen.
Next == /\ phase \in {"read","reopen"}             \* Stop after the two attempts.
        /\ (Refuse \/ Bind \/ Refresh)               \* Refuse, write metadata alone or process a window.
        /\ phase'=IF phase="read" THEN "reopen" ELSE "done" \* Persist the result across reopen.
        /\ UNCHANGED request                       \* The input did not change.

\* Judge ownership from the original claim, not the possibly overwritten metadata.
Rival == initial=1 /\ source=2 /\ 1 \in live       \* Two live documents claim one series.
\* A refusal or a fully covered replay never publishes; new samples publish exactly once.
INV_History == phase # "read" =>                   \* Inspect both attempts.
    /\ refused=Rival                               \* Only a live competitor is refused.
    /\ IF Rival \/ ~later THEN                       \* No new window is allowed.
           /\ window = <<old,old+10,1>> /\ writes=0 \* Even an identical rewrite would be visible.
           /\ owner=(IF initial=0 /\ source=1 THEN source ELSE initial) \* Adopt only the matching old history.
       ELSE /\ total=(IF pair THEN 87 ELSE 80) /\ count=(IF pair THEN 2 ELSE 1) \* All new samples survived.
            /\ height=Tip /\ owner=source /\ writes=1 \* One publication with durable progress.
Spec == Init /\ [][Next]_vars                       \* Waiting before or after a refresh has no effects.
=============================================================================
