---- MODULE StatementStream ----
\* A writer signs a promise about one position in one domain. Before letting anyone see it,
\* the honest writer records its choice on disk. A crash loses its draft. On restart it can
\* read the disk and publish the very same promise again. A cheater can promise rival things.
\* Two ordinary updates can also share a document parent and change different fields. Those
\* siblings have no protocol position. A second envelope around a promise adds no signature.
\* Only two signed promises with the same author, domain and position and different payloads
\* convict. Each node decides from its own evidence. Honest authors must stay clear, convictions
\* must last, and two nodes with equal evidence must agree regardless of delivery order.
\* Each receiver keeps the first two distinct bodies per admitted (author, domain, position).
\* This bounds entries per bucket. Total entries grow with positions; this gives no byte bound.
\* A deployment needs a retention window per domain. Pruning and late discovery are outside this model.
\* A statement is a replicated evidence document: a node that holds one hands it to a linked
\* neighbor, one document at a time, and there is no separate message that carries a proof.
\* On each fixed directed link a continuously useful delivery eventually runs (weak fairness).
\* That fairness stands for the explicit sync a node runs when it connects (the delivery
\* premise of proofs/tla/EpochLog.tla); replication alone does not promise it.
\* Raw delivery and signing may stop. Evidence only grows in this finite workload.
\* Even if each half starts at a different receiver, the whole component eventually convicts.
\* With two rival payloads everyone there gets the same pair. With three, receivers may fill
\* their buckets with different pairs and prove the same offense without retaining the same pair.
\* In proofs/lean/ProtocolStatement.lean, ProtocolStatement.Statement owns five fields: author,
\* epoch, domain, position and payload. One epoch is fixed here, so a statement below carries the
\* other four; other_epoch_is_no_fork in Lean owns what a different epoch means.
\* ProtocolStatement.IsFork and ProtocolStatement.forkProof own the fork test.
\* replay_is_no_fork rules out convicting on a repeated body,
\* other_position_is_no_fork and other_domain_is_no_fork separate streams, and
\* honest_author_is_never_forked assumes the durable choice exercised by the crash here.
\* DefraDB's signature boundary is verify_signature_data in
\* crates/database/db/src/merge/merge_handler/signature.rs and verified_signature_signer_did
\* in crates/database/db/src/block/verify.rs. The signer and signed fields are authentic.
\* Nobody can forge or clone the honest key or roll back its disk. Receivers retain evidence.
\* Rust does not implement this protocol yet. EpochLog owns consequences for membership
\* and certificates. Deterrence, document merge outcomes and cryptographic breaks are out of scope.
EXTENDS Naturals, FiniteSets, Sequences                                      \* Counts, finite sets and ordered pairs.

CONSTANTS Peers, Ingress, Variants,                                          \* Fixed links, outside contact points and rival payloads.
          DurableFirst, IgnoreEnvelope, StatementsOnly, RequireProof,        \* Signing, identity, document and accusation guards.
          RelayStatements, AdmitOnly, LimitTwo                               \* Delivery, admission and capacity guards.

\* The peer table names every receiver.
Nodes == DOMAIN Peers                                                        \* Each row lists one receiver's neighbors.
\* Only these keys can occupy evidence storage.
Admitted == {"writer", "cheater"}                                            \* The outsider also has a real signing key.
\* Include the outside signer when checking soundness and agreement.
Authors == Admitted \cup {"outsider"}                                        \* Anyone whose signature might arrive.
\* The writer visits two positions and repeats the first position number in another domain.
Slots == << <<1,1>>, <<1,2>>, <<2,1>> >>                                     \* Each pair gives a domain and a position.
\* Links are fixed and undirected; node one receives the writer's originals.
ASSUME /\ 1 \in Ingress /\ Ingress \subseteq Nodes                           \* Outside messages enter only at these nodes.
       /\ \A n \in Nodes : Peers[n] \subseteq Nodes \ {n}                    \* A link goes to a different receiver.
       /\ \A n \in Nodes : \A m \in Peers[n] : n \in Peers[m]                \* Both peers can send evidence.
       /\ Variants \in Nat /\ Variants >= 2                                  \* At least two rivals can actually be signed.

