# `defra.view`: Local views

- **Parents:** ["defra"]

How one node builds, maintains, stores, truncates and reports its views, with no P2P (stage 1 of #3647). Two behaviours deliberately diverge from Go, and each is listed in `.github/testo/divergences.txt` with the Go tests it affects: a stored view whose scope is not All follows its sources without `RefreshViews` (`defra.view.maintenance.follow`), and a view's `IsMaterialized` flag is replaced by the three-way `ViewStorage` setting (`defra.view.settings.storage.wire`).

A view definition is named by its view CID: the CID that covers its query, its lens, and the source collection versions and migrations its query reads through, so a change to any of them gives the view a new definition. A view's scope is the net of its lens's declared scope and its query's derived scope (`defra.view.grouping`): Single, grouped, or All.

# `defra.view.maintenance`: Stored views follow their sources

- **Parents:** ["defra.view"]

A view that stores its output (`ViewStorage` `Materialized` or `MaterializedPerPull`) and whose scope is not All is maintained after each source write commits, never inside it. An All-scope view changes only when it is refreshed. A view stored `OnDemand` stores nothing and needs no maintenance.

# `defra.view.maintenance.follow`: A non-All view reflects a source write shortly after it commits

- **Parents:** ["defra.view.maintenance"]

With `User { name: String }` holding `John` and a view `UserView { name: String }` over `User { name }` with no lens, creating `Fred`, then waiting until the view's owed maintenance is zero (`defra.view.maintenance.owed`), makes `UserView { name }` return `John` and `Fred` with no `RefreshViews`; updating `Fred` to `Fredrick` and waiting again returns `John` and `Fredrick`; deleting `John` and waiting again returns only `Fredrick`. A document whose update makes a root filter in the view's query stop matching leaves the view once drained, and one that starts matching joins it. A write is never refused or slowed by a view's maintenance, and adding a view over a collection raises no write's conflict rate: maintenance reads no view state inside the source write. Before the drain reaches a write, a query of the view may still return the output from before it. This deliberately diverges from Go, where a materialized view never reflects a source write until `RefreshViews` (`TestView_SimpleMaterialized_DoesNotAutoUpdate`).

# `defra.view.maintenance.explicit_txn`: A view does not show its own transaction's source writes

- **Parents:** ["defra.view.maintenance"]

Inside an explicit transaction that creates a source document, a query of a stored view over that collection does not return the document's output, before or after any other statement of the transaction; once the transaction commits, the view returns it after the drain, as for any write. A transaction that rolls back leaves the view as it was. A view stored `OnDemand` runs its query in the reading transaction, so it does return the transaction's own writes.

# `defra.view.maintenance.grouped`: A change to one input reruns every output that depends on it

- **Parents:** ["defra.view.maintenance"]

Once drained, every output of a grouped view is what a full refresh would give. With `Author { name: String books: [Book] }` and `Book { title: String author: Author }` and a view over `Author { name _count(books: {}) }`, adding a book by `Ann` raises `Ann`'s count by one; deleting it lowers the count again; moving a book from `Ann` to `Bob` (updating its `author`) lowers `Ann`'s count and raises `Bob`'s, in the same drain. With a view over `Book { title author { _count(books: {}) } }`, adding a book by `Ann` changes the count shown on every book by `Ann`. A view over a `groupBy` query changes the group whose key values a written document has, and, when the write changes a key value, the group it left. A view whose lens declares `Fn` reruns the whole lens group the written document's query output falls in, and the group it left. A filter inside a relation does not take a document out of its groups: with `Author { name books(filter: {published: {_eq: true}}) { title } _count(books: {}) }`, publishing a book adds it to its author's `books` and leaves the count unchanged. Several writes to one group drained together give one rerun, not one per write. An edit that changes only fields the view's query does not read changes nothing in the view: no output, no build action, no owed maintenance left behind once drained.

# `defra.view.maintenance.all_scope`: An All-scope view changes only when refreshed

- **Parents:** ["defra.view.maintenance"]

A source write never changes an All-scope view. A view is All scope when its lens is (a lens whose modules declare nothing is All, `defra.view.grouping.lens_scope`) or its query is (top-level aggregates over a whole collection, or `order`, `limit` or `offset` in the view's query, `defra.view.grouping.query_scope`). With a view over `User(order: {name: ASC}) { name }` holding `John`, creating `Fred` leaves the view returning only `John`, however long one waits and whatever the view's owed maintenance, which stays zero; `RefreshViews` then returns `Fred` and `John`. A downsampled view (`@downsample`) also changes when the node's scheduled refresh refreshes it (`defra.downsample.refresh.background`). Between refreshes an All-scope view is stale, as every materialized view is in Go.

# `defra.view.maintenance.owed`: Owed maintenance is visible until drained

- **Parents:** ["defra.view.maintenance"]

Each committed source write owes one unit of maintenance to every stored, non-All view over its collection, until the drain has applied or discarded it; a truncated view is owed units too. The view listing's `MaintenanceOwed` (`defra.view.status.listing`) and the gauge `defradb.view.maintenance.owed`, labelled by view, both report how many units a view is owed; both are always 0 for an All-scope view and an `OnDemand` view, and both return to 0 once the drain catches up with the writes, with no further call. While a view is truncated and no build of it runs, the drain discards the units it reaches without bringing any output back (`defra.view.truncate.view`): with a view truncated just after a write to its source, `MaintenanceOwed` can read 1, then returns to 0 with the view still returning nothing. Once the owed maintenance of a stored, non-All view that is not truncated is 0, a query of it returns every write committed before it reached 0; an `OnDemand` view, which runs its query live, returns them at once. A testo scenario that writes and then queries a view waits, with a deadline, until the view's owed maintenance is 0; a wait whose deadline passes fails the scenario with the view's name and its last `MaintenanceOwed`.

# `defra.view.grouping`: A view's scope comes from its lens and its query

- **Parents:** ["defra.view"]

A view's scope decides which outputs a source write reruns, and whether the view is maintained at all (`defra.view.maintenance`). The lens declares its scope; the database derives the query's from its shape when the view is added; the two combine into the view's scope.

# `defra.view.grouping.lens_scope`: Each lens module declares its scope

- **Parents:** ["defra.view.grouping"]

A lens module declares its scope through an exported function `shared_state`, which takes no arguments and returns an `i32`: `0` All, `1` Single, `2` Fn. A module that does not export it is All. The declaration is read once per module when the view is added, before the module's parameters are set, so it cannot depend on them. The lens pipeline's net scope is: Single when every module is Single; All when any module is All; Fn, grouped by the first module's `group` export, when the first module is Fn and every other module is Single; and All for any other mix that includes Fn (two or more Fn modules, or an Fn module after another module). A view whose lens is Single resets the lens between query outputs, so an output never depends on another query output; one whose lens is Fn resets it between lens groups, so an output never depends on a query output of another lens group.

# `defra.view.grouping.query_scope`: The query's scope is derived from its shape

- **Parents:** ["defra.view.grouping"]

A view's query is Single when it reads one collection with no relations, with or without a root filter; grouped by the root document when it selects relations without aggregates (`Author { books { title } }`); grouped by the document an aggregate hangs off when it aggregates over related documents (`Author { _count(books: {}) }`, `Book { author { _count(books: {}) } }`), by the tuple of those documents when aggregates hang off more than one (`Book { author { _count(books: {}) } publisher { _count(books: {}) } }`); grouped by the group-key values for `groupBy`; and All for top-level aggregates over a whole collection or an `order`, `limit` or `offset` on the view's query. Nothing is declared for the query. A query whose shape fits more than one of these takes the first that applies, in this order: whole collection (All), `groupBy`, more than one aggregate host, one aggregate host, relations, Single. Whatever the scope, an output depends on every source document behind it, documents the scope's key does not cover included: in a view over `Book { title author { _count(books: {}) } publisher { name } }`, grouped by author, renaming a book's publisher changes that book's output once drained.

# `defra.view.grouping.combined`: The view's scope combines the two

- **Parents:** ["defra.view.grouping"]

A view is All scope when either its lens or its query is All. Otherwise: a Single query with a Single lens gives one output group per source document; a grouped query with a Single lens gives one group per query key; and an Fn lens gives one group per value its first module's `group` export returns, whatever the query's scope. A write reruns exactly the groups the written document is or was in (`defra.view.maintenance.grouped`). A view with no lens is treated as having a Single lens.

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

When a node defines an All-scope view, by `AddView` or by activating a view definition that is All scope, it adds an ordinary index on `_docID` to each source collection the view reads that has none, so the view's builds read its input in docID order a page at a time. The index then shows in that collection's index listing like any index, with its backfill action while it builds; the view's first build waits for the backfill. An existing index on `_docID`, the user's own included, is used and no second one is added. The index belongs to the user: dropping it is never refused, and the view still gives the same output, at the cost of sorting its whole input in memory on each build. The next All-scope view definition over that collection adds it again.

# `defra.view.order`: View output order

- **Parents:** ["defra.view"]

A view gives the same items in the same order on every node that holds the same sources, whatever order the writes arrived in.

# `defra.view.order.docid_ties`: DocID is the last sort key

- **Parents:** ["defra.view.order"]

In a view's query, an `order` clause sorts documents with equal sort values by ascending docID, at the top level and in a nested list such as `books(order: {year: ASC})`; a nested `limit` or `offset` keeps the children that order puts first, ties included. A view over `User(order: {age: ASC}) { name age }` holding two users of age 30 returns them in ascending docID order on every read and every node, before and after a refresh.

# `defra.view.order.nested`: Nested lists without `order` are in docID order

- **Parents:** ["defra.view.order"]

A related list in a view's query with no `order` clause, such as `Author { name books { title } }`, lists its children in ascending docID order in every view item, however and whenever the children were written. An aggregate over related documents, such as `_sum(books: {field: price})`, adds them up in ascending docID order, so a float sum is the same on every node. A lens whose scope spans several query outputs (Fn or All) is fed them in ascending docID order of the documents behind them.

# `defra.view.order.read_order`: Read order within and across groups

- **Parents:** ["defra.view.order"]

A query of a view returns the items of one output group together, in the order its query and lens produced them; a view with a top-level `order` clause is one group (All scope) and so always reads in its sorted order. Across groups, items come in an order that is the same on every node and every read but otherwise arbitrary: without a top-level `order` clause on the view's query, no order across groups is promised. An `order` argument on the query of the view (`UserView(order: {name: ASC})`) sorts its result as for a collection.

# `defra.view.encrypted_skip`: A view skips encrypted source documents

- **Parents:** ["defra.view"]

A view, on every node and under every `ViewStorage`, evaluates no source document whose composite block, or a block of any field the view's query reads, is encrypted, whether or not this node holds the key: the document contributes no output and no value to any aggregate. A skipped document is not a member of any group, unlike a document the query's filters exclude: it has no member-tree leaf, member list or reverse index entry, so a node computes the same member roots whatever keys it holds, and a document whose new version is encrypted leaves its group as a member that leaves it does. With `User { name: String age: Int }` holding `John` unencrypted and `Fred` created with `name` encrypted, a view over `User { name }` returns only `John`, as does a view over `User { age }` when `Fred`'s document is created encrypted as a whole; a view over `User { age }` returns both when only `Fred`'s `name` is encrypted, since it reads no encrypted block. A view over `Author { name _count(books: {}) }` counts no encrypted book. An `OnDemand` view skips the same documents, so a node holding the keys returns the same output from a view as one that does not, and no view returns a decrypted value. Letting views read encrypted documents is #3857.

# `defra.view.generation`: Builds, activation and the served definition

- **Parents:** ["defra.view"]

A node serves the output of one definition of each view, its active one, and rebuilds it in full when the view is added, a new definition becomes active, the user refreshes it, or its storage changes from `OnDemand` to a stored one. A build runs beside the output it replaces: queries keep returning the previous output, never a mix of the two, until the build completes, and then return the new output from one moment on. A build is visible as an action (`defra.view.status.build_action`).

# `defra.view.generation.activation`: Activating a view definition rebuilds the view

- **Parents:** ["defra.view.generation"]

Patching a view's query or lens, which activates the new version by default, or activating another version of a view with `set_active_collection_version`, starts a build of that definition. A patch or activation of a source collection the view's query reads through, which gives the view a new definition, does the same. Until the build completes, queries of the view return the previously served definition's output; once it completes they return only the new definition's. A version received over P2P arrives inactive and is not served until a user activates it. Activating the version the node already serves, with no build running, changes nothing and starts no build.

# `defra.view.generation.latest_wins`: The latest activation wins

- **Parents:** ["defra.view.generation"]

A user can activate a view definition while another is being built. With a node serving A and building B: activating C abandons B's build (its action record disappears, and every refresh waiting on it fails, `defra.view.refresh`) and starts a build of C; activating A abandons B's build and builds nothing, A staying served; activating B again changes nothing and the running build continues. An abandoned build never becomes served, even if it would have completed first. Activating a definition the node built and abandoned earlier builds it again from the start. No activation is refused because a build is running.

# `defra.view.generation.failed_build`: A failed build keeps serving what it served

- **Parents:** ["defra.view.generation"]

A build that fails, such as one whose source collection was removed, leaves the view returning exactly the output it returned before the build started, and records the failure on the build's action (`defra.view.status.build_action`). A refresh that started or joined it fails with `refresh materialized views error: <reason>`. Maintenance of the served output goes on. When the failed build has an All-scope follow-up queued behind it (`defra.view.refresh.all_scope_follow_up`), the follow-up still starts, and the refreshes waiting on it get the follow-up's own result, success or failure.

# `defra.view.refresh`: Refreshing a view

- **Parents:** ["defra.view.generation"]

`RefreshViews` rebuilds each selected stored view's active definition and returns once that build completes. A caller whose deadline passes first stops waiting; the build goes on and completes. A view stored `OnDemand` has nothing to refresh, and refreshing it builds nothing (it only clears a truncated mark, `defra.view.truncate.view`). A refresh whose build is abandoned or replaced while it waits, whether it started the build, joined it or is waiting on a queued follow-up, fails rather than returning as if its output were built: with `refresh materialized views error: the build of view <view name> was abandoned: definition <view CID> was activated` when an activation abandoned it (`defra.view.generation.latest_wins`), and with `refresh materialized views error: the build of view <view name> was abandoned: the view was truncated` when a truncate of the view replaced it (`defra.view.truncate.view`).

# `defra.view.refresh.join`: A refresh joins a running build

- **Parents:** ["defra.view.refresh"]

A refresh of a view that is not All scope while a build of its active definition runs, started by another refresh, an activation or a storage change, starts no build of its own (except a full pull on a node that has since come to hold every collection the view reads, which the refresh replaces with a rebuild, `defra.view.sync.view_only.role`): it waits for the running build and returns when that build completes, with that build's result (a failed build fails every refresh that joined it with its error), and the action list shows one build. The joined build's output includes every source write committed before the refresh was called, once drained, because maintenance applies writes to the build as it runs. A client that refreshes after every write therefore sees the view switch to a new build, never an endless restart.

# `defra.view.refresh.all_scope_follow_up`: A refresh of an All-scope view queues one follow-up build

- **Parents:** ["defra.view.refresh"]

A refresh of an All-scope view while a build of it runs queues one follow-up build, which starts when the running build completes, and the refresh returns when the follow-up completes, so its result includes every source write committed before the refresh was called. Refreshes that arrive while a follow-up is queued join that follow-up: at most one build runs and at most one waits, however many refreshes arrive.

# `defra.view.truncate`: Truncate and views

- **Parents:** ["defra.view"]

Truncating is local removal: it changes what this node stores, not the replicated documents, and is never synced.

# `defra.view.truncate.view`: A truncated view is empty until refreshed or activated

- **Parents:** ["defra.view.truncate"]

Truncating a view makes every query of it return nothing, at once, and marks it truncated: the view listing shows `Truncated` `true`. A build of the view running at the truncate is abandoned, its action record disappears, and every refresh waiting on it fails (`defra.view.refresh`). While the view is truncated, source writes do not bring any of its output back, however long one waits. The next `RefreshViews` of the view, an activation of one of its definitions, or a change of its storage from `OnDemand` to a stored one starts a build from the sources this node holds; the view stays empty, with `Truncated` `true`, until that build completes, and in the same moment it returns the build's full output and `Truncated` becomes `false`. A source write committed while that build runs is reflected in its output once drained. A build that fails or is abandoned leaves the view empty and truncated. For a view stored `OnDemand`, which stores nothing, a truncate only sets the mark, so queries return nothing, and a refresh or an activation clears it at once, with no build, after which queries run live again.

# `defra.view.truncate.source`: Truncating a source collection leaves its views unchanged

- **Parents:** ["defra.view.truncate"]

Truncating a view's source collection, in full or with a filter, leaves every view over it returning the same output, the truncated documents' outputs included, and owes the views no maintenance. A later refresh of a view, or a later write that reruns a group the truncated documents were in, recomputes from the documents this node still holds, so it drops their outputs.

# `defra.view.settings`: The three local view settings

- **Parents:** ["defra.view"]

Each node chooses, per view, three settings: `ViewStorage` (`OnDemand`, `MaterializedPerPull`, `Materialized`; default `Materialized`), `ViewHeadMerge` (`Off`, `ReExecute`; default `Off`) and `ViewSourceRetention` (`PreserveHistory`, `PreviousGroup`, `NoHistory`; default `NoHistory`). Each is set by a directive in the view's SDL when the view is added, or later by `patch_collection`.

# `defra.view.settings.set`: Setting them by directive and by patch

- **Parents:** ["defra.view.settings"]

`@storage(mode: OnDemand | MaterializedPerPull | Materialized)`, `@headMerge(mode: Off | ReExecute)` and `@sourceRetention(mode: PreserveHistory | PreviousGroup | NoHistory)` on a view's type in its SDL set `ViewStorage`, `ViewHeadMerge` and `ViewSourceRetention`; a view without a directive gets the default. Each value appears, as its name in a JSON string (`"ViewStorage": "OnDemand"`), on the view's collection version in every API that returns one: HTTP, the CLI, the C API, the embedded API and the browser client. A `replace` of `ViewStorage`, `ViewHeadMerge` or `ViewSourceRetention` on the view's collection version through `patch_collection` changes it, under the `patch-collection` NAC permission, as every patch.

# `defra.view.settings.local`: The settings are local and never make a version

- **Parents:** ["defra.view.settings"]

Changing one of the three settings, by patch, changes only this node's record of the view: the view's version ID is unchanged, no new collection version is listed, and no peer's value changes. A new version of a view, made on this node or received over P2P, is given this node's values from the version active on this node at the moment it is made or arrives, not from its parent definition; a view's first version received over P2P, with no version active here before it, gets the defaults. An inactive version's values can be patched before it is activated, and activating it keeps them as they are. Patching a setting to the value it has succeeds and changes nothing.

# `defra.view.settings.directive_refusals`: Invalid directives are refused

- **Parents:** ["defra.view.settings"]

A directive whose `mode` is not one of its values fails the add, naming the directive, the value and the allowed values: `invalid @storage mode 'Cached': expected one of OnDemand, MaterializedPerPull, Materialized`, `invalid @headMerge mode 'Always': expected one of Off, ReExecute`, `invalid @sourceRetention mode 'All': expected one of PreserveHistory, PreviousGroup, NoHistory`. A directive with no `mode` argument fails with `@storage directive requires a 'mode' argument` (and the same for `@headMerge` and `@sourceRetention`). One of the three directives on a type that is not a view, in an add of collections, fails with `@storage is only allowed on a view. Collection: User` (and the same for `@headMerge` and `@sourceRetention`). Through `AddView` each refusal comes as `view SDL parse error: <refusal>`. A refused add creates nothing. `@materialized(if: …)`, which `@storage` replaces, fails with `@materialized is replaced by @storage: use @storage(mode: Materialized) or @storage(mode: OnDemand). Collection: UserView`. `@storage(mode: OnDemand)` beside `@downsample` fails with `downsampled collections must be materialized. Collection: <name>`.

# `defra.view.settings.patch_refusals`: Invalid patched values are refused

- **Parents:** ["defra.view.settings"]

A patch that sets one of the three fields to a value outside its enum fails, naming the field, the value and the allowed values: `invalid patch: ViewStorage 'Cached' is not one of OnDemand, MaterializedPerPull, Materialized`, `invalid patch: ViewHeadMerge 'Always' is not one of Off, ReExecute`, `invalid patch: ViewSourceRetention 'All' is not one of PreserveHistory, PreviousGroup, NoHistory`. On a collection that is not a view, setting `ViewStorage` to `OnDemand` fails with `non-materialized collections are not supported. Collection: User`, as setting `IsMaterialized` false does in Go, and setting `ViewStorage` to `MaterializedPerPull`, or `ViewHeadMerge` or `ViewSourceRetention` to anything but its default, fails with `invalid patch: ViewHeadMerge is only allowed on a view. Collection: User` (naming the field patched). A patch that fails changes nothing.

# `defra.view.settings.storage`: `ViewStorage`

- **Parents:** ["defra.view.settings"]

`ViewStorage` says how this node holds a view's output.

# `defra.view.settings.storage.wire`: `ViewStorage` replaces `IsMaterialized`

- **Parents:** ["defra.view.settings.storage"]

A collection version carries `ViewStorage` in place of `IsMaterialized` in every API that returns or patches one (HTTP, CLI, C API, embedded API, browser client); no response has an `IsMaterialized` key, and a patch of `IsMaterialized` fails as a patch of any unknown field does. A collection that is not a view has `ViewStorage` `Materialized`. The rules Go applies to `IsMaterialized` apply to `ViewStorage`, with `OnDemand` where Go says not materialized: a view stored `Materialized` or `MaterializedPerPull` cannot have a policy (`materialized views do not support ACP. Collection: <name>`). This deliberately diverges from Go's wire format; the `go-http` testo client maps `ViewStorage` and `@storage` to Go's `IsMaterialized` and `@materialized`, or skips the scenario where they do not map, and the C API change carries the `c-api:break` label.

# `defra.view.settings.storage.on_demand`: An `OnDemand` view runs over the documents this node holds

- **Parents:** ["defra.view.settings.storage"]

A view stored `OnDemand` stores nothing: each query runs the view's query and lens over the source documents this node holds at that moment, so it always reflects every committed write, and in an explicit transaction that transaction's own writes too. It is never refused for lack of source documents: on a node that holds a source collection's definition but none of its documents it returns nothing. It has no build and no owed maintenance; a truncate of it only sets the truncated mark (`defra.view.truncate.view`).

# `defra.view.settings.storage.materialized`: `Materialized` and `MaterializedPerPull` store the view

- **Parents:** ["defra.view.settings.storage"]

A view stored `Materialized` (the default) or `MaterializedPerPull` stores its output and is built, maintained and refreshed as `defra.view.generation` and `defra.view.maintenance` describe. On a node without view sync the two behave the same: they differ only in how the node answers a peer's pull, which is stage 2 of #3647.

# `defra.view.settings.storage.change`: Changing `ViewStorage`

- **Parents:** ["defra.view.settings.storage"]

Patching a view from `OnDemand` to `Materialized` or `MaterializedPerPull` starts a full build, shown as a build action; until it completes, queries of the view still run live (or return nothing if the view is truncated, and the mark clears when the build completes), and afterwards they read the stored output. Patching a stored view to `OnDemand` succeeds whether or not it holds output, and from then on its queries run live; the stored output is removed in the background. This deliberately diverges from Go, which refuses to dematerialize a view with data (`cannot dematerialize a materialized view that has data, first truncate it and then try again.`). Patching between `Materialized` and `MaterializedPerPull` changes no query result and starts no build.

# `defra.view.settings.head_merge`: `ViewHeadMerge`

- **Parents:** ["defra.view.settings"]

`ViewHeadMerge` is accepted, stored and listed as `defra.view.settings.set` describes. Its effect, merging competing group versions received from peers by running the view again, needs view sync (stage 2 of #3647); on a node without view sync, `Off` and `ReExecute` give the same results.

# `defra.view.settings.source_retention`: `ViewSourceRetention`

- **Parents:** ["defra.view.settings"]

`ViewSourceRetention` says which source document versions the downsample GC (`gc-view`) spares for a stored view. A view over a collection that is never pruned behaves the same under every value. No value changes what a view returns: a view's output depends only on the values its query reads, so an edit to a field the view does not read changes nothing in the view, whatever versions are kept. A purge or truncate the user requests is never held back by any value.

# `defra.view.settings.source_retention.no_history`: `NoHistory` holds nothing back

- **Parents:** ["defra.view.settings.source_retention"]

Under `NoHistory`, the default, the downsample GC prunes a source collection's versions exactly as it would with no view over it, apart from the versions owed maintenance still needs (`defra.view.gc.owed_versions`). The view's output stays correct, and skipping edits the view does not read needs no older version.

# `defra.view.settings.source_retention.previous_group`: `PreviousGroup` keeps the current and previous group versions' inputs

- **Parents:** ["defra.view.settings.source_retention"]

Under `PreviousGroup`, the downsample GC keeps, for each member document of the view, the version this node last processed for the view and the one it processed before that: after it runs, `_commits` for a source document still lists those two versions. A refresh's rebuild keeps them too: once the rebuilt output is served, the versions behind the output it replaced are still kept, until the next change to the group replaces that output in turn.

# `defra.view.settings.source_retention.preserve_history`: `PreserveHistory` keeps every group version's inputs

- **Parents:** ["defra.view.settings.source_retention"]

Under `PreserveHistory`, the downsample GC keeps every version of every document that is a member of the view's output groups: after it runs, `_commits` for such a document lists every version it listed before.

# `defra.view.settings.source_retention.user_removal`: Purge and truncate override retention

- **Parents:** ["defra.view.settings.source_retention"]

Under every `ViewSourceRetention` value, purging a source document or truncating a source collection removes the versions the user asked to remove, those a view's groups name included. Afterwards the node behaves as under `NoHistory` for the removed versions.

# `defra.view.gc`: Garbage collection and views

- **Parents:** ["defra.view"]

What a node removes in the background as its views change, and what it keeps for them.

# `defra.view.gc.owed_versions`: The downsample GC keeps versions owed maintenance needs

- **Parents:** ["defra.view.gc"]

The downsample GC never removes a source document version that a view's owed maintenance still names, whatever the view's `ViewSourceRetention`: a document updated and then pruned by the GC before the drain reaches the update still moves the right outputs, including out of the groups it left. Once the drain has applied the maintenance, the version is prunable as usual.

# `defra.view.gc.replaced_output`: Replaced output and old builds are reclaimed

- **Parents:** ["defra.view.gc"]

A view's superseded output, the output of a definition the node no longer serves or builds, and the stored output of an abandoned or replaced build are removed in the background, without any call, and never change what a query of the view returns: a query returns the served output from the moment it is replaced. A store's size after many refreshes of an unchanged view stays bounded by the view's current output and history, not by the number of refreshes.

# `defra.view.status`: View status

- **Parents:** ["defra.view"]

A node reports each view's builds in the action list, and each view's state in the view listing. Nothing is stored for the status: it is read when listed.

# `defra.view.status.build_action`: Every build is an action

- **Parents:** ["defra.view.status", "go.collection.refresh_actions"]

Every build of a view, started by `AddView`, a refresh, an activation or a change of storage, is listed by `ListActions` while it runs with `CollectionID` the view's collection ID, `Action` 2 (`REFRESH_DATASTORE`), `Subject` the view CID of the definition it builds, `Status` 1 (`IN_PROGRESS`) and, for a rebuild, an empty `Reason` and no `Pending` member; a view-only peer's switch carries the `Reason` and `Pending` of `defra.view.sync.view_only.switch_status`. A build that completes is no longer listed. A build that fails is listed with `Status` 2 (`ERRORED`) and its error as `Reason`, until the next build of that view starts. A build that a later activation abandons, or that a truncate of the view replaces, is no longer listed. A refresh that joins a running build adds no action (`defra.view.refresh.join`).

# `defra.view.status.listing`: The view listing

- **Parents:** ["defra.view.status"]

`GET /api/v0/view`, `defradb client view list`, the embedded node's view listing and the C API's list every view on the node, in name order, each as `{"Collection": <its active collection version>, "Execution": <its build action>, "Status": {"ServingDefinition": …, "Truncated": …, "Sync": …, "MaintenanceOwed": …, "SplitGroups": …, "Staged": …, "PeerDefinitions": …}}`. `Execution` is the running or failed build's action (`defra.view.status.build_action`), or, when none, `{"CollectionID": <view collection ID>, "Action": 2, "Subject": <served view CID>, "Status": 3, "Reason": ""}`. `?name=<name>` and `--name <name>` list one view; a name that is not a view's fails with `view '<name>' does not exist`, with HTTP status 404. Every field is read on one snapshot. With NAC enabled the listing needs permission `list-view` (`go.acp.nac.gates.views`).

# `defra.view.status.listing.fields`: What each status field holds

- **Parents:** ["defra.view.status.listing"]

`ServingDefinition` is the view CID of the definition whose output queries return, or `null` before the view's first build completes and for an `OnDemand` view. `Truncated` is `true` from a truncate of the view until the build that ends it completes, or, for an `OnDemand` view, until the next refresh or activation (`defra.view.truncate.view`); `false` otherwise. `Sync` is `{"Eligible": true, "Reason": ""}` when the view is eligible for sync on this node (`defra.view.sync.eligibility`), and otherwise `{"Eligible": false, "Reason": <text>}`, where `<text>` is the refusal adding the view to the node's P2P collections would give (`defra.view.sync.eligibility.policy_refusal`, `defra.view.sync.on_demand`) or, for a truncated view, the text of `defra.view.sync.eligibility.truncated`; it follows the commit that changes eligibility (`defra.view.sync.eligibility.becomes_ineligible`). `MaintenanceOwed` is the number of source writes noted for the view and not yet drained (`defra.view.maintenance.owed`). `SplitGroups` is the number of the view's output groups whose versions compete, which is 0 on a node that receives no view blocks from peers. `Staged` is the number of view versions received from peers and not yet admitted, which is 0 on a node without view sync. `PeerDefinitions` lists, in ascending order, the view CIDs of definitions peers answered this node's pulls with that this node does not serve (`defra.view.sync.peer_definitions`): an empty list on a node that has had no such answer since it started, never `null`. A view-only peer's switch, listed as `Execution` while it runs, carries the `Reason` and `Pending` of `defra.view.sync.view_only.switch_status`, `Pending` being the entries of the answering peer's answer not yet admitted. Counts are numbers, never `null`.
