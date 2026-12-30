# `defra.query.date`: Calculating with dates in a query

- **Parents:** ["defra"]

A query measures the time between two `DateTime` values of one document, and finds the earliest and latest date of a set of documents, without returning the documents to the caller. Go has neither, so both are additions of our own (#4892).

The examples below use `WorkItem { title: String kind: String points: Int createdAt: DateTime closedAt: DateTime }` and three documents:

|title|kind|createdAt|closedAt|
|---|---|---|---|
|`a`|`bug`|`2026-11-01T00:00:00Z`|`2026-11-03T12:00:00Z`|
|`b`|`bug`|`2026-11-01T02:00:00+02:00`|`2026-11-02T00:00:00Z`|
|`c`|`task`|`2026-11-05T00:00:00Z`|not set|

# `defra.query.date.duration`: The time between two dates of a document

- **Parents:** ["defra.query.date"]

A duration is written with three parts, all required: `from`, `to` and `unit`. `from` and `to` each name a `DateTime` field of the document or are `UTC_NOW`. `unit` is `SECONDS`, `MINUTES`, `HOURS` or `DAYS`.

# `defra.query.date.duration.value`: `DURATION` returns a document's duration

- **Parents:** ["defra.query.date.duration"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_is_a_float_or_null"]

`WorkItem { title days: DURATION(from: createdAt, to: closedAt, unit: DAYS) }` returns `2.5` for `a`, `1` for `b` and `null` for `c`. The result is a Float, or `null` when either date is null.

# `defra.query.date.duration.relation`: `DURATION` inside a relation's selection

- **Parents:** ["defra.query.date.duration"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_is_selected_on_the_documents_of_a_relation"]

`Project(order: {name: ASC}) { name items(order: {title: ASC}) { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }` returns `2.5` and `1` for the items of the first project and `null` for the item of the second. Both dates belong to the related document.

# `defra.query.date.duration.group`: `DURATION` inside `GROUP` is refused

- **Parents:** ["defra.query.date.duration"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_inside_a_group_is_refused"]

`WorkItem(groupBy: [kind]) { kind GROUP { title d: DURATION(from: createdAt, to: closedAt, unit: DAYS) } }` fails with `DURATION is not available inside GROUP: aggregate it`. A duration of the documents of a group is asked for by aggregating it: `AVG(GROUP: {duration: {from: createdAt, to: closedAt, unit: DAYS}})`.

# `defra.query.date.duration.moments`: A duration measures moments, not calendar days

- **Parents:** ["defra.query.date.duration"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_in_each_unit", "query::simple::with_date_maths::a_duration_is_negative_when_to_is_earlier", "query::simple::with_date_maths::a_duration_counts_fractions_of_a_second_and_offsets"]

The two dates are compared as moments, whatever UTC offset each was written with, and fractions of a second count. A day is always 24 hours. With `unit: HOURS` the documents above give `60` and `24`; with `MINUTES`, `3600` and `1440`; with `SECONDS`, `216000` and `86400`. When `to` is earlier than `from` the result is negative: `DURATION(from: closedAt, to: createdAt, unit: DAYS)` returns `-2.5` for `a`.

# `defra.query.date.duration.now`: `UTC_NOW` measures up to the time of the request

- **Parents:** ["defra.query.date.duration"]
- **Scenarios:** ["query::simple::with_date_maths::utc_now_is_one_moment_in_a_request", "query::simple::with_date_maths::utc_now_is_the_request_time_even_for_a_field_of_that_name", "query::simple::with_date_maths_paths::every_utc_now_of_a_request_in_a_transaction_is_the_same_moment"]

`DURATION(from: createdAt, to: UTC_NOW, unit: DAYS)` returns the document's age. Every `UTC_NOW` in one request is the same moment, so two documents created at the same moment have the same age, and two aliased durations in one request agree. `UTC_NOW` always means the time of the request, even when the collection has a field of that name. That holds on every path a query takes, a request in a transaction and one that selects several roots included: every root of a request, and every `UTC_NOW` in it, measures up to the same moment.

# `defra.query.date.duration.filter_order`: Filtering and ordering by a duration

- **Parents:** ["defra.query.date.duration"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_is_filtered_through_its_alias", "query::simple::with_date_maths::a_duration_is_ordered_with_null_first_and_limited_after"]

A selected duration is filtered and ordered through `_alias`, as `SIMILARITY` is. `WorkItem(filter: {_alias: {days: {_gt: 2}}}) { title days: DURATION(from: createdAt, to: closedAt, unit: DAYS) }` returns only `a`. `order: {_alias: {days: ASC}}` returns `c`, `b`, `a`: a null duration sorts before every number, and matches no `_gt`, `_geq`, `_lt` or `_leq`. A `limit` applies after both.

# `defra.query.date.duration.invalid`: A duration that names no date is refused

- **Parents:** ["defra.query.date.duration"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_that_names_no_date_is_refused", "query::simple::with_date_maths::a_duration_with_an_unknown_or_missing_argument_is_refused", "query::simple::with_date_maths_paths::a_bare_duration_is_refused_alike_in_a_relation_and_at_the_top"]

A name that isn't a `DateTime` field of the collection fails with `Argument "to" has invalid value title.\nExpected type "WorkItemDurationArg", found title.`, and an unknown unit with `Argument "unit" has invalid value MONTHS.\nExpected type "DurationUnit", found MONTHS.`. A missing part fails with `Field "DURATION" argument "unit" of type "DurationUnit!" is required but not provided.`, naming `from` or `to` of type `WorkItemDurationArg!` in the same words when that is the part left out; asking for `DURATION` with no arguments fails as a missing `from` does. An argument other than `from`, `to` and `unit` fails with `Unknown argument "since" on field "DURATION" of type "WorkItem".`. No documents are returned.

# `defra.query.date.aggregate`: Durations in aggregates

- **Parents:** ["defra.query.date"]

`AVG`, `SUM`, `MIN` and `MAX` take `duration: {from, to, unit}` wherever they take `field` for the documents of a collection, a group or a one-to-many relation.

# `defra.query.date.aggregate.top_level`: Aggregating a duration over a collection

- **Parents:** ["defra.query.date.aggregate"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_is_aggregated_over_a_collection", "query::simple::with_date_maths::an_aggregate_of_a_duration_reads_the_documents_the_selector_chooses", "query::simple::with_date_maths_paths::a_variable_stands_for_the_duration_of_an_aggregate"]

`AVG(WorkItem: {duration: {from: createdAt, to: closedAt, unit: DAYS}, filter: {kind: {_eq: "bug"}}})` returns `1.75`. `SUM` returns `3.5`, `MIN` returns `1` and `MAX` returns `2.5`. `filter`, `order`, `limit` and `offset` choose the documents the aggregate reads. A top-level aggregate of a `field` does not apply `order`, `limit` and `offset` today; a duration, `EARLIEST` and `LATEST` do. The `duration` may be a variable, `AVG(WorkItem: {duration: $span})`, which stands for the whole `{from, to, unit}` object.

# `defra.query.date.aggregate.group`: Aggregating a duration over each group

- **Parents:** ["defra.query.date.aggregate"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_is_aggregated_over_a_group", "query::simple::with_date_maths_paths::a_group_aggregate_filters_by_a_field_it_does_not_select", "query::simple::with_date_maths_paths::a_group_aggregate_orders_before_its_limit", "query::simple::with_date_maths_paths::a_duration_is_aggregated_over_the_groups_of_a_group", "query::simple::with_date_maths_paths::a_date_calculation_in_the_groups_of_a_relation_is_refused", "query::simple::with_date_maths_names::a_group_aggregate_orders_by_the_field_an_alias_shadows", "query::simple::with_date_maths_names::a_part_of_the_groups_of_a_group_is_refused"]

`WorkItem(groupBy: [kind]) { kind days: AVG(GROUP: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) }` returns `1.75` for `bug` and `0` for `task`. The groups can be filtered and ordered through `_alias: {days: ...}`.

The `filter` and `order` of the aggregate's own selector may name a field the query does not select: `AVG(GROUP: {duration: {...}, filter: {title: {_eq: "a"}}})` reads only the documents titled `a`, whether or not `title` is selected. The group's documents are ordered before `limit` and `offset` choose among them, so `order: {title: DESC}, limit: 1` reads the last document by title. A `GROUP(groupBy: [title])` inside a group takes the same aggregates, and each inner group reads its own documents. A `filter`, `order`, `limit` or `offset` in such an inner calculation fails with `a filter, order, limit or offset is not available in a date calculation over the groups of a GROUP`. `order` names a field of the documents, even when another selection has that name as its alias.

`groupBy` inside a relation's selection (`Project { items(groupBy: [kind]) { kind d: AVG(GROUP: {duration: {...}}) } }`) does not calculate with dates: it fails with `a date calculation is not available in the groups of a relation's selection: group the related collection itself`.

# `defra.query.date.aggregate.relation`: Aggregating a duration over related documents

- **Parents:** ["defra.query.date.aggregate"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_is_aggregated_over_a_relation"]

With `Project { name: String items: [WorkItem] }`, `Project { name days: AVG(items: {duration: {from: createdAt, to: closedAt, unit: DAYS}}) }` returns each project's average over its own items. Both dates belong to the related document.

# `defra.query.date.aggregate.nulls`: A document with a missing date is left out

- **Parents:** ["defra.query.date.aggregate"]
- **Scenarios:** ["query::simple::with_date_maths::a_null_duration_counts_neither_in_the_total_nor_the_count", "query::simple::with_date_maths::an_aggregate_of_a_duration_over_no_documents", "query::simple::with_date_maths::a_limit_counts_a_null_duration_as_a_document", "query::simple::with_date_maths_paths::an_average_of_a_duration_does_not_lend_its_rows_to_another_aggregate"]

A document whose duration is null counts neither in the total nor in the number of documents, so `AVG` over all three documents returns `1.75`, not `1.1667`. When no document has a duration, `AVG` and `SUM` return `0` and `MIN` and `MAX` return `null`, as they do for a number field (`go.query.simple.aggregate.average`, `go.query.simple.aggregate.min-max`).

A `limit` chooses documents first, and a document whose duration or date is null is one it may choose, as a document whose `field` is null is, except in an `AVG` of a `field` over a group or a relation, which leaves it out first (`defra.query.simple.group.aggregate.nulls`). So with the documents `x1` (no `closedAt`), `x2` (one day) and `x3` (three days) in name order, `limit: 1` makes `AVG` and `SUM` over a group, a collection or a relation read `x1` and return `0`, and `MIN`, `MAX`, `EARLIEST` and `LATEST` return `null`. The one exception is `AVG` over a relation, which leaves null durations out before the `limit`, as `AVG` of a `field` does there: it returns `1`.

One query holds an `AVG` of a duration and another aggregate over the same relation, so a `COUNT` or an `AVG` of a `field` gives the same value it gives alone: the average that leaves null durations out does not lend its rows to them, nor they theirs.

# `defra.query.date.aggregate.invalid`: An aggregate takes a field or a duration

- **Parents:** ["defra.query.date.aggregate"]
- **Scenarios:** ["query::simple::with_date_maths::an_aggregate_takes_a_field_or_a_duration", "query::simple::with_date_maths::an_aggregate_duration_with_an_unknown_or_missing_part_is_refused"]

Giving both fails with `aggregate takes either field or duration, not both. Target: WorkItem`. Giving neither fails as a missing `field` does (`defra.query.aggregate.selector-validation`). An argument other than `from`, `to` and `unit` inside `duration` fails with `Argument "WorkItem" has invalid value {duration: {from: createdAt, since: createdAt, to: closedAt, unit: DAYS}}.\nIn field "duration": In field "since": Unknown field.`, and a missing part with `Argument "WorkItem" has invalid value {duration: {from: createdAt, unit: DAYS}}.\nIn field "duration": In field "to": Expected "WorkItemDurationArg!", found null.`. `EARLIEST` and `LATEST` of a field that isn't a `DateTime` fail with `Argument "WorkItem" has invalid value {field: title}.\nIn field "field": Expected type "WorkItemDateFieldsArg", found title.`. A name that isn't a `DateTime` field fails with `Argument "WorkItem" has invalid value {duration: {from: createdAt, to: title, unit: DAYS}}.\nIn field "duration": In field "to": Expected type "WorkItemDurationArg", found title.`.

# `defra.query.date.aggregate.access`: An aggregate covers only documents the reader may see

- **Parents:** ["defra.query.date.aggregate"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_aggregate_covers_only_the_documents_the_reader_may_read", "query::simple::with_date_maths::the_earliest_and_latest_cover_only_the_documents_the_reader_may_read", "query::simple::with_date_maths_paths::a_duration_of_a_relation_is_measured_only_on_the_documents_the_reader_may_read"]

On a collection under a policy, a duration aggregate, `EARLIEST` and `LATEST` return the result of the documents the reader may read, at the top level, in a group and over a relation. A reader who may read only `b` gets `1` from the average above, and nothing in the answer or its errors shows that `a` exists.

# `defra.query.date.earliest_latest`: `EARLIEST` and `LATEST`

- **Parents:** ["defra.query.date"]
- **Scenarios:** ["query::simple::with_date_maths::the_earliest_and_latest_date_of_a_collection", "query::simple::with_date_maths::the_earliest_and_latest_date_of_a_group_and_a_relation", "query::simple::with_date_maths::a_date_extreme_of_a_field_that_is_no_date_is_refused", "query::simple::with_date_maths::equal_moments_written_differently_give_the_text_that_sorts_first", "query::simple::with_date_maths_paths::the_bare_earliest_and_latest_of_a_group_take_a_date_field", "query::simple::with_date_maths_names::a_number_is_not_calculated_from_an_inner_date"]

`EARLIEST(WorkItem: {field: closedAt})` returns `"2026-11-02T00:00:00Z"` and `LATEST(WorkItem: {field: closedAt})` returns `"2026-11-03T12:00:00Z"`. They take a `DateTime` field with the `filter`, `order`, `limit` and `offset` of `MIN` and `MAX`, over a collection, `GROUP` or a one-to-many relation. Their result is a `DateTime`, written as a query on the field writes it. Dates are compared as moments; of two equal moments written differently, the one whose text sorts first is returned. Null dates are ignored, and with no date to compare the result is `null`. Written bare, `EARLIEST(field: closedAt)` and `LATEST(field: closedAt)` take a date field of the documents they sit in, as `MIN` does: a field that isn't a `DateTime` fails with `Argument "field" has invalid value title.\nExpected type "WorkItemDateFieldsArg", found title.`, and a collection with no date field with `Unknown argument "field" on field "EARLIEST" of type "Plain".`.

# `defra.query.date.introspection`: A client can discover the date calculations

- **Parents:** ["defra.query.date"]
- **Scenarios:** ["query::simple::with_date_maths::the_date_calculations_are_in_the_schema", "query::simple::with_date_maths::a_collection_without_a_date_keeps_its_schema", "query::simple::with_date_maths_paths::a_collection_without_a_date_refuses_the_calculations", "query::simple::with_date_maths_paths::a_collection_whose_dates_are_in_a_relation_has_the_extremes_of_that_relation"]

A collection with a `DateTime` field has `DURATION: Float`, `EARLIEST: DateTime` and `LATEST: DateTime`. `WorkItemDateFieldsArg` lists its `DateTime` fields, `WorkItemDurationArg` lists those and `UTC_NOW`, and `DurationUnit` lists the four units. Its numeric selector gains `duration`, and `field` becomes optional there. A collection without a `DateTime` field keeps the schema it has today, and refuses the calculations as it refuses any field it doesn't have: `Cannot query field "DURATION" on type "Plain".`, `In field "duration": Unknown field.` inside a numeric selector, and `Unknown argument "Plain" on field "EARLIEST"` at the root. A collection whose only dates are those of a one-to-many relation's collection has no `DURATION` of its own, but its `EARLIEST` and `LATEST` take that relation. The root `Query` has `EARLIEST` and `LATEST` only when some collection that can be queried has a date.

# `defra.query.date.existing_names`: A field already named like a calculation keeps working

- **Parents:** ["defra.query.date"]
- **Scenarios:** ["query::simple::with_date_maths::a_field_named_like_a_calculation_stays_a_field", "query::simple::with_date_maths_paths::a_field_named_duration_is_read_through_a_relation", "query::simple::with_date_maths_paths::a_collection_with_a_field_named_like_a_calculation_refuses_the_calculation", "query::simple::with_date_maths_names::collections_named_like_the_calculations_are_still_queried", "query::simple::with_date_maths_names::relations_named_like_the_calculations_keep_their_arguments", "query::simple::with_date_maths_names::a_collection_named_duration_unit_keeps_its_type", "query::simple::with_date_maths_names::a_group_calculation_reads_a_date_field_named_like_the_other", "query::simple::with_date_maths_names::a_collection_named_like_a_calculation_is_subscribed_to"]

A collection that has a field named `DURATION`, `EARLIEST` or `LATEST` still returns that field under its name, and doesn't get the calculation of that name: asking for the calculation, as `DURATION(from: createdAt, to: closedAt, unit: DAYS)`, fails with `Unknown argument "from" on field "DURATION" of type "X".`. The field is read the same through a relation or a join, beside an aggregate of a duration over that relation. A relation of that name keeps its arguments, `DURATION(limit: 1) { title }`, and a collection named `EARLIEST` or `LATEST` is still queried as `EARLIEST { title }`: a calculation has no selection of its own. In a schema with a collection named `DurationUnit`, the enum of units is `DurationUnit_`.

# `defra.query.date.view`: A view keeps its date calculations

- **Parents:** ["defra.query.date"]
- **Scenarios:** ["query::simple::with_date_maths::a_view_keeps_a_duration", "query::simple::with_date_maths::a_view_keeps_an_aggregate_of_a_duration_and_a_date_extreme", "query::simple::with_date_maths_paths::a_live_view_is_queried_with_the_date_calculations", "query::simple::with_date_maths_paths::a_materialized_view_is_queried_with_the_date_calculations"]

A view whose query selects a `DURATION`, or aggregates a duration, `EARLIEST` or `LATEST`, is stored with the calculation and returns it for each document it is queried for.

A query of a view, live or materialized, may select a `DURATION` of the view's own `DateTime` fields, and filters and orders by it through `_alias`: `OpenItems { title days: DURATION(from: createdAt, to: closedAt, unit: DAYS) }` returns `2.5` and `null`. A query that selects a `DURATION` is also ordered and limited by the outer `order`, `limit` and `offset`: `OpenItems(order: {_alias: {days: DESC}}, limit: 1)` returns only the document of `2.5`, and with `ASC` the one with a `null` duration comes first. A live view queried without a `DURATION` does not apply them. A root aggregate over a view, `AVG(OpenItems: {duration: {...}})`, `EARLIEST` and `LATEST`, reads the view's documents. An aggregate of a duration, `EARLIEST` or `LATEST` inside a view query's own `GROUP`, or a `DURATION` inside a relation of a view, fails with `the aggregates of a duration, EARLIEST, LATEST and the DURATION of a relation are not available on a view`.

# `defra.query.date.explain`: A request that calculates with dates can be explained

- **Parents:** ["defra.query.date"]
- **Scenarios:** ["query::simple::with_date_maths::a_duration_is_explained", "query::simple::with_date_maths::an_aggregate_of_a_duration_is_explained", "query::simple::with_date_maths::the_earliest_and_latest_are_explained"]

`@explain` of a request with a `DURATION`, an aggregate of a duration, `EARLIEST` or `LATEST` returns its plan in the `simple`, `debug`, `execute` and `predict` forms without an error. The plan has a `durationNode` above the scan for a duration, and an `earliestNode` or `latestNode` for the date extremes; `execute` reports the iterations of each.

# `defra.query.date.paths`: Every path a query takes gives the right answer or refuses

- **Parents:** ["defra.query.date"]
- **Scenarios:** ["query::simple::with_date_maths_paths::a_duration_is_selected_with_the_versions_of_a_document", "query::simple::with_date_maths_paths::a_duration_is_selected_at_a_version_of_a_document", "query::simple::with_date_maths_paths::a_duration_of_a_relation_is_refused_at_a_version", "query::simple::with_date_maths_paths::a_version_refuses_the_aggregates_of_dates", "query::simple::with_date_maths_paths::a_subscription_selects_a_duration", "query::simple::with_date_maths_paths::a_subscription_refuses_the_aggregates_of_dates", "query::simple::with_date_maths_paths::the_result_of_a_mutation_has_the_duration_of_its_document", "query::simple::with_date_maths_paths::the_result_of_a_mutation_has_the_calculations_of_its_relations", "query::simple::with_date_maths_paths::the_result_of_a_mutation_refuses_the_aggregates_of_dates_in_its_relations", "query::simple::with_date_maths_paths::the_result_of_a_mutation_refuses_the_aggregates_of_dates", "query::simple::with_date_maths_paths::the_result_of_a_delete_refuses_a_duration_before_it_deletes", "query::simple::with_date_maths_names::commits_refuse_the_date_calculations", "query::simple::with_date_maths_names::a_version_refuses_a_nested_filter_and_an_order_on_a_duration", "query::simple::with_date_maths_names::the_result_of_a_mutation_has_its_duration_whatever_the_id_is_called", "query::simple::with_date_maths_names::a_mutation_whose_result_is_not_readable_is_refused_and_writes_nothing"]

A date calculation is never dropped, `null` or `0` by accident: on every path it is answered or refused with a clear error.

A `DURATION` is measured with the document's own dates on the versions of a document (`_version`), at a version (`WorkItem(cid: "...")`), in the events of a subscription, and in the result of a mutation, where it is measured for the document and for the documents of its relations. A `DURATION` inside a relation at a version fails with `a date calculation of a relation is not available in a query at a commit`. An aggregate of a duration, `EARLIEST` or `LATEST` is not calculated at a version or in a subscription, and fails with `the aggregates of a duration, EARLIEST and LATEST are not available in a query at a commit or in a subscription`; a subscription is refused when it opens, before any event.

The result of a mutation does not calculate these aggregates either, in the result or in a relation it selects, and fails before anything is written with `the aggregates of a duration, EARLIEST and LATEST are not available in the result of a mutation`. The result of a `delete_` has nothing left to measure: a `DURATION` there, or in a relation selected there, fails with `a date calculation is not available in the result of a delete`, and the document is not deleted. When the document can't be read back after a mutation, a `DURATION` in its result fails with `the result of the mutation can't be read back to calculate its dates`, and nothing is written.

A commit holds no dates, so `_commits`, `_version`, `links` and `heads` refuse the calculations with `Cannot query field "DURATION" on type "Commit".`. At a version, a filter on a duration's alias fails with `a filter on a duration is not available in a query at a commit`, also inside `_and`, `_or` or `_not`, and an order by it with `an order by a duration is not available in a query at a commit`.
