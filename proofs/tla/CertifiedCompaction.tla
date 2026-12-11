---- MODULE CertifiedCompaction ----
EXTENDS Naturals, TLC

CONSTANTS AllowOverwrite, AllowSkip, AllowPendingPrune, AllowResurrection, AllowWrongEpochParent, AllowExtraRetry
VARIABLES phase, live, active, proposed, parent, attempts, pending,
          epoch, retired, row, overwrite, skipped, prunedPending, skippedEpoch

vars == <<phase, live, active, proposed, parent, attempts, pending,
          epoch, retired, row, overwrite, skipped, prunedPending, skippedEpoch>>

Init ==
    /\ phase = "idle" /\ live = FALSE /\ active = 0
    /\ proposed = 0 /\ parent = 0 /\ attempts = 0 /\ pending = FALSE
    /\ epoch = 0 /\ retired = FALSE /\ row = TRUE
    /\ overwrite = FALSE /\ skipped = FALSE /\ prunedPending = FALSE
    /\ skippedEpoch = FALSE

Stage ==
    /\ phase = "idle" /\ (attempts < 2 \/ (AllowExtraRetry /\ attempts = 2))
    /\ \E cut \in 1..2, prior \in 0..1:
        /\ cut > active /\ prior < cut
        /\ proposed' = cut /\ parent' = prior
    /\ phase' = "staged" /\ attempts' = attempts + 1
    /\ UNCHANGED <<live, active, pending, epoch, retired, row,
                   overwrite, skipped, prunedPending, skippedEpoch>>

FetchHeads ==
    /\ phase = "staged" /\ phase' = "heads"
    /\ UNCHANGED <<live, active, proposed, parent, attempts, pending,
                   epoch, retired, row, overwrite, skipped, prunedPending, skippedEpoch>>

Retry ==
    /\ phase \in {"staged", "heads"} /\ phase' = "idle"
    /\ UNCHANGED <<live, active, proposed, parent, attempts, pending,
                   epoch, retired, row, overwrite, skipped, prunedPending, skippedEpoch>>

Install ==
    /\ phase = "heads"
    /\ ~live \/ AllowOverwrite
    /\ parent = active \/ AllowSkip
    /\ active' = proposed /\ phase' = "idle"
    /\ overwrite' = (overwrite \/ live)
    /\ skipped' = (skipped \/ (parent # active))
    /\ UNCHANGED <<live, proposed, parent, attempts, pending, epoch,
                   retired, row, prunedPending, skippedEpoch>>

BeginMerge ==
    /\ ~pending /\ pending' = TRUE
    /\ UNCHANGED <<phase, live, active, proposed, parent, attempts,
                   epoch, retired, row, overwrite, skipped, prunedPending, skippedEpoch>>

CommitMerge ==
    /\ pending /\ pending' = FALSE /\ live' = TRUE
    /\ IF ~retired \/ AllowResurrection THEN row' = TRUE ELSE row' = row
    /\ UNCHANGED <<phase, active, proposed, parent, attempts, epoch,
                   retired, overwrite, skipped, prunedPending, skippedEpoch>>

Prune ==
    /\ active > 0 /\ ~live /\ (~pending \/ AllowPendingPrune)
    /\ prunedPending' = (prunedPending \/ pending)
    /\ UNCHANGED <<phase, live, active, proposed, parent, attempts,
                   pending, epoch, retired, row, overwrite, skipped, skippedEpoch>>

Watermark ==
    /\ epoch < 2 /\ epoch' = epoch + 1
    /\ \E predecessor \in 0..epoch:
        /\ (predecessor = epoch \/ AllowWrongEpochParent)
        /\ skippedEpoch' = (skippedEpoch \/ predecessor # epoch)
    /\ retired' = TRUE /\ row' = FALSE
    /\ UNCHANGED <<phase, live, active, proposed, parent, attempts,
                   pending, overwrite, skipped, prunedPending>>

Next == Stage \/ FetchHeads \/ Retry \/ Install \/ BeginMerge
        \/ CommitMerge \/ Prune \/ Watermark

Spec == Init /\ [][Next]_vars

NoOverwrite == ~overwrite
NoSkippedCut == ~skipped
NoPendingPrune == ~prunedPending
NoResurrection == retired => ~row
NoSkippedEpoch == ~skippedEpoch
BoundedRetries == attempts <= 2
====
