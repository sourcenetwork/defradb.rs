import { test } from "node:test";
import assert from "node:assert/strict";
import {
  SIMILAR_DEFAULT,
  SIMILAR_MAX,
  chunkForHighlight,
  explainFacts,
  highlightBookID,
  highlightBookQuery,
  similarLimit,
  similarOtherBooks,
  similarPassages,
  similarQuery,
  similarVariables,
  unusedWarning,
  withExplain,
} from "../lib/similar.ts";
import {
  canFindSimilar,
  fillSimilar,
  hoodFacts,
  hoodHTML,
  indexVerdict,
  mountSimilar,
  similarBody,
  similarHoodRun,
  similarPanelHTML,
  similarRowHTML,
  similarSwitchHTML,
  timingLine,
} from "../ui/app/similar.js";

const passage = (over: Record<string, unknown> = {}) => ({
  chunkID: "c1",
  bookID: "b1",
  title: "Moby Dick",
  author: "Melville",
  sim: 0.9,
  text: "The whale rose.",
  ...over,
});

const row = (over: Record<string, unknown> = {}) => ({
  _docID: "c1",
  _sourceID: "b1",
  source: { _docID: "b1", title: "Moby Dick", author: "Melville" },
  sim: 0.5,
  text: "a passage",
  ...over,
});

/* ---------- the limit ---------- */

test("a missing or unreadable limit falls back to the default", () => {
  assert.equal(similarLimit(undefined), SIMILAR_DEFAULT);
  assert.equal(similarLimit(null), SIMILAR_DEFAULT);
  assert.equal(similarLimit(""), SIMILAR_DEFAULT);
  assert.equal(similarLimit("many"), SIMILAR_DEFAULT);
  assert.equal(similarLimit(NaN), SIMILAR_DEFAULT);
});

test("a limit is held between one and what the panel can list", () => {
  assert.equal(similarLimit(0), 1);
  assert.equal(similarLimit(-8), 1);
  assert.equal(similarLimit(3), 3);
  assert.equal(similarLimit(SIMILAR_MAX + 40), SIMILAR_MAX);
  assert.equal(similarLimit("4"), 4);
  assert.equal(similarLimit(2.4), 2);
});

/* ---------- the explained re-run ---------- */

test("execute explain is added to the operation, after its name and variables", () => {
  assert.equal(withExplain("query { Book { title } }"), "query @explain(type: execute) { Book { title } }");
  assert.equal(
    withExplain("query Named ($id: String) { Book(docID: $id) { title } }"),
    "query Named ($id: String) @explain(type: execute) { Book(docID: $id) { title } }",
  );
});

test("a query that already asks to be explained is left exactly as it was", () => {
  const asked = "query @explain(type: execute) { Book { title } }";
  assert.equal(withExplain(asked), asked);
  assert.equal(withExplain(withExplain("query { Book { title } }")), withExplain("query { Book { title } }"));
});

test("the query the node ran is echoed back, so the counters describe that same text", () => {
  const sent = "query {\n  Book__body_chunk(order: {_alias: {sim: DESC}}, limit: 6) { _docID }\n}";
  const explained = withExplain(sent);
  // everything after the operation keyword is untouched, the embedding literal included
  assert.ok(explained.endsWith(sent.slice(sent.indexOf("{"))));
});

/* ---------- what the passages were ---------- */

test("the passage asked about is left out and empty passages are dropped", () => {
  const data = { Book__body_chunk: [row({ _docID: "c1" }), row({ _docID: "c2" }), row({ _docID: "c3", text: "" })] };
  assert.deepEqual(
    similarPassages(data, "c1").map((r) => r.chunkID),
    ["c2"],
  );
  assert.deepEqual(
    similarPassages(data).map((r) => r.chunkID),
    ["c1", "c2"],
  );
});

test("a reply with no rows is no passages rather than a failure", () => {
  assert.deepEqual(similarPassages(null), []);
  assert.deepEqual(similarPassages({}), []);
  assert.deepEqual(similarPassages({ Book__body_chunk: null }), []);
});

test("each passage keeps the book it came from and its title", () => {
  const [one] = similarPassages({ Book__body_chunk: [row()] });
  assert.equal(one.bookID, "b1");
  assert.equal(one.title, "Moby Dick");
  assert.equal(one.sim, 0.5);
});

