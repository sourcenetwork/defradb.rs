/-!
The CLI and the in-process test client need to know whether the operation the
caller selected is a mutation. A read can be retried after a lost answer; a
mutation needs the actor's signer and cannot be retried as a read. Here the
parser has already selected an operation; the TLA+ model checks the send order.
This models `query::selected_operation_is_mutation`, `HttpClient::graphql`, and
`Request::scope`. It does not prove the GraphQL parser's syntax rules.
-/

namespace SelectedGraphqlOperation

-- A successful selection says whether the selected operation is a mutation.
abbrev Selection := Option Bool

-- For unknown selection, a CLI request with an explicit name is treated as a write.
def cliWrite (selected : Selection) (hasName looksLikeMutation : Bool) : Bool :=
  selected.getD (hasName || looksLikeMutation)

-- The harness gives the actor's signer to a selected mutation.
def useActor (selected : Selection) (looksLikeMutation : Bool) : Bool :=
  selected.getD looksLikeMutation

-- A selected mutation is a write, regardless of its name or leading token.
theorem mutation_is_write (named leading : Bool) :
    cliWrite (some true) named leading = true := rfl

-- An unclassifiable named request cannot be retried under the read policy.
theorem unknown_named_is_write (leading : Bool) :
    cliWrite none true leading = true := rfl

-- A selected read is not a write, even when a preceding operation is a mutation.
theorem selected_read_is_not_write (named leading : Bool) :
    cliWrite (some false) named leading = false := rfl

-- The signing decision for a known operation agrees with its own kind.
theorem selected_signer (mutation leading : Bool) :
    useActor (some mutation) leading = mutation := rfl

end SelectedGraphqlOperation
