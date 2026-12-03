----------------------- MODULE SelectedGraphqlOperation -----------------------
\* The CLI sends the operation named by the caller, not necessarily the first one.
\* If an answer is lost, a selected mutation must not be sent again as a read.
\* The in-process test client must give a selected mutation the actor's signer.
\* Models CLI HttpClient::graphql and integration-test Request::scope, both
\* calling query::selected_operation_is_mutation.

\* Each switch restores the former mistake in exactly one of the two clients.
CONSTANTS RetryUsesSelection, SigningUsesSelection
\* `first` and `selected` model a parsed document with possibly different kinds.
VARIABLES first, selected, stage, writeRequest, actorSigner

\* The named operation may be a query or a mutation, independently of the lead.
Kinds == {"query", "mutation"}

\* Start before the clients have chosen the retry and signing paths.
Init == /\ first \in Kinds
        /\ selected \in Kinds
        /\ stage = "ready"
        /\ writeRequest = FALSE
        /\ actorSigner = FALSE

\* Sending picks the retry policy; execution chooses the signing scope.
Send == /\ stage = "ready"
        /\ writeRequest' = ((IF RetryUsesSelection THEN selected ELSE first) = "mutation")
        /\ actorSigner' = ((IF SigningUsesSelection THEN selected ELSE first) = "mutation")
        /\ stage' = "sent"
        /\ UNCHANGED <<first, selected>>

\* With no answer, only a request classified as a read can be sent again.
LoseAnswer == /\ stage = "sent"
              /\ stage' = IF writeRequest THEN "settled" ELSE "replayed"
              /\ UNCHANGED <<first, selected, writeRequest, actorSigner>>

\* A settled run has no further work.
Finish == /\ stage \in {"settled", "replayed"}
          /\ UNCHANGED <<first, selected, stage, writeRequest, actorSigner>>

\* Run the three steps, allowing the client to pause between them.
Spec == Init /\ [][Send \/ LoseAnswer \/ Finish]_<<first, selected, stage, writeRequest, actorSigner>>

\* A lost answer cannot cause the CLI to send the selected mutation twice.
NoMutationReplay == stage = "replayed" => selected # "mutation"

\* A dispatched mutation uses the acting identity's signer, not the node's.
MutationUsesActor == stage # "ready" /\ selected = "mutation" => actorSigner
=============================================================================