/* ---------- resolving a highlight to its passage ---------- */

test("a highlight resolves to the shortest chunk still holding its words", () => {
  const chunks = [
    { _docID: "long", text: "Before the whale rose the crew had argued about the money." },
    { _docID: "short", text: "the whale rose" },
    { _docID: "other", text: "a completely unrelated sentence" },
  ];
  assert.equal(chunkForHighlight(chunks, "the whale rose"), "short");
});

test("a highlight no passage holds resolves to nothing, not to a guess", () => {
  const chunks = [{ _docID: "a", text: "the whale rose" }];
  assert.equal(chunkForHighlight(chunks, "a whale that never was"), "");
  assert.equal(chunkForHighlight(chunks, ""), "");
  assert.equal(chunkForHighlight([], "the whale rose"), "");
});

test("surrounding whitespace in the stored highlight does not stop the match", () => {
  const chunks = [{ _docID: "a", text: "the whale rose at dawn" }];
  assert.equal(chunkForHighlight(chunks, "  the whale rose \n"), "a");
});

/* ---------- a highlight's book, which is a relation ---------- */

test("a highlight's book is asked for as a relation, since Highlight has no bookID field", () => {
  assert.match(highlightBookQuery, /Highlight\(docID: \$id\)/);
  assert.match(highlightBookQuery, /book \{ _docID \}/);
  assert.doesNotMatch(highlightBookQuery, /\bbookID\b/);
});

test("a highlight's book id is read through the relation, and a lost book reads as empty", () => {
  assert.equal(highlightBookID({ book: { _docID: "b1" }, text: "a" }), "b1");
  assert.equal(highlightBookID({ book: null, text: "a" }), "");
  assert.equal(highlightBookID({ text: "a" }), "");
  assert.equal(highlightBookID(undefined), "");
});

/* ---------- other books only ---------- */

test("the other-books switch is off unless a request says otherwise", () => {
  assert.equal(similarOtherBooks(), false);
  assert.equal(similarOtherBooks(undefined), false);
  assert.equal(similarOtherBooks(null), false);
  assert.equal(similarOtherBooks(""), false);
  assert.equal(similarOtherBooks("false"), false);
  assert.equal(similarOtherBooks("0"), false);
  assert.equal(similarOtherBooks(true), true);
  assert.equal(similarOtherBooks(1), true);
  assert.equal(similarOtherBooks("1"), true);
  assert.equal(similarOtherBooks("true"), true);
  assert.equal(similarOtherBooks("on"), true);
});

test("a similar query filters the source book out only when the reader asked for other books", () => {
  const every = similarQuery("[1,2]", 6);
  const other = similarQuery("[1,2]", 6, true);
  assert.doesNotMatch(every, /filter:/);
  assert.match(other, /filter: \{_sourceID: \{_ne: \$id\}\}/);
  // the node declares the filter as ID, so a $id: String here fails the whole query
  assert.match(other, /query \(\$id: ID\)/);
  // the vector and the limit are the same either way, so only the scope changed
  assert.match(every, /limit: 6/);
  assert.match(other, /limit: 6/);
  assert.match(every, /SIMILARITY\(body_v: \{vector: \[1,2\]\}\)/);
  assert.match(other, /SIMILARITY\(body_v: \{vector: \[1,2\]\}\)/);
});

test("the source book travels as a variable only when it is being left out", () => {
  assert.equal(similarVariables(false, "b1"), undefined);
  assert.deepEqual(similarVariables(true, "b1"), { id: "b1" });
});

/* ---------- the execute-explain counters ---------- */

test("counters are summed across the plan and single values are read once", () => {
  const res = {
    data: {
      explain: {
        executionSuccess: true,
        planExecutions: 2,
        sizeOfResult: 1,
        operationNode: [
          { docFetches: 3, fieldFetches: 9, indexFetches: 6, iterations: 7 },
          { docFetches: 4, fieldFetches: 1 },
        ],
      },
    },
  };
  const facts = explainFacts(res);
  assert.equal(facts.docFetches, 7);
  assert.equal(facts.fieldFetches, 10);
  assert.equal(facts.indexFetches, 6);
  assert.equal(facts.iterations, 7);
  assert.equal(facts.results, 1);
  assert.equal(facts.planExecutions, 2);
  assert.equal(facts.executionSuccess, true);
  assert.deepEqual(facts.executionErrors, []);
  assert.deepEqual(facts.errors, []);
});

