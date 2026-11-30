----------------------------- MODULE BlockTransfer -----------------------------
\* The receiver has a permit for one fetch. The peer can offer a size,
\* send the next piece, or disappear. The receiver only publishes a
\* complete block whose bytes match the requested identifier.
\* The stream reads are bitswap/src/chunked.rs read and
\* p2p/src/sync/car/chunked.rs Reader::received and check_single_block.
\* CAR publication is in p2p/src/sync/coordinator/event_handler/car.rs
\* handle_car_fetch_response, which runs the document gate before storage.
EXTENDS Naturals
\* The model uses bytes as units and small numbers for the wire bounds.
CONSTANTS Cap, Frame, Block, Guard
\* Size is zero before admission. Held is the number of bytes retained.
\* Valid records whether all the retained bytes agree with the original.
\* Wanted says the offer names a CID in the outstanding request.
\* Last is the number of bytes in the most recently accepted piece.
VARIABLES size, held, valid, wanted, last, stored
\* These variables identify when nothing changed.
vars == <<size, held, valid, wanted, last, stored>>
\* No bytes or completed block exist when the fetch begins.
Init ==
    /\ size = 0
    /\ held = 0
    /\ valid = TRUE
    /\ wanted = FALSE
    /\ last = 0
    /\ stored = FALSE
\* A peer can declare the true size or an out-of-bounds size.
Offer ==
    /\ size = 0
    /\ \E n \in {Block, Cap + 1}, asked \in BOOLEAN:
        \* Reject a size over the cap before a payload can accumulate.
        /\ n <= Cap \/ Guard = "size"
        /\ size' = n
        \* The peer can name a requested block or an unrelated one.
        /\ wanted' = asked
    /\ UNCHANGED <<held, valid, last, stored>>
\* A piece must contribute exactly one frame or the final remainder.
Piece ==
    /\ size > held
    /\ ~stored
    /\ \E len \in 1..(Frame + 1), matches \in BOOLEAN:
        \* Reject payloads with the wrong length, including frame overflow.
        /\ len = (IF size - held < Frame THEN size - held ELSE Frame)
           \/ Guard = "frame"
        /\ held' = held + len
        /\ last' = len
        \* A piece can contain damaged or adversarial bytes.
        /\ valid' = (valid /\ matches)
    /\ UNCHANGED <<size, wanted, stored>>
\* Finishing checks both completeness and the CID of the result.
Publish ==
    /\ size > 0
    /\ held = size \/ Guard = "complete"
    /\ (valid /\ size = Block) \/ Guard = "cid"
    \* The outstanding fetch must be waiting for this block.
    /\ wanted \/ Guard = "wanted"
    /\ stored' = TRUE
    /\ UNCHANGED <<size, held, valid, wanted, last>>
\* A timeout or cancellation drops every unpublished byte.
Cancel ==
    /\ ~stored
    /\ size' = 0
    /\ held' = 0
    /\ valid' = TRUE
    /\ wanted' = FALSE
    /\ last' = 0
    /\ stored' = FALSE
\* A step can come from the peer, the receiver, or the attempt deadline.
Next == Offer \/ Piece \/ Publish \/ Cancel
\* Allow time to pass between steps.
Spec == Init /\ [][Next]_vars
\* The receiver never admits a declaration above its byte cap.
INV_Size == size <= Cap
\* An accepted piece never fills past the declaration.
INV_Frame == held <= size /\ last <= Frame
\* No prefix is published.
INV_Complete == stored => held = size
\* Published bytes agree with the requested identifier.
INV_Cid == stored => valid /\ size = Block
\* A block outside the outstanding request is never delivered.
INV_Solicited == stored => wanted
=============================================================================
