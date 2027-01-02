---- MODULE DagFetchFirstProgress ----
\* A source holds the root locally but stays silent about its missing child.
\* The fetcher tries a rooted request, then walks and rotates providers.
\* The last provider has the child. Time alone must not stop that rotation:
\* only an attempt that fetched something may give up its quantum.
\* Rust: dag_fetcher.rs fetch_dag_attempt and poll_fetch_blocks_rotating.
EXTENDS Naturals
\* WalkCut and RotationCut plant the two premature quantum checks.
CONSTANT Mode
\* These are the only variants of the first-progress guard.
ASSUME Mode \in {"Guarded", "WalkCut", "RotationCut"}
\* One unit is a short window; five units outlast the two-unit quantum.
VARIABLES window, phase, provider, elapsed, progressed
\* All the changing state, including the selected window length.
vars == <<window, phase, provider, elapsed, progressed>>
\* Check short and long windows; the local root counts as no new progress.
Init == /\ window \in {1, 5} /\ phase = "Rooted" /\ provider = 1
        /\ elapsed = 0 /\ progressed = FALSE
\* A silent rooted request spends its configured window but fetches nothing.
Rooted == /\ phase = "Rooted" /\ phase' = "Walk"
          /\ elapsed' = elapsed + window
          /\ UNCHANGED <<window, provider, progressed>>
\* The buggy walk guard preempts before any selective batch was tried.
Walk == /\ phase = "Walk"
        /\ phase' = IF Mode = "WalkCut" /\ elapsed >= 2
                       THEN "Stopped" ELSE "Rotate"
        /\ UNCHANGED <<window, provider, elapsed, progressed>>
\* A productive attempt may yield; RotationCut wrongly stops a silent one.
Cut == elapsed >= 2 /\ (progressed \/ Mode = "RotationCut")
\* Before the serving provider, a silent window advances to the next peer.
Rotate == /\ phase = "Rotate"
          /\ IF Cut
               THEN /\ phase' = "Stopped"
                    /\ UNCHANGED <<provider, elapsed, progressed>>
               ELSE IF provider < 3
                 THEN /\ provider' = provider + 1
                      /\ elapsed' = elapsed + window
                      /\ UNCHANGED <<phase, progressed>>
                 ELSE /\ phase' = "Done" /\ progressed' = TRUE
                      /\ UNCHANGED <<provider, elapsed>>
          /\ UNCHANGED window
\* Completion and a premature stop are terminal, so TLC sees their outcome.
Rest == /\ phase \in {"Done", "Stopped"} /\ UNCHANGED vars
\* Each step is the next operation of this one attempt.
Next == Rooted \/ Walk \/ Rotate \/ Rest
\* Promise: elapsed time cannot strand an attempt before its first progress.
INV_FirstProgress == phase # "Stopped" \/ progressed
\* Promise: a completed attempt actually reached the serving peer.
INV_Completed == phase # "Done" \/ (provider = 3 /\ progressed)
====