test("a plan that read the vector index is told apart from one that gave up", () => {
  const used = explainFacts({ data: { scan: { vectorIndex: "Book__body_chunk_body_v_ASC" } } });
  assert.equal(used.vectorIndex, "Book__body_chunk_body_v_ASC");
  assert.equal(used.fallback, null);
  assert.equal(used.indexed, true);

  const gaveUp = explainFacts({ data: { scan: { vectorIndex: "Book__body_chunk_body_v_ASC", fallback: "budget" } } });
  assert.equal(gaveUp.indexed, false);
  assert.equal(explainFacts({ data: { scan: { fallback: "ranOut" } } }).indexed, false);
  assert.equal(explainFacts({ data: { scan: {} } }).indexed, false);
});

test("a reply that failed is not read as a plan that read nothing", () => {
  const facts = explainFacts({ data: null, errors: [{ message: "SIMILARITY needs a limit" }, "a bare string"] });
  assert.deepEqual(facts.errors, ["SIMILARITY needs a limit", "a bare string"]);
  assert.equal(facts.executionSuccess, null);
  assert.equal(facts.results, null);
  assert.equal(facts.iterations, null);
});

test("execution errors are reported beside a successful plan", () => {
  const facts = explainFacts({ data: { executionSuccess: false, executionErrors: ["bad field"] } });
  assert.equal(facts.executionSuccess, false);
  assert.deepEqual(facts.executionErrors, ["bad field"]);
});

test("the VECTOR_INDEX_UNUSED warning is read from the response extensions", () => {
  const res = {
    data: { Book__body_chunk: [] },
    extensions: {
      warnings: [
        {
          code: "VECTOR_INDEX_UNUSED",
          message: "similarity query on field 'body_v' did not use the vector index",
          detail: { field: "body_v", reason: "filter" },
        },
      ],
    },
  };
  assert.deepEqual(unusedWarning(res), { field: "body_v", reason: "filter" });
  assert.deepEqual(explainFacts(res).unused, { field: "body_v", reason: "filter" });
  assert.equal(unusedWarning({ extensions: { warnings: [{ code: "SOMETHING_ELSE" }] } }), null);
  assert.equal(unusedWarning({}), null);
});

/* ---------- what the panel shows ---------- */

test("the request names the passage when there is one and the highlight otherwise", () => {
  assert.deepEqual(similarBody({ chunkID: "c1" }), { limit: SIMILAR_DEFAULT, chunkID: "c1" });
  assert.deepEqual(similarBody({ highlightID: "h1" }), { limit: SIMILAR_DEFAULT, highlightID: "h1" });
  // a passage wins over a highlight when both travel
  assert.deepEqual(similarBody({ chunkID: "c1", highlightID: "h1" }, 3), { limit: 3, chunkID: "c1" });
  assert.deepEqual(similarBody(), { limit: SIMILAR_DEFAULT });
});

test("a result with no passage and no highlight offers no action", () => {
  assert.equal(canFindSimilar({ chunkID: "c1" }), true);
  assert.equal(canFindSimilar({ highlightID: "h1" }), true);
  assert.equal(canFindSimilar({}), false);
  assert.equal(canFindSimilar({ chunkID: "" }), false);
});

test("a panel that is waiting, or failed, says which", () => {
  assert.match(similarPanelHTML(), /Looking for passages/);
  assert.match(similarPanelHTML(null, "no vector yet"), /no vector yet/);
  assert.match(similarPanelHTML({ rows: [], title: "Moby Dick", ms: 4 }), /Nothing else reads like/);
  assert.match(similarPanelHTML({ rows: [], title: "Moby Dick", ms: 4 }, "", true), /Nothing in another book reads like/);
});

test("a filled panel names the book, the count and the time", () => {
  const html = similarPanelHTML({ title: "Moby Dick", ms: 12, rows: [passage(), passage({ chunkID: "c2" })] });
  assert.match(html, /2 passages like/);
  assert.match(html, /12 ms/);
  assert.match(html, /Moby Dick/);
  assert.match(similarPanelHTML({ title: "X", ms: 1, rows: [passage()] }), /1 passage like/);
});

