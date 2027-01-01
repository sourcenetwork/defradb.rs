# `defra.view`: Local views

- **Parents:** ["defra"]

How one node builds, maintains, stores, truncates and reports its views, with no P2P (stage 1 of #3647). Nine behaviours deliberately diverge from Go. `.github/testo/divergences.txt` holds only tests that exist: the change that adds a test one of them makes fail under `go-http` adds its entry there. They are: a stored view whose scope is not All, and none of whose sources has a policy, follows its sources without `RefreshViews` (`defra.view.maintenance.follow`); a stored view of any scope serves a changed definition once the build its activation starts completes, without `RefreshViews` (`defra.view.generation.activation`); a view's `IsMaterialized` flag is replaced by the three-way `ViewStorage` setting (`defra.view.settings.storage.wire`); a stored view that holds output can be changed to `OnDemand` without a truncate first (`defra.view.settings.storage.change`); a view build's action names the definition it builds as its `Subject` (`defra.view.status.build_action`); a view's query puts documents its `order` does not tell apart in docID order, before any `limit`, where Go keeps the order they were written in, so a debug explain of a view's query shows an `orderNode` between its `selectTopNode` and `selectNode` even when the query has no `order`, unless the view is `OnDemand`, its query is not All scope and it has no lens or a Single one, where Go's shows none (`defra.view.order`); a `Materialized` view skips encrypted source documents, whether or not the node holds their keys, where Go's view query reads them as any query does (`defra.view.encrypted_skip`); a stored view's output holds either zero as `0.0`, since DAG-CBOR has no negative zero, so a stored view returns `0` where Go, and a live or `OnDemand` view, return `-0.0` (`defra.view.settings.storage.materialized`, cf. `defra.query.float_json_boundary`); and `AddView` and `RefreshViews` build no stored view inside the caller's transaction, so a later statement of an explicit transaction does not read the output they ask for, where Go builds it in that transaction (`defra.view.atomic_materialization`).

A view definition is named by its view CID: the CID that covers its query, its lens, and the source collection versions and migrations its query reads through, so a change to any of them gives the view a new definition. A view's scope is the net of its lens's declared scope and its query's derived scope (`defra.view.grouping`): Single, grouped, or All.

# `defra.view.stored_query`: A view's definition stores its whole query

- **Parents:** ["defra.view"]

A view definition stores its query as Go's `request.Select` encodes it, at every level of nesting: each selection's name, alias and fields, its `limit`, `offset`, `filter`, `order` (`OrderBy`: each condition's field path, then its direction) and `groupBy` (`GroupBy`), and each aggregate with its `Targets`, every target's host, child field (empty when the target names no `field`), `limit`, `offset`, `order`, `filter` and `groupBy`. The same view query so gives the same stored query, and the same view CID, as the pinned Go baseline. Listing a view's collection shows it under `Query.Query`: with `UserView` over `User(order: {age: ASC}, limit: 2) { name }`, `OrderBy` is `{"Conditions": [{"Fields": ["age"], "Direction": "ASC"}]}` and `Limit` is `2`; with `AuthorView` over `Author { name bookCount: COUNT(books: {filter: {rating: {_gt: 3}}}) }`, the field `bookCount` holds `Name` `COUNT`, `Alias` `bookCount` and one target with `HostName` `books`, `ChildName` `""` and that filter. A node that holds only the definition reads the query's scope (`defra.view.grouping.query_scope`) and the collections it reads from what is stored, as the node that added the view does. Every build and every query of the view runs the stored query, its `order`, `limit`, `offset` and those of its nested lists and aggregate targets included. The docID that breaks ties in a view's order (`defra.view.order.docid_ties`) is applied when the query runs and is never stored.

# `defra.view.stored_query.aggregate_filter`: A view's filter on an aggregate leaves out the rows it excludes

- **Parents:** ["defra.view.stored_query"]

A view's query may filter on an aggregate it selects, by its alias. A row the filter excludes is absent from the view's output, stored or `OnDemand`, and the others are returned. With three authors of whom only `Bob` has a book, a view over `Author(filter: {_alias: {n: {_gt: 0}}}) { name n: COUNT(books: {}) }` returns `[{"name": "Bob", "n": 1}]`.

# `defra.view.maintenance`: Stored views follow their sources

- **Parents:** ["defra.view"]

A view that stores its output (`ViewStorage` `Dagless` or `Materialized`) and whose scope is not All is maintained after each source write commits, never inside it. A stored All-scope view changes only when it is rebuilt, or when view sync admits another node's version of it (`defra.view.maintenance.all_scope`). A view stored `OnDemand`, All scope or not, stores nothing and needs no maintenance: each query runs live over the sources as they are. Whose permission maintenance reads the sources under is deferred to #3856 (`defra.acp.nac_collection_scope.views`), and maintenance ships with that node access check, never before it, so a view's owner never keeps receiving the writes of a source it may no longer read. Which documents under a policy a view reads is also #3856's, and is not decided yet, so until it is, a view that reads a source with a policy is not maintained (`defra.view.maintenance.policy_sources`).

# `defra.view.maintenance.follow`: A non-All view reflects a source write shortly after it commits

- **Parents:** ["defra.view.maintenance"]

With `User { name: String }` holding `John` and a view `UserView { name: String }` over `User { name }` with no lens, creating `Fred`, then waiting until the view is up to date (`defra.view.maintenance.owed`), makes `UserView { name }` return `John` and `Fred` with no `RefreshViews`; updating `Fred` to `Fredrick` and waiting again returns `John` and `Fredrick`; deleting `John` and waiting again returns only `Fredrick`. A document whose update makes a root filter in the view's query stop matching leaves the view once drained, and one that starts matching joins it. A write is never refused or slowed by a view's maintenance, and adding a view over a collection raises no write's conflict rate: maintenance reads no view state inside the source write. Before the drain reaches a write, a query of the view may still return the output from before it. This deliberately diverges from Go, where a materialized view never reflects a source write until `RefreshViews` (`TestView_SimpleMaterialized_DoesNotAutoUpdate`).

# `defra.view.maintenance.explicit_txn`: A view does not show its own transaction's source writes

- **Parents:** ["defra.view.maintenance"]

Inside an explicit transaction that creates a source document, a query of a stored view over that collection does not return the document's output, before or after any other statement of the transaction; once the transaction commits, the view returns it after the drain, as for any write. A transaction that rolls back leaves the view as it was. A view stored `OnDemand` runs its query in the reading transaction, so it does return the transaction's own writes.

# `defra.view.maintenance.grouped`: A change to one input reruns every output that depends on it

- **Parents:** ["defra.view.maintenance"]

Once drained, every output of a grouped view is what a full refresh would give. With `Author { name: String books: [Book] }` and `Book { title: String author: Author }` and a view over `Author { name COUNT(books: {}) }`, adding a book by `Ann` raises `Ann`'s count by one; deleting it lowers the count again; moving a book from `Ann` to `Bob` (updating its `author`) lowers `Ann`'s count and raises `Bob`'s, in the same drain. With a view over `Book { title author { COUNT(books: {}) } }`, adding a book by `Ann` changes the count shown on every book by `Ann`. A view over a `groupBy` query changes the group whose key values a written document has, and, when the write changes a key value, the group it left. A view whose lens declares `Fn` reruns the whole lens group the written document's query output falls in, and the group it left. A filter inside a relation does not take a document out of its groups: with `Author { name books(filter: {published: {_eq: true}}) { title } COUNT(books: {}) }`, publishing a book adds it to its author's `books` and leaves the count unchanged. Several writes to one group drained together give one rerun, not one per write. An edit that changes only fields the view's query does not read changes nothing in the view: no output, no build action, no owed maintenance left behind once drained.

# `defra.view.maintenance.first_output`: A group's first output has every member

- **Parents:** ["defra.view.maintenance"]

A group of a `groupBy` view or of a lens that declares `Fn` can have members before it has any output, when nothing its members give produces an output yet. Its first output, once one of them produces one, has every member the group has at that moment, including a member recorded by a rebuild or a drain that commits while the first output is being written. With a view whose lens declares `Fn`, groups books by author and outputs an author's row only once the author has two books: `Ann` has one book, and a second book by `Ann` is created while a rebuild of the view records the first; once drained, the view returns `Ann` with both books, as a full refresh would, never with one.

# `defra.view.maintenance.all_scope`: A stored All-scope view changes only when refreshed or synced

- **Parents:** ["defra.view.maintenance"]

A source write never changes what a stored All-scope view (`ViewStorage` `Dagless` or `Materialized`) returns. A view is All scope when its lens is (a lens whose modules declare nothing is All, `defra.view.grouping.lens_scope`) or its query is (top-level aggregates over a whole collection, or `order`, `limit` or `offset` in the view's query, `defra.view.grouping.query_scope`). With a stored view over `User(order: {name: ASC}) { name }` holding `John`, creating `Fred` leaves the view returning only `John`, however long one waits and whatever the view's owed maintenance, which stays zero; `RefreshViews` then returns `Fred` and `John`. A downsampled view (`@downsample`) also changes when the node's scheduled refresh refreshes it (`defra.downsample.refresh.background`). Between refreshes a stored All-scope view is stale, as every materialized view is in Go. One stored `OnDemand` is never stale: its queries run live, so the next one returns `Fred` too. A node that syncs the view also returns another node's version of it once it admits that version, without a refresh here (`defra.view.sync.admission.all_scope`); that is not a source write, and the view is still not run.

# `defra.view.maintenance.policy_sources`: A view over a source with a policy changes only when rebuilt

- **Parents:** ["defra.view.maintenance"]

A stored view that reads a source collection with a policy on this node, directly, through a relation or through a migration, is not maintained: a source write never changes what it returns, it owes no maintenance (`defra.view.maintenance.owed`), and it changes only when it is rebuilt, by `RefreshViews`, an activation or a change of storage, as a stored All-scope view does (`defra.view.maintenance.all_scope`). Its builds read the sources as builds do today (#3856). With `User` under a policy and a `Materialized` view over `User { name }` holding `John`, creating `Fred` leaves the view returning only `John`, however long one waits, with `MaintenanceOwed` 0; `RefreshViews` then returns `Fred` and `John`. The commit that activates a source collection version with a policy stops the view's maintenance, and that of a build of it that is running, and drops the maintenance the view was owed: `MaintenanceOwed` reads 0 from that commit, and the drain reads nothing of the source after it. The commit that activates a version without the policy, leaving no source of the view with one, does not restart maintenance, since the view has missed the writes in between: maintenance restarts with the first build of the view that starts after that commit, which reads every write committed before it starts and is owed every write committed from then on. With `User` under a policy and the view holding `John`, activating a version of `User` without the policy and then creating `Fred` leaves the view returning only `John`; `RefreshViews` returns `Fred` and `John`, and creating `Mary` after it returns all three once drained. Before a policy is added, and after the build that restarts maintenance, the view is maintained as any stored view is (`defra.view.maintenance.follow`). This limit is temporary: maintaining a view over documents under a policy waits on #3856's decision of which of those documents a view reads, and the change that makes that decision removes it, with this requirement and its testo test.

# `defra.view.maintenance.owed`: Owed maintenance is visible until drained

- **Parents:** ["defra.view.maintenance"]

Each committed source write owes one unit of maintenance to every stored, non-All view over its collection that is maintained (`defra.view.maintenance.policy_sources`), until the drain has applied or discarded it; a truncated view is owed units too. Each view's `Status` in the view listing (`defra.view.status.listing`) then also has a number `MaintenanceOwed`, and it and the gauge `defradb.view.maintenance.owed`, labelled by view, both report how many units a view is owed; both are always 0 for an All-scope view, an `OnDemand` view and a view that is not maintained because a source it reads has a policy (`defra.view.maintenance.policy_sources`), and both return to 0 once the drain catches up with the writes, with no further call. While a view is truncated and no build of it runs, the drain discards the units it reaches without bringing any output back (`defra.view.truncate.view`): with a view truncated just after a write to its source, `MaintenanceOwed` can read 1, then returns to 0 with the view still returning nothing. A stored, non-All view that is not truncated is up to date when one listing of it shows `MaintenanceOwed` 0 and a `ServingDefinition` that is not `null`: a query of it then returns every write committed before that listing. `MaintenanceOwed` 0 alone does not promise this. While the view's first build runs, the drain applies writes to the output being built, which no query sees until the build completes; and when the first build of a newly added view fails, the view returns nothing, whatever it is owed, until a later build completes. An `OnDemand` view, which runs its query live, returns every write at once.

A testo scenario that writes and then queries a view waits, with a deadline, until the view listing shows the view up to date; for an `OnDemand` or truncated view, whose `ServingDefinition` says nothing about its writes, it waits only for `MaintenanceOwed` 0. The wait fails the scenario at once, with the view's name and the build's `Reason`, when the view serves no definition and its build is listed as `ERRORED` (`defra.view.status.build_action`), and, when its deadline passes, with the view's name and its last `MaintenanceOwed` and `ServingDefinition`.

# `defra.view.grouping`: A view's scope comes from its lens and its query

- **Parents:** ["defra.view"]

A view's scope decides which outputs a source write reruns, and whether the view is maintained at all (`defra.view.maintenance`). The lens declares its scope; the database derives the query's from its shape when the view is added; the two combine into the view's scope.

# `defra.view.grouping.lens_scope`: Each lens module declares its scope

- **Parents:** ["defra.view.grouping"]

A lens module declares its scope through an exported function `shared_state`, which takes no arguments and returns an `i32`: `0` All, `1` Single, `2` Fn. A module that does not export it is All. The declaration is read once per module when the view is added, before the module's parameters are set, so it cannot depend on them. The lens pipeline's net scope is: Single when every module is Single; All when any module is All; Fn, grouped by the first module's `group` export, when the first module is Fn and every other module is Single; and All for any other mix that includes Fn (two or more Fn modules, or an Fn module after another module). A view whose lens is Single resets the lens between query outputs, so an output never depends on another query output; one whose lens is Fn resets it between lens groups, so an output never depends on a query output of another lens group.

# `defra.view.grouping.query_scope`: The query's scope is derived from its shape

- **Parents:** ["defra.view.grouping"]

A view's query is Single when it reads one collection with no relations, with or without a root filter on the document's own fields; grouped by the root document when it selects relations without aggregates (`Author { books { title } }`); grouped by the document an aggregate hangs off when it aggregates over related documents (`Author { COUNT(books: {}) }`, `Book { author { COUNT(books: {}) } }`), by the tuple of those documents when aggregates hang off more than one (`Book { author { COUNT(books: {}) } publisher { COUNT(books: {}) } }`); grouped by the group-key values for `groupBy`; and All for top-level aggregates over a whole collection or an `order`, `limit` or `offset` on the view's query. Nothing is declared for the query. The shape is read from the stored query alone (`defra.view.stored_query`), never from a source collection's definition, so a node that holds none of the sources derives the same scope as one that holds them all. Where the query alone cannot tell a field of the root document from another document's, it is taken as another document's, so a query that reads another document is never Single: a relation's ID field, `_<relation>ID`, selected or filtered on, and a filter that steps below a field are taken as relations, and an aggregate's target as related documents. So `Book { title _publisherID }` is grouped by the root document whichever side of the relation stores the link, `Log(filter: {data: {topic: {_eq: "x"}}}) { address }` is grouped by the root document though `data` is a JSON field, and `Book { title COUNT(tags: {}) }` is grouped by the document the aggregate hangs off though `tags` is an inline array. A document's own `_docID` is its own field. A query whose shape fits more than one of these takes the first that applies, in this order: whole collection (All), `groupBy`, more than one aggregate host, one aggregate host, relations, Single. Whatever the scope, an output depends on every source document behind it, documents the scope's key does not cover included: in a view over `Book { title author { COUNT(books: {}) } publisher { name } }`, grouped by author, renaming a book's publisher changes that book's output once drained.

# `defra.view.grouping.group_values`: Which `groupBy` values are one group

- **Parents:** ["defra.view.grouping", "go.query.inline_array.group"]
- **Scope:** "A scenario that checks this requirement on an `OnDemand` view waits for #4019."

A view may group by a field of any kind a query may group by, scalar, array and JSON fields included, and has one group for each distinct combination of the fields' values, the groups a live `groupBy` query gives once [#4019](https://github.com/sourcenetwork/defradb.rs/issues/4019) moves it off the text key it builds today, which joins `["a,b"]` and `["a", "b"]` and keeps `0.0` and `-0.0` apart. Until then a stored view groups by this rule, and a live `groupBy` query, and so an `OnDemand` view, does not. Values are compared by kind, never as text. Null, an empty array and an array holding one null are three different values, and a null is never the string `"null"`. Two arrays are equal when they have the same elements in the same order, so `["a,b"]` and `["a", "b"]` are two groups. Two JSON values are equal when they have the same structure and values whatever order their objects' keys were written in, and `1` and `1.0` are one JSON number, while two different integers in the signed 64-bit range are always two. `0.0` and `-0.0` are one value, and so is one instant written with two time zone offsets. Two `Blob` values are equal when their hex stands for the same bytes, so `AB` and `ab` are one group; a `Blob` field's text that is not hex equals only itself. Where one group holds values written differently, its output shows the value of its first document in document ID order.

# `defra.view.grouping.combined`: The view's scope combines the two

- **Parents:** ["defra.view.grouping"]

A view is All scope when either its lens or its query is All. Otherwise: a Single query with a Single lens gives one output group per source document; a grouped query with a Single lens gives one group per query key; and an Fn lens gives one group per value its first module's `group` export returns, whatever the query's scope. A write that changes a field the view reads reruns exactly the groups that have the written document among their members before or after it, and no other. A group's members are every document its output is computed from: the documents its key groups, and also the related documents an aggregate, a filter or a nested selection of the query reads for them. So in a view over `Author { name COUNT(books: {}) }`, a write to a `Book` reruns the group of the `Author` it links to, though the group is keyed by the `Author` (`defra.view.maintenance.grouped`). A view with no lens is treated as having a Single lens.

# `defra.view.grouping.view_source`: A stored view over another view returns the inner view's rows

- **Parents:** ["defra.view.grouping"]

A view may read another view, whichever `ViewStorage` either has. A build of a stored view over another view reads the rows a query of the inner view returns at that moment, and succeeds whether the inner view is stored or `OnDemand`. With `UserView` over `User { name }` and `OuterView` over `UserView { name }`, both stored and refreshed in that order, `OuterView { name }` returns every user's name, in the order it does when either view is `OnDemand` (`defra.view.order.view_rows`). **Not built yet:** such a view's output is not kept by the source document each row came from, whatever its scope, so it does not sync (`defra.view.sync.eligibility.view_source_refusal`), and it reads the encrypted documents the inner view returns on a node that holds the keys, whatever its own `ViewStorage` (`defra.view.encrypted_skip`), until [#5823](https://github.com/sourcenetwork/defradb.rs/issues/5823).

# `defra.view.grouping.fn_mix_warning`: A lens that mixes Fn with other scopes is maintained as All

- **Parents:** ["defra.view.grouping"]

Adding a view whose lens mixes Fn in a way the net scope treats as All (`defra.view.grouping.lens_scope`) succeeds, and the node logs at warn level `view <view name> is refreshed in full: lens modules <positions> declare Fn in a mix the view cannot group by, so it is All scope`, where `<positions>` lists the pipeline positions, counted from 0, of the modules that declare Fn. The view then behaves as an All-scope view (`defra.view.maintenance.all_scope`).

# `defra.view.grouping.invalid_shared_state`: A module declaring an unknown scope is refused

- **Parents:** ["defra.view.grouping"]

Adding a view whose lens has a module whose `shared_state` export returns anything other than `0`, `1` or `2` fails with `invalid lens shared_state: module <position> of lens <transform CID> returned <value>, expected 0 (All), 1 (Single) or 2 (Fn)`, where `<position>` is the module's place in the pipeline counted from 0, and creates no view of the SDL. A `shared_state` export that is not a function taking no arguments and returning an `i32` fails the same way with `<value>` `not a function () -> i32`.

# `defra.view.grouping.missing_group`: An Fn module without a `group` export is refused

- **Parents:** ["defra.view.grouping"]

Adding a view whose lens has a module that declares Fn (`shared_state` returns `2`) but does not export a function named `group` fails with `lens <transform CID> module <position> declares shared_state Fn but does not export group`, and creates no view of the SDL. Modules that declare Single or All, or nothing, need no `group` export. The check applies to every Fn module, including one that the net scope then treats as All.

# `defra.view.grouping.docid_index`: An All-scope view's sources get an index on `_docID`

- **Parents:** ["defra.view.grouping"]

When a node defines an All-scope view, by `AddView` or by activating a view definition that is All scope, it adds an ordinary index on `_docID` to each source collection the view reads that has none, so the view's builds read its input in docID order a page at a time. A build never sorts its whole input in memory for want of this index. The index is written in the transaction that creates the view or activates the definition, so both exist afterwards or neither does: when the index cannot be added, `AddView` fails with `create view collection error: <reason>`, an activation fails with the reason, and nothing changes. The node adds the index itself, so the caller needs no `new-index` permission.

The index then shows in that collection's index listing like any index, with its backfill action while it builds; a build of the view waits for the backfill, its own action staying `IN_PROGRESS` (`defra.view.status.build_action`). An existing ordinary index whose first field is `_docID`, the user's own included, is used and no second one is added, whether it is ascending or descending, unique or not, and on `_docID` alone or with more fields after it; a build reads a descending one in reverse, so its input is in docID order either way. A vector, full-text or encrypted index never counts. Two `AddView` calls made at once over one collection with no such index both succeed and leave one index: neither fails with `index with the same definition already exists`. Inside an explicit transaction, such a race is returned to the caller as a conflict when it commits, as any conflict is.

# `defra.view.grouping.docid_index.failed_backfill`: A failed backfill fails the build waiting for it

- **Parents:** ["defra.view.grouping.docid_index"]

When the backfill of a `_docID` index fails while a build of an All-scope view waits for it, the build fails with `the _docID index of <collection> could not be built: <reason>`, where `<reason>` is the backfill's error, and `defra.view.generation.failed_build` applies: the view keeps returning what it returned before, nothing for a new view. `AddView` and `RefreshViews` report it as `refresh materialized views error: the _docID index of <collection> could not be built: <reason>`, and a view `AddView` created stays. The failed index stays listed with its errored backfill. The next build of the view, such as a refresh, replaces the failed index with a new one of the same definition and name and waits for its backfill, so a refresh after the cause is gone succeeds without the user dropping anything.

# `defra.view.grouping.docid_index.dropped`: A build adds a dropped `_docID` index again

- **Parents:** ["defra.view.grouping.docid_index"]

The `_docID` index belongs to the user, and dropping it is never refused, while a build of a view reads it or waits for it included. The view goes on returning its output. The next build of an All-scope view over that collection adds the index again and waits for its backfill. A build that finds the index gone part way does the same, then goes on from the document it had reached, so its output is the same as if the index had stayed.

# `defra.view.grouping.docid_index.chunk`: A chunk collection gets the index too

- **Parents:** ["defra.view.grouping.docid_index"]

An All-scope view over a chunk collection, such as `Article__body_chunk { text }` (`defra.chunk`), is added like any other: the node adds the `_docID` index to the chunk collection itself, though a user's request to create an index there is still refused (`defra.chunk.protect.admin_ops`). Every write of a chunk keeps the index current. The user may drop this index, and no other index of the chunk collection. The index is local to the node: it changes no version ID, is kept by a switch of the collection's embedding (`defra.chunk.embed.switch`), and is ignored when a synced version is compared with the active one, so a node that has it and a node that does not still take each other's versions.

# `defra.view.order`: View output order

- **Parents:** ["defra.view"]

Two nodes that serve a view under the same view definition, each from output computed over the same source documents, give the same items in the same order, whatever order the writes arrived in. A node whose view still has maintenance owed, or a stored All-scope view not refreshed since the sources last changed, returns the output of the sources it was last computed from, so it may differ until it catches up or is refreshed. A direct query of an `OnDemand` view is the exception, unless the view's query is All scope or its lens is not Single: two nodes give the same items, in an order each node chooses (`defra.view.order.read_order`).

# `defra.view.order.docid_ties`: DocID is the last sort key

- **Parents:** ["defra.view.order"]

In a view's query, an `order` clause sorts documents with equal sort values by ascending docID, at the top level and in a nested list such as `books(order: {year: ASC})`; a `limit` or `offset`, top-level or nested, keeps the documents that full order puts first, ties included, whatever indexes the collection has. A view over `Author { name books(order: {rating: ASC}, limit: 1) { title } }`, where two of an author's books tie on the lowest rating, shows the one with the smaller docID on every node, with or without an index on `rating`, whichever was written first. The same holds under every `ViewStorage` setting. A view over `User(order: {age: ASC}) { name age }` holding two users of age 30 returns them in ascending docID order on every read and every node, before and after a refresh.

# `defra.view.order.nested`: Nested lists without `order` are in docID order

- **Parents:** ["defra.view.order"]

A related list in a view's query with no `order` clause, such as `Author { name books { title } }`, lists its children in ascending docID order in every view item, however and whenever the children were written. With a `limit` or `offset` and no `order`, as in `books(limit: 2)`, it keeps the children that docID order puts first. An aggregate over related documents, such as `SUM(books: {field: price})`, adds them up in ascending docID order, so a float sum is the same on every node; one with a `limit` or `offset` of its own, such as `SUM(books: {field: price, limit: 2})`, takes the documents its `order`, then docID, puts first. The same holds for a list of documents of the same type, such as `children` in `type Category { name: String parent: Category children: [Category] }`, and of a type defined together with it, each naming the other.

# `defra.view.order.lens_input`: A lens is fed the query's outputs in the query's order

- **Parents:** ["defra.view.order"]

A lens reads its view query's outputs in the query's own order: the top-level `order` clause's keys, then ascending docID, or ascending docID alone when there is no top-level `order`. A view over `User(order: {name: ASC}) { name }` whose lens keeps only the first document it reads returns the user whose name sorts first, on every node, whatever the users' docIDs; without the `order` it returns the user with the smallest docID. The same holds under every `ViewStorage` setting, with one exception: a Single lens may be fed the query's outputs in any order when the view's query is not All scope and the view is either `OnDemand` and queried directly, or stored with Single scope (`defra.view.grouping.combined`) and being built. No output of such a view depends on more than one of the query's outputs, so each one's results, and a stored view's blocks and view-level tree, are the same whatever order the lens read them in. Nested lists and aggregates keep their order (`defra.view.order.nested`).

# `defra.view.order.view_rows`: A view orders the rows it reads from another view itself

- **Parents:** ["defra.view.order"]
- **Scope:** "A `groupBy` view read by another view is ordered the same live on every node; a stored one is not until #4773 stores its groups, and two nodes agree on which groups there are once #4019 lands."

A view whose query reads another view, such as `OuterView` over `UserView { name }`, sorts the rows of each of its own output groups itself, by its query's `order`, then by the output group of the inner view each row belongs to, then by the row's place in that group's output. The order of the inner view's groups is fixed but arbitrary, and the same on every node. `OuterView`'s output, the rows a `limit` or `offset` of its query keeps and what its lens reads included, is therefore the same on every node with the same source documents, whatever order the inner view returns its rows in, and patching the inner view's `ViewStorage` does not change it. With `OuterView` over `UserView(limit: 10) { name }`, two nodes keep the same ten users, whether `UserView` is `OnDemand` on one and `Materialized` on the other. Where `UserView` has a top-level `order`, it is one group, so an `OuterView` with no `order` of its own reads its rows in that order. The same holds for views stacked to any depth.

A query of a view runs and orders the view the same way whether or not another view reads it: adding, patching or deleting `OuterView` changes nothing about `UserView`.

# `defra.view.order.read_order`: Read order within and across groups

- **Parents:** ["defra.view.order"]

A query of a view returns the items of one output group together, in the order its lens wrote them, or the query's order when it has no lens. A view with a top-level `order` clause is one group (All scope), so it reads in its sorted order when it has no lens or its lens writes its outputs in the order it reads them; a lens that reorders its outputs decides the order itself, and they are not sorted again after it. A view over `User(order: {name: ASC}) { name }` whose lens copies `name` to `fullName` reads in `fullName` order. Across groups, items come in an order that is the same on every node and every read but otherwise arbitrary: without a top-level `order` clause on the view's query, no order across groups is promised. A direct query of an `OnDemand` view whose query is not All scope, with no lens or a Single one, gives its items in the order this node reads the query's root documents, each one's outputs together, as a query of the collection does, and that order can differ between nodes: `UserView(limit: 10)` with no `order` can then return different documents on two nodes, as `User(limit: 10)` can. An `order` argument on the query of the view (`UserView(order: {name: ASC})`) sorts its result as for a collection, and `limit` and `offset` then keep that page of it, under every `ViewStorage` setting.

# `defra.view.encrypted_skip`: A `Materialized` view skips encrypted source documents

- **Parents:** ["defra.view"]

A `Materialized` view, the only kind that syncs, evaluates on every node no source document whose composite block, or a block of any of its fields, is encrypted, whether or not the view's query reads that field and whether or not this node holds the key: the document contributes no output and no value to any aggregate. A skipped document is not a member of any group, unlike a document the query's filters exclude: it has no member-tree leaf, member list or reverse index entry, so a node computes the same member roots whatever keys it holds, and a document whose new version is encrypted leaves its group as a member that leaves it does. With `User { name: String age: Int }` holding `John` unencrypted and `Fred` created with `name` encrypted, a view over `User { name }` returns only `John`, and so does a view over `User { age }`, which reads no encrypted block, whether `Fred`'s `name` or his whole document is encrypted. A field the view does not read counts because a migration of the source collection can copy an encrypted value into a field the view does read, and the copy has no block to say so: with a migration that copies `name` into a new field `alias`, a view over `User { alias }` returns only `John`. It counts whether or not the node has a migration, since each node's migrations are its own (#5090) and nodes must agree on which documents a view holds. A view over `Author { name COUNT(books: {}) }` counts no encrypted book. So no decrypted value reaches a peer through a view, and nodes with different keys write the same view blocks.

A document that ever held an encrypted block on a node stays skipped there, whatever blocks follow. A later block can take an encrypted one's place without changing the field's value: a counter block that adds nothing, or a plaintext block whose priority is too low to win. Every current block of the document is then plaintext, and a node that holds the key still holds the value it decrypted. With `Fred`'s `name` encrypted and a peer without the key sending such a plaintext block for it, the view over `User { name }` still returns only `John` after a refresh.

A `Dagless` or `OnDemand` view does not skip them: its output never leaves the node, whose own collections already hold the values it can decrypt, so it returns what an ordinary query of the sources returns there. On a node that holds the keys, the view over `User { name }` returns `John` and `Fred` while it is `Dagless` or `OnDemand`, and only `John` once it is patched to `Materialized` and rebuilt. Letting views read encrypted documents is #3857. This deliberately diverges from Go, whose view query reads encrypted documents as any other query does. **Not built for every view yet:** only a `Materialized` view whose every output comes from one source document (Single scope) and which reads no other view skips them today. One of any other scope still reads encrypted documents on a node that holds the keys, until #5100, and so does one over another view, until #5823; neither can sync (`defra.view.sync.eligibility.scope_refusal`, `defra.view.sync.eligibility.view_source_refusal`).

# `defra.view.generation`: Builds, activation and the served definition

- **Parents:** ["defra.view"]

A node serves the output of one definition of each view, its active one, and rebuilds it in full when the view is added, a new definition becomes active, the user refreshes it, or its storage changes to another stored value (`Dagless` or `Materialized`). A build runs beside the output it replaces: queries keep returning the previous output, never a mix of the two, until the build completes, and then return the new output from one moment on. A build is visible as an action (`defra.view.status.build_action`).

# `defra.view.generation.activation`: Activating a view definition rebuilds the view

- **Parents:** ["defra.view.generation"]

Patching a view's query or lens, which activates the new version by default, or activating another version of a view with `set_active_collection_version`, starts a build of that definition. A patch or activation of a source collection the view's query reads through, which gives the view a new definition, does the same. Until the build completes, queries of the view return the previously served definition's output; once it completes they return only the new definition's. Activating a version stored `OnDemand` starts no build, whatever the storage of the version before it, because its queries run live at once; when the two versions differ in `ViewStorage`, `defra.view.generation.activation_storage` applies. A version received over P2P arrives inactive and is not served until a user activates it. Activating the version the node already serves, with no build running and the view not truncated, changes nothing and starts no build. On a truncated stored view it starts a build, which is how an activation ends the truncation (`defra.view.truncate.view`). This deliberately diverges from Go, where a materialized view keeps returning the rows of its last refresh after its query changes, until the next successful `RefreshViews` replaces them (`go.collection.refresh_actions`).

# `defra.view.generation.activation_storage`: An activation goes by the new version's storage

- **Parents:** ["defra.view.generation.activation", "defra.view.settings.storage"]

Each version of a view has a `ViewStorage` of its own (`defra.view.settings.local`), so activating a version can change the view's storage as well as its definition. Both change in one commit, and the activated version's value decides what follows:

- **A version stored `OnDemand`** starts no build: from that commit the view's queries run live under it. A running build is abandoned, as by any activation (`defra.view.generation.latest_wins`), a truncated mark is cleared, and the output stored for the previous version is removed in the background. With `UserView` serving version A, stored `Materialized`, and an inactive version B patched to `OnDemand`, activating B makes the next query return B's output over the documents the node holds, and `ListActions` lists no build of the view.
- **A stored version, after one stored `OnDemand`,** starts a build, and until it completes the view's queries run live under the activated version, or return nothing if the view is truncated, the mark clearing when the build completes. With A patched to `OnDemand` and B left `Materialized`, activating B makes queries return B's output at once, and the same output once B's build completes.
- **A stored version, after a stored one,** is served once its build completes, as `defra.view.generation.activation` describes, whether or not one is `Dagless` and the other `Materialized`. Activating the version the node already serves starts a build too when that version's `ViewStorage` was patched, while it was inactive, to the other stored value: until it completes, queries return the output already stored.

# `defra.view.generation.latest_wins`: The latest activation wins

- **Parents:** ["defra.view.generation"]

A user can activate a view definition while another is being built. With a node serving A and building B: activating C abandons B's build (its action record disappears, and every refresh waiting on it fails, `defra.view.refresh`) and starts a build of C; activating A abandons B's build and builds nothing, A staying served; activating B again changes nothing and the running build continues. An abandoned build never becomes served, even if it would have completed first. Activating a definition the node built and abandoned earlier builds it again from the start. No activation is refused because a build is running.

# `defra.view.generation.reactivated`: Leaving a definition ends its build, and returning to it starts another

- **Parents:** ["defra.view.generation.latest_wins"]

Deactivating the version a node is building ends its build, as does activating another version, even within one transaction. Activating that version again starts a new build of it from the start, unless its output is already served. With a node serving nothing of B and building B: deactivating B and then activating B again builds B, and the view serves B's output once that build completes; one transaction that patches the view to a new definition C and then activates B again does the same, and builds nothing of C. Activating B while it is active changes nothing (`defra.view.generation.latest_wins`).

# `defra.view.generation.restart`: A build a stop interrupts runs again

- **Parents:** ["defra.view.generation"]

A build that runs when the node stops or is killed runs again, from the start, once the node starts again, without a request: until it completes, the view returns what it returned before. The restart first settles the actions the stop left unfinished, and only then starts the builds owed, so none is refused with `ActionInProgress` because of the stop; a `RefreshViews` sent right after the start waits for the same. With `View` over 1500 documents through a slow lens, and the node killed while `View`'s first build runs, `View` returns its rows after the restart.

# `defra.view.generation.failed_build`: A failed build keeps serving what it served

- **Parents:** ["defra.view.generation"]

A build that fails, such as one whose source collection was removed, leaves the view serving the output it served while the build ran, and records the failure on the build's action (`defra.view.status.build_action`). A refresh that started or joined it fails with `refresh materialized views error: <reason>`. That output is maintained during the build and after its failure as at any other time, so a source write committed while the build ran is reflected in it once drained, and nothing the failed build wrote is ever returned. When one `RefreshViews` or `AddView` builds several views and one build fails, none of them switches: each keeps serving what it served, and none is left with a build that nothing runs. Views that owe a build for any other reason, such as a patch or an activation that gives several views a new definition, or a build that a restart interrupted, are built and switched one at a time: a view whose build fails keeps serving what it served, and every other one serves its new output once its own build completes. When the failed build has an All-scope follow-up queued behind it (`defra.view.refresh.all_scope_follow_up`), the follow-up still starts, and the refreshes waiting on it get the follow-up's own result, success or failure.

# `defra.view.refresh`: Refreshing a view

- **Parents:** ["defra.view.generation"]

`RefreshViews` rebuilds each selected stored view's active definition and returns once that build completes; inside an explicit transaction it returns at once, and the build starts when the transaction commits (`defra.view.atomic_materialization`). A caller whose deadline passes first stops waiting; the build goes on and completes. A view stored `OnDemand` has nothing to refresh, and refreshing it builds nothing (it only clears a truncated mark, `defra.view.truncate.view`). A refresh whose build is abandoned or replaced while it waits, whether it started the build, joined it or is waiting on a queued follow-up, fails rather than returning as if its output were built: with `refresh materialized views error: the build of view <view name> was abandoned: definition <view CID> was activated` when an activation abandoned it (`defra.view.generation.latest_wins`), and with `refresh materialized views error: the build of view <view name> was abandoned: the view was truncated` when a truncate of the view replaced it (`defra.view.truncate.view`), and with `refresh materialized views error: the build of view <view name> was abandoned: the view's storage was changed to OnDemand` when a patch of the view's active version to `OnDemand` abandoned it, naming `Dagless` or `Materialized` instead when the patch was to that (`defra.view.settings.storage.change`). A refresh waiting on a view-only peer's switch also fails with `refresh materialized views error: the build of view <view name> was abandoned: the view was deleted` when the view's active version is deleted, with `refresh materialized views error: the build of view <view name> was abandoned: the view was deactivated` when a patch or a transaction deactivates the view, and with the node's own closed error when the node closes.

# `defra.view.refresh.join`: A refresh joins a running build

- **Parents:** ["defra.view.refresh"]

A refresh of a view that is not All scope while a build of its active definition runs, started by another refresh, an activation or a storage change, starts no build of its own (except a full pull on a node that has since come to hold every collection the view reads, which the refresh replaces with a rebuild, `defra.view.sync.view_only.role`): it waits for the running build and returns when that build completes, with that build's result (a failed build fails every refresh that joined it with its error), and the action list shows one build. The joined build's output includes every source write committed before the refresh was called, once drained, because maintenance applies writes to the build as it runs. A client that refreshes after every write therefore sees the view switch to a new build, never an endless restart.

# `defra.view.refresh.all_scope_follow_up`: A refresh of an All-scope view queues one follow-up build

- **Parents:** ["defra.view.refresh"]

A refresh of an All-scope view while a build of it runs queues one follow-up build, which starts when the running build completes, and the refresh returns when the follow-up completes, so its result includes every source write committed before the refresh was called. Refreshes that arrive while a follow-up is queued join that follow-up: at most one build runs and at most one waits, however many refreshes arrive.

# `defra.view.refresh.migrated_source`: A refresh after a source migration keeps an unchanged document's output

- **Parents:** ["defra.view.refresh"]

A migration of a source collection rewrites a stored source document the first time a transaction that commits reads it, and a build of a view reads a document as it is stored. A refresh of a `Dagless` view rebuilds every row, so it returns what the documents hold now. A refresh of a `Materialized` Single view keeps the version, and so the output, of every document whose fields nobody has written since the version was made. With `Numbers` holding `value` `10`, a `Materialized` view over it, and a migration that doubles `value`, a refresh after the stored document was migrated succeeds, and queries of the view still return `10`: this is a known limit (#5090), as a full rebuild would return `20`. Truncating the view and refreshing it returns `20`, and so does a refresh after the next write to that document's `value`. The refresh never leaves a view whose queries fail.

# `defra.view.truncate`: Truncate and views

- **Parents:** ["defra.view"]

Truncating is local removal: it changes what this node stores, not the replicated documents, and is never synced.

# `defra.view.truncate.view`: A truncated view is empty until refreshed or activated

- **Parents:** ["defra.view.truncate"]

Truncating a view makes every query of it return nothing, at once, and marks it truncated: the view listing shows `Truncated` `true`. A build of the view running at the truncate is abandoned, its action record disappears, and every refresh waiting on it fails (`defra.view.refresh`). While the view is truncated, source writes do not bring any of its output back, however long one waits. The next `RefreshViews` of the view, an activation of one of its definitions, or a change of its storage to another stored value starts a build from the sources this node holds; the view stays empty, with `Truncated` `true`, until that build completes, and in the same moment it returns the build's full output and `Truncated` becomes `false`. Patching the view's active version to `OnDemand` ends the truncation at once instead: its queries run live and `Truncated` becomes `false` (`defra.view.settings.storage.change`). For a view that is not All scope, a source write committed while that build runs is reflected in its output once drained. An All-scope build shows the sources as they were when it read them, and a later write shows at the next refresh (`defra.view.maintenance.all_scope`). A build that fails or is abandoned leaves the view empty and truncated. For a view stored `OnDemand`, which stores nothing, a truncate only sets the mark, so queries return nothing, and a refresh or an activation clears it at once, with no build, after which queries run live again.

# `defra.view.truncate.source`: Truncating a source collection leaves its views unchanged

- **Parents:** ["defra.view.truncate"]

Truncating a view's source collection, in full or with a filter, leaves every stored view over it returning the same output, the truncated documents' outputs included, and owes the views no maintenance. A view stored `OnDemand` has no stored output to keep: its next query runs live over the documents this node still holds, so it drops the truncated documents' outputs at once. A later refresh of a view, or a later write that reruns a group the truncated documents were in, recomputes from the documents this node still holds, so it drops their outputs.

# `defra.view.settings`: The three local view settings

- **Parents:** ["defra.view"]

Each node chooses, per view, three settings: `ViewStorage` (`Dagless`, `OnDemand`, `Materialized`; default `Dagless` for a view added on this node, `OnDemand` for one received from a peer), `ViewHeadMerge` (`Off`, `ReExecute`; default `Off`) and `ViewSourceRetention` (`PreserveHistory`, `NoHistory`; default `NoHistory`). Each is set by a directive in the view's SDL when the view is added, or later by `patch_collection`.

# `defra.view.settings.set`: Setting them by directive and by patch

- **Parents:** ["defra.view.settings"]

`@storage(mode: Dagless | OnDemand | Materialized)`, `@headMerge(mode: Off | ReExecute)` and `@sourceRetention(mode: PreserveHistory | NoHistory)` on a view's type in its SDL set `ViewStorage`, `ViewHeadMerge` and `ViewSourceRetention`; a view without a directive gets the default. `@dagless` on a view's type is shorthand for `@storage(mode: Dagless)` (`defra.view.settings.storage.dagless_directive`). Each value appears, as its name in a JSON string (`"ViewStorage": "OnDemand"`), on the view's collection version in every API that returns one: HTTP, the CLI, the C API, the embedded API and the browser client. A `replace` of `ViewStorage`, `ViewHeadMerge` or `ViewSourceRetention` on the view's collection version through `patch_collection` changes it, under the `patch-collection` NAC permission, as every patch. `defradb sdl generate` takes the three directives on any type of its input, which may define views, and generates the same types as without them.

# `defra.view.settings.local`: The settings are local and never make a version

- **Parents:** ["defra.view.settings"]

Changing one of the three settings, by patch, changes only this node's record of the view: the view's version ID is unchanged, no new collection version is listed, and no peer's value changes. A new version of a view, made on this node or received over P2P, is given this node's values from the version active on this node at the moment it is made or arrives, not from its parent definition; a view's first version received over P2P, with no version active here before it, is stored `OnDemand`, so no node stores another node's view, or shows documents a policy on this node hides, without being told to, and gets the defaults of the other two settings. An inactive version's values can be patched before it is activated, and activating it keeps them as they are. Patching a setting to the value it has succeeds and changes nothing.

# `defra.view.settings.directive_refusals`: Invalid directives are refused

- **Parents:** ["defra.view.settings"]

A directive whose `mode` is not one of its values fails the add, naming the directive, the value and the allowed values: `invalid @storage mode 'Cached': expected one of Dagless, OnDemand, Materialized`, `invalid @headMerge mode 'Always': expected one of Off, ReExecute`, `invalid @sourceRetention mode 'All': expected one of PreserveHistory, NoHistory`. A directive with no `mode` argument fails with `@storage directive requires a 'mode' argument` (and the same for `@headMerge` and `@sourceRetention`). One of the three directives on a type that is not a view, in an add of collections, fails with `@storage is only allowed on a view. Collection: User` (and the same for `@headMerge` and `@sourceRetention`). Through `AddView` each refusal comes as `view SDL parse error: <refusal>`. A refused add creates nothing. `@materialized(if: …)`, which `@storage` replaces, fails with `@materialized is replaced by @storage: use @storage(mode: Dagless) or @storage(mode: OnDemand). Collection: UserView`. `@dagless` beside `@storage` with another mode fails as `defra.view.settings.storage.dagless_directive` describes. `@storage(mode: OnDemand)` or `@storage(mode: Dagless)` beside `@downsample` fails with `downsampled collections must be materialized. Collection: <name>`.

# `defra.view.settings.patch_refusals`: Invalid patched values are refused

- **Parents:** ["defra.view.settings"]

A patch that sets one of the three fields to a value outside its enum fails, naming the field, the value and the allowed values: `invalid patch: ViewStorage 'Cached' is not one of Dagless, OnDemand, Materialized`, `invalid patch: ViewHeadMerge 'Always' is not one of Off, ReExecute`, `invalid patch: ViewSourceRetention 'All' is not one of PreserveHistory, NoHistory`. On a collection that is not a view, setting `ViewStorage` to `OnDemand` fails with `non-materialized collections are not supported. Collection: User`, as setting `IsMaterialized` false does in Go, and setting `ViewStorage` to `Dagless`, or `ViewHeadMerge` or `ViewSourceRetention` to anything but its default, fails with `invalid patch: ViewHeadMerge is only allowed on a view. Collection: User` (naming the field patched). A patch that fails changes nothing.

# `defra.view.settings.storage`: `ViewStorage`

- **Parents:** ["defra.view.settings"]

`ViewStorage` says how this node holds a view's output.

# `defra.view.settings.storage.wire`: `ViewStorage` replaces `IsMaterialized`

- **Parents:** ["defra.view.settings.storage"]

A collection version carries `ViewStorage` in place of `IsMaterialized` in every API that returns or patches one (HTTP, CLI, C API, embedded API, browser client); no response has an `IsMaterialized` key, and a patch of `IsMaterialized` fails as a patch of any unknown field does. A collection that is not a view has `ViewStorage` `Materialized`. The rules Go applies to `IsMaterialized` apply to `ViewStorage`, with `OnDemand` where Go says not materialized: a view stored `Dagless` or `Materialized` cannot have a policy (`materialized views do not support ACP. Collection: <name>`). This deliberately diverges from Go's wire format; the `go-http` testo client maps `ViewStorage` and `@storage` to Go's `IsMaterialized` and `@materialized` (`Dagless`, which stores a view as Go's materialized views are stored, is Go's `true`), or skips the scenario where they do not map, and the C API change carries the `c-api:break` label.

# `defra.view.settings.storage.on_demand`: An `OnDemand` view runs over the documents this node holds

- **Parents:** ["defra.view.settings.storage"]

A view stored `OnDemand` stores nothing: each query runs the view's query and lens over the source documents this node holds at that moment, so it always reflects every committed write, and in an explicit transaction that transaction's own writes too. It is never refused for lack of source documents: on a node that holds a source collection's definition but none of its documents it returns nothing. On a node that does not hold a source collection's definition a query of it fails, naming the collection (`collection not found: Users`), until the collection is added or the view is patched to `Materialized` and pulled from a peer (`defra.view.sync.view_only.role`). It has no build and no owed maintenance; a truncate of it only sets the truncated mark (`defra.view.truncate.view`).

# `defra.view.settings.storage.materialized`: `Dagless` and `Materialized` store the view

- **Parents:** ["defra.view.settings.storage"]

A view stored `Dagless` or `Materialized` stores its output and is built, maintained and refreshed as `defra.view.generation` and `defra.view.maintenance` describe. A query returns the same documents from either. They differ in what is stored: `Dagless` keeps the output as plain rows and nothing else (`defra.view.settings.storage.dagless`), and `Materialized` keeps it as view blocks with a tree over them, which is what syncs (`defra.view.sync`) and takes many times the space. A stored output holds the values the view's query and lens return live, which are JSON values, so no output holds a NaN or an infinity: an `AVG` over no values is `0` in a stored view as in a live query. The one exception is a float negative zero, which view blocks hold, and a query of a view stored in them returns, as `0`, since DAG-CBOR has no negative zero (`defra.view.sync.admission.invalid`): a `Materialized` view over a `Float` field holding `-0.0` returns `0` where a live query of the field, or a `Dagless` or `OnDemand` view, returns negative zero (`defra.query.float_json_boundary`). This deliberately diverges from Go, whose materialized view returns `-0.0` as a live query does.

# `defra.view.settings.storage.dagless`: A `Dagless` view is stored as plain rows

- **Parents:** ["defra.view.settings.storage"]
- **Scenarios:** ["view::settings::dagless::an_added_view_is_dagless_and_a_refresh_follows_its_sources", "view::settings::dagless::changing_the_storage_rebuilds_the_view", "view::settings::dagless::it_reads_encrypted_documents_until_it_is_materialized", "view::settings::dagless::a_node_without_its_sources_cannot_build_it"]

A view stored `Dagless`, the default for a view added with `AddView`, keeps its output as plain rows, one per output document: no view block, no group head and no view-level tree is written, and refreshing it adds nothing to the store beyond the new rows, whose predecessors are removed in the background. It never syncs (`defra.view.sync.on_demand`), so each node that stores one builds it from its own source documents. With `UserView` over `User { name }` and `John`, `UserView` returns `John` once added, still returns `John` after `John` is renamed `Johnny`, and `Johnny` after `RefreshViews`, as a materialized view does in Go.

It holds the encrypted source documents the node can decrypt, as an ordinary query returns them, where a `Materialized` view skips them (`defra.view.encrypted_skip`). With `Ada` unencrypted and `Bea` encrypted on the node that created both, `UserView` returns both, and only `Ada` once it is patched to `Materialized` and rebuilt.

A node that does not hold every collection the view reads (`defra.view.sync.view_only.role`) cannot build it. `AddView`, `RefreshViews` or the build an activation or a patch starts then fails with `view <view name> cannot be built: this node does not hold every collection it reads, and its ViewStorage is Dagless; add the collections, or set ViewStorage to Materialized to pull the view from peers`, and the view returns what it did before: nothing, for a new one.

# `defra.view.settings.storage.dagless_directive`: `@dagless` on a view sets its storage

- **Parents:** ["defra.view.settings.storage", "defra.dagless.directive"]
- **Scenarios:** ["view::settings::dagless::the_directive_is_shorthand_for_the_storage_mode", "view::settings::dagless::the_directive_beside_another_mode_is_refused"]

`type UserView @dagless { name: String }` in `AddView` is `type UserView @storage(mode: Dagless) { name: String }`: the view reports `"ViewStorage": "Dagless"` and no `IsDagless`, has the version and collection IDs it has without the directive, since how a node stores a view is no part of the view's definition, and can be patched to another `ViewStorage`. Beside `@storage` with another mode it fails with `view SDL parse error: @dagless is @storage(mode: Dagless) on a view, so it cannot be combined with @storage(mode: Materialized). Collection: UserView`, whichever comes first. Patching `IsDagless` on a view fails as on any collection (`defra.dagless.directive`). On a collection that is not a view `@dagless` keeps its own meaning (`defra.dagless.directive`), as it does beside `@downsample`, which refuses it (`defra.dagless.refused`).

# `defra.view.settings.storage.nesting`: A stored output nests at most 126 levels

- **Parents:** ["defra.view.settings.storage"]

An output document of a stored view may hold objects and arrays inside each other up to 126 levels deep, the document itself being the first. A build that produces a deeper one fails, as any failed build does (`defra.view.generation.failed_build`), with `view output nests <depth> levels; maximum is 126`. With a view over a `JSON` field `meta`, a source document whose `meta` is 125 arrays one inside the other gives an output of 126 levels, which is stored and returned as a live query returns it; one with 126 arrays fails the `AddView` or `RefreshViews` with `refresh materialized views error: view output nests 127 levels; maximum is 126`. A view stored `OnDemand` stores nothing and has no such limit. 126 is the deepest output that every node can read back from a view block (`defra.view.sync.admission.invalid`), so every node uses the same limit and it is not configurable. It holds for a `Dagless` view too, so patching one to `Materialized` never fails on it. This deliberately diverges from Go, which has no such limit.

# `defra.view.settings.storage.change`: Changing `ViewStorage`

- **Parents:** ["defra.view.settings.storage"]

These rules are for a patch of the view's active version. Patching it from `OnDemand` to `Dagless` or `Materialized` starts a full build, shown as a build action; until it completes, queries of the view still run live (or return nothing if the view is truncated, and the mark clears when the build completes), and afterwards they read the stored output. They run live inside the transaction that patches it too, and go on running live after a build that fails, until a later one completes; only a truncate ends it sooner. A view that was never `OnDemand` returns nothing before its first build completes. Patching a stored view to `OnDemand` succeeds whether or not it holds output, and from then on its queries run live; the stored output is removed in the background. The patch abandons a running build, and a refresh waiting on it fails (`defra.view.refresh`). It clears a truncated mark, as activating a version stored `OnDemand` does, so a view truncated and then patched to `OnDemand`, the order Go requires to dematerialize a view, returns its live output at once. This deliberately diverges from Go, which refuses to dematerialize a view with data (`cannot dematerialize a materialized view that has data, first truncate it and then try again.`). Patching between `Dagless` and `Materialized` starts a full build too, which stores the output in its new form: until it completes, queries return the output stored before, and a build that fails leaves it. The patch abandons a running build, and a refresh waiting on it fails (`defra.view.refresh`). On a truncated view that build ends the truncation, as a refresh does. A view patched to `Materialized` syncs once that build completes, and one patched to `Dagless` stops syncing at once (`defra.view.sync.on_demand`). Patching an inactive version only saves its value, whatever the value: it starts and abandons no build, removes no stored output and changes no query result until that version is activated (`defra.view.generation.activation_storage`). With A active and stored, and B inactive, patching B to `OnDemand` leaves `UserView` returning A's stored output.

# `defra.view.settings.head_merge`: `ViewHeadMerge`

- **Parents:** ["defra.view.settings"]

`ViewHeadMerge` is accepted, stored and listed as `defra.view.settings.set` describes. Its effect, merging competing group versions received from peers by running the view again, needs view sync (stage 2 of #3647); on a node without view sync, `Off` and `ReExecute` give the same results.

# `defra.view.settings.source_retention`: `ViewSourceRetention`

- **Parents:** ["defra.view.settings"]

`ViewSourceRetention` says which source document versions the downsample GC (`gc-view`) spares for a stored view. A view over a collection that is never pruned behaves the same under every value. No value changes what a view returns: a view's output depends only on the values its query reads, so an edit to a field the view does not read changes nothing in the view, whatever versions are kept. A purge or truncate the user requests is never held back by any value.

# `defra.view.settings.source_retention.no_history`: `NoHistory` holds nothing back

- **Parents:** ["defra.view.settings.source_retention"]

Under `NoHistory`, the default, the downsample GC prunes a source collection's versions exactly as it would with no view over it, apart from the versions owed maintenance still needs (`defra.view.gc.owed_versions`). The view's output stays correct, and skipping edits the view does not read needs no older version.

# `defra.view.settings.source_retention.preserve_history`: `PreserveHistory` keeps its sources' whole history

- **Parents:** ["defra.view.settings.source_retention"]

Under `PreserveHistory`, the view is a consumer of every collection its query reads, through relations included, that lets none of that collection's history go, as a `@downsample` view with no `retention` is: the downsample GC skips those collections while the view has this value. After a GC run that starts once the view has it, `_commits` for any document in those collections lists every version it listed before, so a document that has left the view's groups is kept as well. A run already under way when the value is set may still remove the versions it had chosen.

# `defra.view.settings.source_retention.user_removal`: Purge and truncate override retention

- **Parents:** ["defra.view.settings.source_retention"]

Under every `ViewSourceRetention` value, purging a source document or truncating a source collection removes the versions the user asked to remove, those a view's groups name included. Afterwards the node behaves as under `NoHistory` for the removed versions, with one exception: a view whose `ViewHeadMerge` is `ReExecute` fetches a removed version back from a peer that still holds it when a merge needs it (`defra.view.sync.merge.re_execute`), and the node then holds that version again.

# `defra.view.gc`: Garbage collection and views

- **Parents:** ["defra.view"]

What a node removes in the background as its views change, and what it keeps for them.

# `defra.view.gc.owed_versions`: The downsample GC keeps versions owed maintenance needs

- **Parents:** ["defra.view.gc"]

The downsample GC never removes a source document version that a view's owed maintenance still names, whatever the view's `ViewSourceRetention`: a document updated and then pruned by the GC before the drain reaches the update still moves the right outputs, including out of the groups it left. Once the drain has applied the maintenance, the version is prunable as usual.

# `defra.view.gc.replaced_output`: Replaced output and old builds are reclaimed

- **Parents:** ["defra.view.gc"]

A view's superseded output, the output of a definition the node no longer serves or builds, and the stored output of an abandoned or replaced build are removed in the background, without any call, and never change what a query of the view returns: a query returns the served output from the moment it is replaced. A store's size after many refreshes of an unchanged view stays bounded by the view's current output and history, not by the number of refreshes. So on every node, one started with `defradb start` included: the nodes of a `Materialized` view's trees that no live output names are removed too, a page a minute (`defra.prolly.reclaim.schedule`).

# `defra.view.status`: View status

- **Parents:** ["defra.view"]

A node reports each view's builds in the action list, and each view's state in the view listing. Nothing is stored for the status: it is read when listed.

# `defra.view.status.build_action`: Every build is an action

- **Parents:** ["defra.view.status", "go.collection.refresh_actions"]

Every build of a view, started by `AddView`, a refresh, an activation or a change of storage, is listed by `ListActions` while it runs with `CollectionID` the view's collection ID, `Action` 2 (`REFRESH_DATASTORE`), `Subject` the view CID of the definition it builds, `Status` 1 (`IN_PROGRESS`) and, for a rebuild, an empty `Reason` and no `Pending` member; a view-only peer's switch carries the `Reason` and `Pending` of `defra.view.sync.view_only.switch_status`. A build that completes is no longer listed. A build that fails is listed with `Status` 2 (`ERRORED`) and its error as `Reason`, until the next build of that view starts, whichever definition that build is of, or until a request that leaves the view with no build to run: an activation of the definition already served, on a view that is not truncated, or of a version stored `OnDemand`, a truncate of the view, or a change of its storage to `OnDemand`. So the action list never shows more than one build of a view, running or failed. A failed build with a follow-up queued behind it (`defra.view.refresh.all_scope_follow_up`) is not listed: the follow-up is. A build that a later activation abandons, or that a truncate of the view replaces, is no longer listed. When a refresh replaces a view-only peer's running full pull with a rebuild (`defra.view.sync.view_only.role`), the pull's action is no longer listed and the rebuild's takes its place, so the two are never listed together. A refresh that joins a running build adds no action (`defra.view.refresh.join`).

# `defra.view.status.listing`: The view listing

- **Parents:** ["defra.view.status"]

`GET /api/v0/view`, `defradb client view list`, the embedded node's view listing and the C API's list every view on the node that has an active version, in name order, each as `{"Collection": <its active collection version>, "Execution": <its build action>, "Status": {"ServingDefinition": …, "Root": …, "Truncated": …, "Sync": …, "SplitGroups": …, "Staged": …}}`. `Execution` is the running or failed build's action (`defra.view.status.build_action`), or, when none, `{"CollectionID": <view collection ID>, "Action": 2, "Subject": <view CID of the active version>, "Status": 3, "Reason": ""}`. `Status` 3 there says only that no build is running or failed, not that the view has output: an `OnDemand` view, which is never built, shows it too, and `ServingDefinition` and `Truncated` say what queries return. `?name=<name>` and `--name <name>` list one view; a name that is not a view's, or is a view's with no active version, such as one received from a peer and never activated or one a user deactivated, fails with `view '<name>' does not exist`, with HTTP status 404. Such a view's versions are still listed as inactive collection versions. Every field is read on one snapshot. With NAC enabled the listing needs permission `list-view` (`go.acp.nac.gates.views`).

# `defra.view.status.listing.fields`: What each status field holds

- **Parents:** ["defra.view.status.listing"]

`ServingDefinition` is the view CID of the definition whose output queries return, or `null` before the view's first build completes and for an `OnDemand` view; for a stored view that is truncated it is the view CID of the version that was active at the truncate, though queries return nothing. `Root` is one hash over every view block the output queries return is made of, as 64 lowercase hexadecimal digits, or `null` when the view holds no view blocks: one stored `OnDemand` or `Dagless`, one that is not Single scope or reads a view or a `@dagless` collection, and one that has stored none, such as a truncated view or one over no documents. Two nodes that list the same `Root` for a view serve the same view blocks of it, and so return the same output: nodes that built the same definition from the same source documents with the same histories, and a view-only peer that took the view from a node and holds all it serves. Different roots do not always mean different output, as view blocks record their history too: with `UserView` over `User { name }` returning `John`, renaming `John` to `Johnny` and refreshing, then renaming back and refreshing, returns `John` under another `Root`. `Truncated` is `true` from a truncate of the view until the build that ends it completes, or, for an `OnDemand` view, until the next refresh or activation (`defra.view.truncate.view`); a patch of a truncated stored view to `OnDemand` makes it `false` at once (`defra.view.settings.storage.change`); `false` otherwise. `Sync` is `{"Eligible": true, "Reason": ""}` when the view is eligible for sync on this node (`defra.view.sync.eligibility`), and otherwise `{"Eligible": false, "Reason": <text>}`, where `<text>` is the refusal adding the view to the node's P2P collections would give (`defra.view.sync.eligibility.policy_refusal`, `defra.view.sync.eligibility.scope_refusal`, `defra.view.sync.on_demand`) or, for a truncated view, the text of `defra.view.sync.eligibility.truncated`, or, when the output served was built from collections the node no longer holds as they were, the text of `defra.view.sync.eligibility.built_sources`; it follows the commit that changes eligibility (`defra.view.sync.eligibility.becomes_ineligible`). `SplitGroups` is the number of the view's output groups whose versions compete, which is 0 on a node that receives no view blocks from peers. `Staged` is the number of view versions received from peers and not yet admitted, which is 0 on a node without view sync. A view-only peer's switch, listed as `Execution` while it runs, carries the `Reason` and `Pending` of `defra.view.sync.view_only.switch_status`, `Pending` being the entries of the answering peer's answer not yet admitted. Counts are numbers, never `null`.
