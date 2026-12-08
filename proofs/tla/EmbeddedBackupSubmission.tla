---- MODULE EmbeddedBackupSubmission ----
\* A device chooses a route. A handover can happen before the receiving
\* device handles the message. A send and a reply can also be lost.
CONSTANT CheckTerm, PreserveWire, WaitForProof
\* Term 2 is reserved here as the empty flight marker. Only terms 0 and 1
\* can be held by a device in the modeled handover.
VARIABLES term, known, flight, accepted, proof, owed, wrongTerm, changedWire
vars == <<term, known, flight, accepted, proof, owed, wrongTerm, changedWire>>

Init == /\ term = 0 /\ known = 0 /\ flight = 2
        /\ accepted = FALSE /\ proof = FALSE /\ owed = TRUE
        /\ wrongTerm = FALSE /\ changedWire = FALSE

Learn == /\ known' = term
         /\ UNCHANGED <<term, flight, accepted, proof, owed, wrongTerm, changedWire>>

Switch == /\ term = 0 /\ term' = 1
          /\ UNCHANGED <<known, flight, accepted, proof, owed, wrongTerm, changedWire>>

Send == /\ flight = 2 /\ owed /\ ~proof /\ flight' = known
        /\ changedWire' = ~PreserveWire
        /\ UNCHANGED <<term, known, accepted, proof, owed, wrongTerm>>

Lose == /\ flight # 2 /\ flight' = 2
        /\ UNCHANGED <<term, known, accepted, proof, owed, wrongTerm, changedWire>>

Receive == /\ flight # 2 /\ (flight = term \/ ~CheckTerm)
           /\ flight' = 2 /\ accepted' = TRUE /\ wrongTerm' = (flight # term)
           /\ owed' = WaitForProof
           /\ UNCHANGED <<term, known, proof, changedWire>>

Verify == /\ accepted /\ proof' = TRUE /\ owed' = FALSE
          /\ UNCHANGED <<term, known, flight, accepted, wrongTerm, changedWire>>

Spec == Init /\ [][Learn \/ Switch \/ Send \/ Lose \/ Receive \/ Verify]_vars
ReceiverFencesOldTerm == ~wrongTerm
SenderKeepsWire == ~changedWire
UnverifiedStillOwed == ~proof => owed
====