test("a similar row links to its book and shows the title and the score", () => {
  const html = similarRowHTML(passage({ bookID: "b 1", title: "Moby Dick", author: "Melville", sim: 0.87654 }));
  assert.match(html, /href="#\/read\/b%201"/);
  assert.match(html, /Moby Dick/);
  assert.match(html, /Melville/);
  assert.match(html, /0\.877/);
});

test("a passage with no title says so and a long one is cut", () => {
  const html = similarRowHTML(passage({ title: "", sim: null, text: "x".repeat(400) }));
  assert.match(html, /Untitled/);
  assert.doesNotMatch(html, /sim-score/);
  assert.match(html, /…/);
});

/* ---------- the under-the-hood panel ---------- */

test("the index verdict says which of four things happened", () => {
  assert.equal(indexVerdict({ vectorIndex: "Book__body_chunk_body_v_ASC" }), "read Book__body_chunk_body_v_ASC");
  assert.match(indexVerdict({ fallback: "budget" }), /scanned everything/);
  assert.equal(indexVerdict({ unused: { field: "body_v", reason: "filter" } }), "no index read for body_v (filter)");
  assert.equal(indexVerdict({}), "no vector index in the plan");
  assert.equal(indexVerdict(null), "no vector index in the plan");
});

test("the hood lists the counters a reader can check", () => {
  const facts = hoodFacts({
    docFetches: 12,
    fieldFetches: 40,
    indexFetches: 8,
    iterations: 9,
    results: 5,
    planExecutions: 2,
  });
  const got = Object.fromEntries(facts);
  assert.equal(got["Passages read"], 12);
  assert.equal(got["Fields read"], 40);
  assert.equal(got["Index entries read"], 8);
  assert.equal(got["Iterations"], 9);
  assert.equal(got["Results returned"], 5);
  assert.equal(got["Plan executions"], 2);
  assert.equal(got["Vector index"], "no vector index in the plan");
});

test("a count the node did not report reads as zero rather than as nothing", () => {
  const got = Object.fromEntries(hoodFacts({}));
  assert.equal(got["Passages read"], 0);
  assert.equal(got["Results returned"], undefined);
});

test("a timing line says only what it was given", () => {
  assert.equal(timingLine({}), "");
  assert.match(timingLine({ searchMs: 40 }), /answered the search in 40 ms/);
  assert.match(timingLine({ searchMs: 40, embedMs: 7 }), /7 ms of that/);
  assert.match(timingLine({ explainMs: 9, dims: 768 }), /re-run took 9 ms/);
  assert.match(timingLine({ dims: 768 }), /768-dimensional/);
});

test("the hood shows the exact query and escapes it", () => {
  const html = hoodHTML({ query: "query { Book(filter: {title: {_eq: \"<script>\"}}) { title } }", facts: [["Passages read", 3]] });
  assert.match(html, /Under the hood/);
  assert.doesNotMatch(html, /<script>/);
  assert.match(html, /class="gql"/);
  assert.doesNotMatch(html, / open/);
  assert.match(hoodHTML({ query: "", open: true }), / open/);
});

test("a hood with no facts still shows the query", () => {
  const html = hoodHTML({ query: "query { Book { title } }" });
  assert.match(html, /query/);
  assert.match(html, /class="hood-facts"/);
});

