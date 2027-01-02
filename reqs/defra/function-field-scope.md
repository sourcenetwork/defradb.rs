# `defra.query.function.nac_scope`: Function selection preserves collection-scoped NAC

- **Parents:** ["defra.query.function.compute"]
- **Scenarios:** ["issues::t_3516::nac::a_collection_reader_computes_functions_without_a_node_wide_grant"]

A collection reader without node-wide `get-collection` can select, filter and
aggregate its function fields. The collection owner can filter updates on them,
including explicit transactions. Scoping retains the request's NAC backstop in
both preparation and execution. An undecided collection still fails with
`not authorized to perform operation. Permission: get-collection` before any
transform runs. Guest failures propagate without retrying the guest or replaying
its consumed input; the existing Lens sandbox limits are unchanged.

# `defra.query.function.stored_input`: Selecting a join does not change function input

- **Parents:** ["defra.query.function.compute"]
- **Scenarios:** ["issues::t_3516::projection::selecting_a_join_does_not_change_the_guest_input"]

For a policy-protected document, adding a relation selection or render-only
column does not change the document passed to its function transform. Row
reconstruction includes declared stored scalar and scalar-array fields,
including stored foreign-key fields, but excludes function fields, joined
relations and render-only aliases. The guest never reads rendered child arrays
as if they were part of the stored parent document.

# `defra.query.function.cid_alias`: Equivalent transform CID spellings resolve identically

- **Parents:** ["defra.query.function.compute"]
- **Scenarios:** ["issues::t_3516::cid::an_uppercase_base32_transform_resolves_its_registered_lens"]

SDL accepts the uppercase base32 spelling of a registered transform's CID,
stores its canonical spelling, and computes the field from that registered Lens.
The same binary CID never fails lookup merely because its accepted textual
representation differs. Invalid CID text retains the existing parse error.

# `defra.query.function.sandbox`: Function fields retain the Lens sandbox

- **Parents:** ["defra.query.function.compute"]
- **Scenarios:** ["issues::t_3516::sandbox::a_fuel_trap_does_not_commit_the_selected_update"]

A function transform that loops without reading another document fails with
`function field stalled failed: lens transform ran out of fuel for one document`.
A request that does not reference `stalled` still succeeds. Selecting it in an
update response fails before commit and leaves the document unchanged, including
inside an explicit transaction. The failed guest is not retried with weaker
limits or replayed through another execution backend.
