---- MODULE SealedBlobRetry ----
\* The story. A client writes a large value into an encrypted field, and the
\* blocks of the write are signed by a signer outside the database. The value is
\* sealed under a key drawn at random, and the block names the sealed bytes. So
\* a value sealed a second time gives another block.
\*
\* The write runs in attempts. An attempt that finds no signature for its exact
\* block ends and asks for it. The signature is fetched outside the attempt, and
\* the next attempt runs. A storage conflict may end an attempt too.
\*
\* What must never happen: the signer is asked again and again for one write,
\* because every attempt seals the value anew and so shows it a block that
\* nobody signed yet. Such a write never commits.
\*
\* Code it models: crates/database/db/src/write/blob_cut.rs seal_and_cut and
\* Seals (the first seal of a request is kept in its memo, and every later
\* attempt takes it from there);
\* crates/database/db/src/write/autocommit/create.rs
\* create_many_with_resolved_inputs and update.rs
\* update_with_projected_resolved_inputs (the attempts of one request);
\* crates/database/db/src/block/builder/mod.rs (the signature asked for by the
\* exact bytes of the block).
EXTENDS Naturals
\* KeepSeal: a later attempt takes the seal the first one made (the GREEN rule).
CONSTANT KeepSeal
\* The switch is a plain yes or no.
ASSUME KeepSeal \in BOOLEAN
\* How many attempts and conflicts this bounded run looks at.
MaxAttempts == 5
\* The same for conflicts.
MaxConflicts == 2
\* seals: how many times the value was sealed. The newest seal has this number.
\* kept: the seal the memo holds, 0 for none.
\* signed: the seals whose block was signed.
\* asked: how many times the signer was asked.
\* wanted: the seal whose block waits for a signature, 0 for none.
\* attempts, conflicts: attempts begun, and those a conflict ended.
\* done: the write committed.
VARIABLES seals, kept, signed, asked, wanted, attempts, conflicts, done
\* Every variable, so a step that changes nothing can be named.
vars == <<seals, kept, signed, asked, wanted, attempts, conflicts, done>>
\* At the start nothing was sealed, signed or asked for.
Init == /\ seals = 0 /\ kept = 0 /\ signed = {} /\ asked = 0
        /\ wanted = 0 /\ attempts = 0 /\ conflicts = 0 /\ done = FALSE
\* The seal the next attempt works with: the kept one, or a new one.
Seal == IF KeepSeal /\ kept # 0 THEN kept ELSE seals + 1
\* What every attempt does first: it takes a seal, and the memo keeps the first.
TakeSeal == /\ ~done /\ wanted = 0 /\ attempts < MaxAttempts
            /\ attempts' = attempts + 1
            /\ seals' = IF Seal > seals THEN Seal ELSE seals
            /\ kept' = IF kept = 0 THEN Seal ELSE kept
\* The attempt finds the signature of its block and commits.
Commit == /\ TakeSeal /\ Seal \in signed /\ done' = TRUE
          /\ UNCHANGED <<signed, asked, wanted, conflicts>>
\* The attempt finds no signature for its block, so it ends asking for one.
Miss == /\ TakeSeal /\ Seal \notin signed /\ wanted' = Seal
        /\ UNCHANGED <<signed, asked, conflicts, done>>
\* Another write commits first, so the attempt ends and nothing is asked for.
Conflict == /\ TakeSeal /\ Seal \in signed /\ conflicts < MaxConflicts
            /\ conflicts' = conflicts + 1
            /\ UNCHANGED <<signed, asked, wanted, done>>
\* The signer signs the block that waits, outside any attempt.
Sign == /\ wanted # 0 /\ signed' = signed \cup {wanted} /\ wanted' = 0
        /\ asked' = asked + 1
        /\ UNCHANGED <<seals, kept, attempts, conflicts, done>>
\* One step is one of these.
Next == Commit \/ Miss \/ Conflict \/ Sign
\* The run starts at Init and takes such steps.
Spec == Init /\ [][Next]_vars
\* Every variable has a sensible value.
TypeOK == /\ seals \in 0..MaxAttempts /\ kept \in 0..MaxAttempts
          /\ signed \subseteq 1..MaxAttempts /\ asked \in 0..MaxAttempts
          /\ wanted \in 0..MaxAttempts /\ attempts \in 0..MaxAttempts
          /\ conflicts \in 0..MaxConflicts /\ done \in BOOLEAN
\* The signer is asked once for the block of one value.
INV_SignerAskedOnce == asked <= 1
\* One write seals its value once.
INV_SealedOnce == seals <= 1
\* Only the first attempt and those a conflict ended fail to commit, so a write
\* without conflicts is done by its second attempt.
INV_DoneByTheSecond == attempts >= 2 + conflicts => done \/ wanted # 0
====