test("a hood says which search it explains when a search ran more than one", () => {
  assert.match(hoodHTML({ query: "query { a }", what: "by words" }), /hood-what">by words/);
  assert.doesNotMatch(hoodHTML({ query: "query { a }" }), /hood-what/);
  assert.doesNotMatch(hoodHTML({ query: "query { a }", what: "<b>" }), /<b>/);
});

/* ---------- the switch and the hood a "more like this" earns ---------- */

test("the other-books switch is drawn unchecked, and travels only when it is on", () => {
  assert.match(similarSwitchHTML(), /data-sim-other>/);
  assert.doesNotMatch(similarSwitchHTML(), /checked/);
  assert.match(similarSwitchHTML(true), /data-sim-other checked>/);
  assert.match(similarSwitchHTML(), /Other books only/);
  assert.deepEqual(similarBody({ chunkID: "c1" }, SIMILAR_DEFAULT, false), { limit: SIMILAR_DEFAULT, chunkID: "c1" });
  assert.deepEqual(similarBody({ chunkID: "c1" }, SIMILAR_DEFAULT, true), { limit: SIMILAR_DEFAULT, chunkID: "c1", otherBooksOnly: true });
});

test("a panel offers the switch whatever state it is in", () => {
  for (const html of [similarPanelHTML(), similarPanelHTML(null, "no vector yet"), similarPanelHTML({ rows: [], title: "X", ms: 1 })]) {
    assert.match(html, /data-sim-other/);
  }
  assert.match(similarPanelHTML(), /sim-tools/);
  assert.match(similarPanelHTML({ rows: [passage()], title: "X", ms: 1 }, "", true), /passage in another book like/);
});

test("a similar reply explains its own query and names its scope", () => {
  const run = similarHoodRun({ query: "query { a }", variables: { id: "b1" }, ms: 8, otherBooksOnly: true });
  assert.equal(run.query, "query { a }");
  assert.deepEqual(run.variables, { id: "b1" });
  assert.equal(run.searchMs, 8);
  assert.equal(run.what, "in other books");
  assert.equal(similarHoodRun({}).what, "");
  assert.equal(similarHoodRun({}).query, "");
  // the disclosure it fills is a hood of this reply's own, not the search page's
  assert.match(hoodHTML(run), /Under the hood <span class="hood-what">in other books<\/span>/);
});

/* ---------- the panel the reader turns, over a stand-in for the DOM ---------- */

/** A DOM small enough to read: enough for the panel's innerHTML, its children and its listeners. */
class El {
  dataset: Record<string, string> = {};
  attrs: Record<string, string> = {};
  children: El[] = [];
  listeners: Record<string, ((e: any) => void)[]> = {};
  className = "";
  hidden = false;
  textContent = "";
  innerHTML = "";
  tagName: string;
  constructor(tag: string) {
    this.tagName = tag;
  }
  setAttribute(k: string, v: string) {
    this.attrs[k] = v;
  }
  append(...kids: El[]) {
    this.children.push(...kids);
  }
  addEventListener(type: string, fn: (e: any) => void) {
    (this.listeners[type] ??= []).push(fn);
  }
  fire(type: string, e: any) {
    for (const fn of this.listeners[type] ?? []) fn(e);
  }
  /** The only element the panel and the hood ever look up is the disclosure they were just given, so it is this one. */
  querySelector(selector: string) {
    return selector === "details" && this.innerHTML.includes("<details") ? this : null;
  }
}

const withDom = async (body: () => Promise<void>) => {
  const made: El[] = [];
  (globalThis as any).document = {
    createElement: (tag: string) => {
      const el = new El(tag);
      made.push(el);
      return el;
    },
  };
  try {
    await body();
  } finally {
    delete (globalThis as any).document;
  }
  return made;
};

/** A `call` that answers /similar and /explain and remembers what it was asked. */
function fakeApi(replies: { rows?: unknown[]; title?: string; ms?: number }[] = [{}]) {
  const asked: { path: string; body: any }[] = [];
  const call = async (path: string, opts: { body?: any } = {}) => {
    asked.push({ path, body: opts.body });
    if (path === "/explain") return { query: "query { re-explained }", ms: 3, facts: { docFetches: 2, results: 1 } };
    const reply = replies.shift() ?? {};
    return {
      chunkID: "c1",
      bookID: "b1",
      title: reply.title ?? "Moby Dick",
      ms: reply.ms ?? 7,
      rows: reply.rows ?? [passage()],
      otherBooksOnly: opts.body?.otherBooksOnly === true,
      query: "query { Book__body_chunk { _docID } }",
      variables: opts.body?.otherBooksOnly === true ? { id: "b1" } : undefined,
    };
  };
  return { call, asked };
}

test("a filled panel asks for the passages it shows and holds this reply's own hood", async () => {
  const api = fakeApi();
  let panel!: El;
  await withDom(async () => {
    panel = (globalThis as any).document.createElement("div");
    await fillSimilar(panel as any, api.call, { chunkID: "c1" }, 5, false);
  });
  assert.equal(api.asked.length, 1);
  assert.deepEqual(api.asked[0].body, { limit: 5, chunkID: "c1" });
  assert.match(panel.innerHTML, /The whale rose/);
  assert.equal(panel.dataset.state, "done");
  // The disclosure is appended beside the panel's own markup, so filling the panel never drops it.
  assert.equal(panel.children.length, 1);
  assert.equal(panel.children[0].className, "hood-holder");
  assert.match(panel.children[0].innerHTML, /Under the hood/);
  assert.match(panel.children[0].innerHTML, /Book__body_chunk/);
});

test("a hood appended to a similar panel explains that reply's query, variables and all", async () => {
  const api = fakeApi();
  let box!: El;
  await withDom(async () => {
    const panel = (globalThis as any).document.createElement("div");
    await fillSimilar(panel as any, api.call, { chunkID: "c1" }, 5, true);
    box = panel.children[0];
    box.fire("toggle", { target: { open: true } });
    await new Promise((r) => setImmediate(r));
  });
  const explain = api.asked.find((a) => a.path === "/explain");
  assert.ok(explain, "opening the hood runs the query under explain");
  assert.equal(explain.body.query, "query { Book__body_chunk { _docID } }");
  assert.deepEqual(explain.body.variables, { id: "b1" });
  assert.match(box.innerHTML, /re-explained/);
  assert.equal(box.dataset.state, "done");
});

test("turning the other-books switch asks again, and the panel says so", async () => {
  const api = fakeApi([{ title: "Moby Dick" }, { title: "Moby Dick", rows: [] }]);
  let panel!: El;
  await withDom(async () => {
    const host = (globalThis as any).document.createElement("div");
    const mounted = mountSimilar(host as any, api.call, { chunkID: "c1" })!;
    panel = mounted.panel;
    mounted.button.fire("click", {});
    await new Promise((r) => setImmediate(r));
    assert.match(panel.innerHTML, /passage like/);
    panel.fire("change", { target: { closest: () => true, checked: true } });
    await new Promise((r) => setImmediate(r));
  });
  assert.equal(api.asked.length, 2);
  assert.deepEqual(api.asked[1].body, { limit: 5, chunkID: "c1", otherBooksOnly: true });
  assert.match(panel.innerHTML, /Nothing in another book reads like/);
  assert.match(panel.innerHTML, /data-sim-other checked/);
});

test("a reply the switch has already replaced never paints the panel", async () => {
  let release!: (v: unknown) => void;
  const slow = new Promise((r) => (release = r));
  const bodies: any[] = [];
  const call = async (_path: string, opts: { body?: any } = {}) => {
    bodies.push(opts.body);
    if (bodies.length === 1) return slow;
    return { title: "Second", ms: 2, rows: [], query: "query { second }" };
  };
  let panel!: El;
  await withDom(async () => {
    panel = (globalThis as any).document.createElement("div");
    const first = fillSimilar(panel as any, call, { chunkID: "c1" }, 5, false);
    const second = fillSimilar(panel as any, call, { chunkID: "c1" }, 5, true);
    await second;
    release({ title: "First", ms: 1, rows: [passage()], query: "query { first }" });
    await first;
  });
  assert.deepEqual(bodies, [
    { limit: 5, chunkID: "c1" },
    { limit: 5, chunkID: "c1", otherBooksOnly: true },
  ]);
  assert.match(panel.innerHTML, /Nothing in other books reads like|Nothing in another book reads like/);
  assert.doesNotMatch(panel.innerHTML, /The whale rose/);
  assert.equal(panel.dataset.state, "done");
});

test("the button opens the panel once and the switch re-asks from inside it", async () => {
  const api = fakeApi([{}, {}]);
  await withDom(async () => {
    const host = (globalThis as any).document.createElement("div");
    const mounted = mountSimilar(host as any, api.call, { chunkID: "c1" })!;
    assert.equal(host.children.length, 2);
    assert.equal(mounted.panel.hidden, true);
    mounted.button.fire("click", {});
    await new Promise((r) => setImmediate(r));
    assert.equal(mounted.panel.hidden, false);
    assert.equal(mounted.button.textContent, "Hide similar passages");
    assert.equal(api.asked.length, 1);
    mounted.panel.fire("change", { target: { closest: () => true, checked: true } });
    await new Promise((r) => setImmediate(r));
    assert.equal(api.asked.length, 2);
    assert.equal(api.asked[1].body.otherBooksOnly, true);
  });
});

test("a host with nothing to look a passage up by gets no button at all", () => {
  assert.equal(mountSimilar({ append() {} } as any, async () => ({}), {}), null);
  assert.equal(mountSimilar(null as any, async () => ({}), { chunkID: "c1" }), null);
});
