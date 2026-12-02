# `defra.write_validator`: An embedder's validator of local writes

- **Parents:** ["defra"]
- **Scenarios:** ["mutation::upsert::write_validator::a_write_validator_refuses_an_upsert_that_would_add", "mutation::upsert::write_validator::a_write_validator_refuses_an_upsert_that_would_update", "mutation::upsert::write_validator::a_write_validator_keeps_the_nodes_read_validator"]

An embedder may give a node a `query::access_hooks::WriteValidator` (`AccessHooks::with_write_validator`), asked `validate_write` for every local `add`, `update`, `upsert` and `delete` mutation a client sends, before ACP checks and before any block is built. `Err(message)` refuses the mutation with that message; `Ok(())` lets it run. An `upsert` is asked with both its `add` and its `update` input, whether its filter matches a document (the update arm) or not (the add arm), so a refusal blocks either arm and nothing is written. `truncate` is not a document write and is not asked: its whole-collection delete collects no document inputs a validator could judge (#3501).

# `defra.write_validator.once`: The validator is asked once per mutation

- **Parents:** ["defra.write_validator"]
- **Scenarios:** ["write_validation_once::a_write_validator_is_asked_once_per_mutation"]

An autocommit `add`, `update` (by DocID or by filter) or `delete` asks the write validator once, while the request is prepared, and runs with that approval: its first attempt finds the answer and does not end asking for it again. This holds per mutation: a request of several, such as two `add_Note`, or an `update_Note` and an `add_Note` the validator refuses, asks once for each. A refusal is asked once too and fails the mutation with the validator's message, such as `a note needs a body`. The validator is asked again only when the attempt's question differs from the one preparation asked: an update of a document created earlier in the same request (preparation does not know that document's ID yet, so the attempt asks with it), other target documents, or another collection version.