\* A signature authenticates precisely this Lean statement.
Statement(a, k, p) == [author |-> a, domain |-> k[1], position |-> k[2], payload |-> p] \* Envelope bytes are separate.
\* These are all statements the finite workload can sign.
Possible == {Statement("writer", Slots[1], p) : p \in 1..2}                  \* The contested request has two drafts.
            \cup {Statement("writer", Slots[i], 2) : i \in 2..Len(Slots)}    \* The other two requests carry the second payload.
            \cup {Statement("cheater", Slots[1], p) : p \in 1..Variants}     \* The cheater controls its own key.
            \cup {Statement("outsider", Slots[1], 1)}                        \* An authenticated, unadmitted submission.
\* Comparing places includes the signer as well as its stream coordinates.
SamePlace(s,t) == s.author = t.author /\ s.domain = t.domain /\ s.position = t.position \* One reservation key.
\* The only valid fork is Lean's IsFork, independent of every guard.
IsFork(s,t) == SamePlace(s,t) /\ s.payload # t.payload                       \* The author promised different contents.
\* Two different envelopes may contain exactly the same signed body.
Envelope(s,w) == [body |-> s, wrap |-> w]                                    \* The wrapper is unsigned.
\* Ordinary writes by this author have a common document and parent but touch different fields.
Sibling(i) == [author |-> "writer", doc |-> 1, parent |-> 0, field |-> i]    \* Neither update names the other as parent.
\* Extract the distinct signed statements a receiver actually holds.
Bodies(e) == {v.body : v \in e.signed}                                       \* Changing a wrapper cannot change this set.
\* A real proof is local possession of both halves.
HasProof(e,a) == \E s,t \in Bodies(e) : s.author = a /\ IsFork(s,t)          \* The independent soundness oracle.
\* A receiver decides from the contents of its store, including any wrongly accepted evidence.
Convicts(e,a) ==                                                             \* There is no remembered verdict.
    (\E x,y \in e.signed : /\ x.body.author = a /\ SamePlace(x.body,y.body)  \* Both messages refer to this author's place.
                           /\ IF IgnoreEnvelope THEN x.body.payload # y.body.payload \* Compare the signed choices.
                              ELSE x # y)                                    \* RED counts a new wrapper.
    \/ (a = "writer" /\ {Sibling(1),Sibling(2)} \subseteq e.writes)          \* RED mistook two sibling updates for evidence.
    \/ a \in e.rumors                                                        \* RED kept an unsupported accusation.

\* Keep the first actual envelope for each body so different delivery histories remain observable.
Keep(v,s,w) ==                                                               \* v holds the envelopes already retained.
    IF (AdmitOnly /\ s.author \notin Admitted)                               \* Discard submissions outside this audience.
       \/ (IgnoreEnvelope /\ \E x \in v : x.body = s)                         \* A new wrapper adds no new signed statement.
       \/ (LimitTwo /\ Cardinality({x \in v : SamePlace(x.body,s)}) >= 2)    \* Preserve the first two messages in a full bucket.
    THEN v ELSE v \cup {Envelope(s,w)}                                      \* Preserve the wrapper that actually arrived.

VARIABLES step, phase, draft, disk, wire, replayed, documents, held          \* Writer, public traffic, replay witness and local stores.
\* Group the state so actions can say what they leave alone.
writer == <<step, phase, draft, disk, replayed, documents>>                  \* Only the writer changes these.
\* A behavior records changes to these values.
vars == <<writer, wire, held>>                                               \* There is no global verdict.
\* A new receiver has no statements, misclassified writes or hearsay.
Empty == [signed |-> {}, writes |-> {}, rumors |-> {}]                       \* The last two sets stay empty in GREEN.
\* Everyone starts before the first publication.
Init == /\ step = 1 /\ phase = "choose" /\ draft = 0                         \* Zero means no payload in memory.
        /\ disk = {} /\ wire = {} /\ replayed = FALSE /\ documents = {}      \* No reservations, observations or repeat send yet.
        /\ held = [n \in Nodes |-> Empty]                                    \* Each receiver has its own store.

\* Recover or choose the payload for the next scheduled position.
Choose == /\ phase \in {"choose","down"} /\ step <= Len(Slots)               \* A down writer restarts here.
          /\ \E p \in (IF step = 1 THEN 1..2 ELSE {2}) :                     \* The contested request has two legal drafts.
                /\ \A s \in disk : SamePlace(s,Statement("writer",Slots[step],p)) \* Find any reservation for this request.
                                    => s.payload = p                         \* Obey its saved choice.
                /\ draft' = p                                                \* Restore the durable value or hold a new choice in memory.
          /\ phase' = "ready" /\ UNCHANGED <<step,disk,wire,replayed,documents,held>> \* No signature has left the writer.
\* Force a reservation to disk independently of the send, leaving a crash point between them.
Reserve == /\ phase = "ready"                                                \* The writer has a draft.
           /\ disk' = disk \cup {Statement("writer", Slots[step], draft)}    \* This choice survives a crash.
           /\ UNCHANGED <<step,phase,draft,wire,replayed,documents,held>>    \* The outside world sees nothing.
\* Publish the prepared signed statement to the first receiver and the observer of the wire.
Publish == /\ phase = "ready"                                                \* This is the only way to sign as the writer.
           /\ LET s == Statement("writer", Slots[step], draft)               \* Sign these four fields.
              IN /\ DurableFirst => s \in disk                               \* RED permits send before persistence.
                 /\ wire' = wire \cup {s}                                    \* The keyless observer can now copy it.
                 /\ replayed' = (replayed \/ s \in wire)                     \* A second send at this step requires a restart.
                 /\ held' = [held EXCEPT ![1].signed = Keep(@,s,0)]          \* Deliver the original envelope at home.
           /\ phase' = "sent" /\ UNCHANGED <<step,draft,disk,documents>>     \* The volatile draft can still be lost.
\* Stop after choosing, reserving or sending; lose the draft and keep the disk.
Crash == /\ phase \in {"ready","sent"} /\ phase' = "down" /\ draft' = 0      \* Recovery must read the reservation again.
         /\ UNCHANGED <<step,disk,wire,replayed,documents,held>>             \* Past publications remain visible.
\* Complete this request; recovery before completion retries the same caller-supplied place.
Advance == /\ phase = "sent" /\ step' = step + 1 /\ draft' = 0               \* Start the next request.
           /\ phase' = IF step = Len(Slots) THEN "write" ELSE "choose"       \* Two ordinary writes follow the signed workload.
           /\ UNCHANGED <<disk,wire,replayed,documents,held>>                \* Completion does not retract a statement.
\* Commit one ordinary sibling at the home node.
Write == /\ phase = "write"                                                  \* The two commits share the same parent by construction.
         /\ LET b == Sibling(step - Len(Slots))                              \* First one field, then the other.
            IN /\ documents' = documents \cup {b}                            \* This is a committed document block even in GREEN.
               /\ held' = [held EXCEPT ![1].writes = IF StatementsOnly THEN @ ELSE @ \cup {b}] \* RED feeds them to the fork detector.
         /\ step' = step + 1 /\ phase' = IF step = Len(Slots)+1 THEN "write" ELSE "done" \* Record that this commit occurred.
         /\ UNCHANGED <<draft,disk,wire,replayed>>                           \* Document writes never acquire a protocol position.

\* An outsider or cheater signs its own statement and shows it to an ingress node of its choice.
Show(n,s) == /\ s.author # "writer"                                          \* No attacker has the honest signing key.
             /\ wire' = wire \cup {s}                                        \* Anyone observing public traffic learns the body.
             /\ held' = [held EXCEPT ![n].signed = Keep(@,s,0)]              \* Authentication alone does not imply admission.
             /\ UNCHANGED writer                                             \* The honest signer is independent.
\* A keyless observer can put any previously observed signed statement into the other envelope.
Rewrap(n) == /\ \E s \in wire :                                               \* Choose a body already published.
                  held' = [held EXCEPT ![n].signed = Keep(@,s,1)]             \* Replay cannot alter any signed field.
             /\ UNCHANGED <<writer,wire>>                                     \* No signing action occurred.
\* Check the attachment at the receiver, including the identity named by the speaker.
ValidAccusation(a,packet) ==                                                 \* All received bodies are already signature-verified.
    IF Len(packet) = 2                                                       \* The message must carry exactly two statements.
    THEN packet[1].author = a /\ IsFork(packet[1],packet[2])                 \* The signed pair must prove the actual charge.
    ELSE FALSE                                                               \* An empty attachment proves nothing.
\* Every accusation goes through this receiving rule. Only bare ones arrive here: pairs come as documents.
Hear(e,a,packet) ==                                                          \* Change only what the receiver holds.
    IF ValidAccusation(a,packet)                                             \* Locally verify before filing either half.
    THEN [e EXCEPT !.signed = Keep(Keep(@,packet[1],0),packet[2],0)]         \* Both halves use the same admission and capacity tests.
    ELSE IF RequireProof THEN e ELSE [e EXCEPT !.rumors = @ \cup {a}]        \* RED files a claim with no proof.
\* A malicious speaker accuses the honest writer with an empty attachment.
HearEmpty(n) == /\ held' = [held EXCEPT ![n] = Hear(@,"writer",<<>>)]        \* The packet contains zero statements.
                /\ UNCHANGED <<writer,wire>>                                 \* Hearsay cannot create a signed statement.
\* A holder hands one signed body to a neighbor, as replication hands over one evidence document.
Relay(n,m) == /\ RelayStatements                                              \* RED strands split evidence by disabling single sends.
              /\ \E s \in Bodies(held[n]) :                                   \* Only send what this neighbor actually holds.
                    /\ LET v == Keep(held[m].signed,s,0)                      \* Apply the receiver's ordinary receipt rule.
                       IN /\ v # held[m].signed                               \* A useful delivery adds one entry.
                          /\ held' = [held EXCEPT ![m].signed = v]            \* Forward the body in the ordinary wrapper.
              /\ UNCHANGED <<writer,wire>>                                    \* No help from an outside signer is needed.
\* Writers, observers and every eligible link may act in any order.
Next == \/ Choose \/ Reserve \/ Publish \/ Crash \/ Advance \/ Write         \* Local signer and document actions.
        \/ \E n \in Ingress : \E s \in Possible : Show(n,s)                  \* Outside signers choose what to reveal.
        \/ \E n \in Ingress : Rewrap(n)                                      \* The observer can replay any release.
        \/ \E n \in Ingress : HearEmpty(n)                                   \* A bare accusation can arrive before any evidence.
        \/ \E n \in Nodes : \E m \in Peers[n] : Relay(n,m)                   \* Evidence documents follow the links.
\* Weak fairness applies to useful deliveries of one statement on each directed link.
Spec == Init /\ [][Next]_vars /\ \A n \in Nodes : \A m \in Peers[n] :         \* The outside observer owes no more deliveries.
    WF_vars(Relay(n,m))                                                       \* A continuously useful delivery eventually runs.

\* Check the types, including that every retained signature really left its signer.
TypeOK == /\ step \in 1..(Len(Slots)+3) /\ draft \in 0..2 /\ replayed \in BOOLEAN \* Valid writer state.
          /\ phase \in {"choose","ready","sent","down","write","done"}       \* Valid stages.
          /\ disk \subseteq {s \in Possible : s.author = "writer"} /\ wire \subseteq Possible \* Real reservations and releases.
          /\ documents \subseteq {Sibling(1),Sibling(2)}                     \* Both signed disjoint-field updates are ordinary blocks.
          /\ DOMAIN held = Nodes /\ \A n \in Nodes :                         \* Every receiver keeps a local store.
                /\ \A x \in held[n].signed : x.body \in wire /\ x.wrap \in 0..1 \* No invented signed body.
                /\ held[n].writes \subseteq {Sibling(1),Sibling(2)}          \* Only the modeled document siblings.
                /\ held[n].rumors \subseteq {"writer"}                       \* Only the modeled unsupported claim.
\* Even an honest signer that signs, crashes, retries and commits siblings remains clear.
HonestClear == \A n \in Nodes : ~Convicts(held[n],"writer")                  \* At every receiver.
\* Each convicted author has a genuine local two-statement Lean fork proof.
ProofRequired == \A n \in Nodes : \A a \in Authors : Convicts(held[n],a) => HasProof(held[n],a) \* Check the independent rule.
\* A single transition can never retract a conviction.
ConvictionsLast == [][\A n \in Nodes : \A a \in Authors :                    \* Compare each receiver and author across one step.
                         Convicts(held[n],a) => Convicts(held'[n],a)]_vars   \* A conviction must still hold afterward.
\* Count payload choices at each signed coordinate without calling the receiver's comparison or fork test.
ExpectedVerdict(bs,a) == \E s \in bs :                                         \* Try each coordinate present in the shared bodies.
    LET bucket == {b \in bs : b.author = a /\ b.domain = s.domain             \* Group this author's statements by domain
                                           /\ b.position = s.position}        \* and position.
    IN Cardinality({b.payload : b \in bucket}) >= 2                           \* Count distinct signed choices there.
\* Two different receivers with the same bodies must both convict exactly the authors those bodies implicate.
BodyVerdicts == \A n \in Nodes : \A m \in Nodes \ {n} :                       \* The stores come from independent deliveries.
    Bodies(held[n]) = Bodies(held[m]) =>                                      \* Wrappers and arrival order can differ.
        \A a \in Authors : LET expected == ExpectedVerdict(Bodies(held[n]),a) \* Read the shared bodies independently.
                           IN /\ Convicts(held[n],a) = expected               \* Check the first receiver's verdict.
                              /\ Convicts(held[m],a) = expected               \* Check the second receiver's verdict.
\* Bound the whole store, admission and each individual bucket independently.
StorageBound == \A n \in Nodes :                                             \* Apply the limit separately at every receiver.
    /\ held[n].writes = {} /\ held[n].rumors = {}                            \* Only signed statements occupy evidence storage.
    /\ Cardinality(held[n].signed) <= 2 * Cardinality(Admitted) * Len(Slots) \* At most two entries per admitted key and place.
    /\ \A x \in held[n].signed :                                             \* Count physical entries, including duplicate wrappers.
          /\ x.body.author \in Admitted                                      \* Outside keys consume no space.
          /\ Cardinality({y \in held[n].signed : SamePlace(x.body,y.body)}) <= 2 \* No bucket can exceed two.

\* Follow the fixed links one hop at a time.
RECURSIVE Reach(_,_)                                                         \* Recursion stops when the hop budget reaches zero.
\* Find every node within k hops of n, including n itself.
Reach(n,k) == IF k = 0 THEN {n} ELSE                                         \* A zero-hop path stays here.
              LET near == Reach(n,k-1) IN near \cup UNION {Peers[m] : m \in near} \* Add every next neighbor.
\* A receiver holds some valid pair for this particular author, domain and position.
ProvesPlace(e,s) == \E x,y \in Bodies(e) : SamePlace(x,s) /\ IsFork(x,y)     \* Different pairs can prove the same offense.
\* Pool bodies only for the liveness test. Every sender and every verdict still uses its local store.
CaughtUp(exact) == \A n \in Nodes :                                           \* Check the component containing this receiver.
    LET component == Reach(n,Cardinality(Nodes)-1)                            \* Every simple path fits this many hops.
        seen == UNION {Bodies(held[m]) : m \in component}                     \* The halves can be at different receivers.
    IN \A s,t \in seen : IsFork(s,t) =>                                       \* The component collectively holds a fork.
        IF exact THEN {s,t} \subseteq Bodies(held[n])                         \* This receiver eventually holds those two statements.
        ELSE Convicts(held[n],s.author) /\ ProvesPlace(held[n],s)             \* Convict locally for this offense, possibly with another pair.
\* Once both bodies are anywhere in a component they must eventually reach every receiver there.
ExactProofSpreads == []<>CaughtUp(TRUE)                                       \* Bodies persist, so an outstanding pair remains owed.
\* Every fork present across a component eventually results in conviction throughout that component.
ForkSpreads == []<>CaughtUp(FALSE)                                            \* Finitely many permanent bodies let all obligations catch up together.
=============================================================================
