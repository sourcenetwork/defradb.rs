// "More like this" for a result or a highlight, and the collapsed panel that says what a search cost.
import { esc, hl } from "../js/core.js";

export const SIMILAR_LIMIT = 5;

/** The body of a similar-passage request: the passage id when there is one, else the highlight's, and the other-books choice. */
export function similarBody(source = {}, limit = SIMILAR_LIMIT, otherBooksOnly = false) {
  const body = { limit };
  if (source.chunkID) body.chunkID = String(source.chunkID);
  else if (source.highlightID) body.highlightID = String(source.highlightID);
  if (otherBooksOnly === true) body.otherBooksOnly = true;
  return body;
}

/** The switch that holds the passages to the other books, off unless the reader turns it on. */
export const similarSwitchHTML = (on = false) =>
  `<label class="sim-other"><input type="checkbox" data-sim-other${on ? " checked" : ""}> Other books only</label>`;

/** What the disclosure explains for a similar reply: the query the node answered, its variables and its time. */
export const similarHoodRun = (reply = {}) => ({
  query: String(reply.query ?? ""),
  variables: reply.variables,
  searchMs: reply.ms,
  what: reply.otherBooksOnly ? "in other books" : "",
});

/** True when the result or highlight carries something the node can look a passage up by. */
export const canFindSimilar = (source = {}) => Boolean(source.chunkID || source.highlightID);

/** One similar passage: which book it is in, how close it scored, and its words. */
export function similarRowHTML(row = {}) {
  const bookID = String(row.bookID ?? "");
  const title = String(row.title ?? "") || "Untitled";
  const author = String(row.author ?? "");
  const sim = row.sim == null || !Number.isFinite(Number(row.sim)) ? "" : Number(row.sim).toFixed(3);
  const text = String(row.text ?? "");
  return `<a class="sim-row" href="#/read/${encodeURIComponent(bookID)}">
    <span class="sim-head"><b>${esc(title)}</b>${sim ? `<span class="sim-score">${esc(sim)}</span>` : ""}</span>
    ${author ? `<span class="sim-author">${esc(author)}</span>` : ""}
    <span class="sim-text">${esc(text.length > 280 ? `${text.slice(0, 280)}…` : text)}</span>
  </a>`;
}

/** What the panel shows: a wait, the passages, or why there are none, with the switch that scopes it. */
export function similarPanelHTML(reply = null, error = "", otherBooksOnly = false) {
  const control = `<div class="sim-tools">${similarSwitchHTML(otherBooksOnly)}</div>`;
  if (error) return `<div class="sim-panel"><p class="err">${esc(error)}</p>${control}</div>`;
  if (!reply) return `<div class="sim-panel"><p class="note">Looking for passages like this…</p>${control}</div>`;
  const rows = Array.isArray(reply.rows) ? reply.rows : [];
  const book = String(reply.title ?? "");
  const where = book ? `“${esc(book)}”` : "this passage";
  const scope = otherBooksOnly ? " in another book" : "";
  if (!rows.length) return `<div class="sim-panel"><p class="note">Nothing${scope || " else"} reads like ${where}.</p>${control}</div>`;
  return `<div class="sim-panel">
      <p class="sim-said">${rows.length} passage${rows.length === 1 ? "" : "s"}${scope} like ${where}, in ${Number(reply.ms) || 0} ms</p>
      ${rows.map(similarRowHTML).join("")}
      ${control}
    </div>`;
}

/** The executed query answered as the plan says: an index read, a scan, or no index to read. */
export function indexVerdict(facts) {
  const f = facts ?? {};
  const used = String(f.vectorIndex ?? "");
  const fallback = String(f.fallback ?? "");
  if (used && !fallback) return `read ${used}`;
  if (fallback) return `scanned everything, gave up: ${fallback}`;
  const field = String(f.unused?.field ?? "");
  if (field) return `no index read for ${field}${f.unused?.reason ? ` (${f.unused.reason})` : ""}`;
  return "no vector index in the plan";
}

/** The counters worth a reader's glance, in the order they happened, as the node counted them. */
export function hoodFacts(facts) {
  const f = facts ?? {};
  return [
    ["Passages read", f.docFetches ?? 0],
    ["Fields read", f.fieldFetches ?? 0],
    ["Index entries read", f.indexFetches ?? 0],
    ["Iterations", f.iterations],
    ["Vector index", indexVerdict(f)],
    ["Results returned", f.results],
    ["Plan executions", f.planExecutions],
  ];
}

/** A line saying how long the search took and how long the explained re-run took. */
export function timingLine(run = {}) {
  const parts = [];
  if (Number.isFinite(Number(run.searchMs))) parts.push(`the node answered the search in ${Math.round(Number(run.searchMs))} ms`);
  if (Number.isFinite(Number(run.embedMs)) && Number(run.embedMs) > 0) parts.push(`${Math.round(Number(run.embedMs))} ms of that was understanding the question`);
  if (Number.isFinite(Number(run.explainMs))) parts.push(`this explained re-run took ${Math.round(Number(run.explainMs))} ms`);
  if (Number.isFinite(Number(run.dims)) && Number(run.dims) > 0) parts.push(`${Number(run.dims)}-dimensional vector`);
  return parts.join(" · ");
}

/** The whole disclosure: what the search cost, then the exact query the node ran. */
export function hoodHTML(run = {}) {
  const facts = Array.isArray(run.facts) ? run.facts : [];
  const said = timingLine(run);
  const what = String(run.what ?? "");
  return `<details class="hood"${run.open ? " open" : ""}>
      <summary>Under the hood${what ? ` <span class="hood-what">${esc(what)}</span>` : ""}</summary>
      <div class="hood-body">
        ${said ? `<p class="hood-when">${esc(said)}</p>` : ""}
        <dl class="hood-facts">${facts
          .map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v == null || v === "" ? "—" : v)}</dd>`)
          .join("")}</dl>
        <pre class="gql">${hl(String(run.query ?? ""))}</pre>
      </div>
    </details>`;
}

/** Fills a panel with the nearest passages, again whenever the other-books switch changes. */
export async function fillSimilar(panel, call, source, limit = SIMILAR_LIMIT, otherBooksOnly = false) {
  if (!panel) return;
  // Only the newest request may write the panel, so a switch turned mid-flight is not overwritten by the reply it replaced.
  const mine = (Number(panel.dataset.run) || 0) + 1;
  panel.dataset.run = String(mine);
  panel.dataset.state = "loading";
  panel.innerHTML = similarPanelHTML(null, "", otherBooksOnly);
  try {
    const reply = await call("/similar", { body: similarBody(source, limit, otherBooksOnly) });
    if (panel.dataset.run !== String(mine)) return;
    panel.dataset.state = "done";
    panel.innerHTML = similarPanelHTML(reply, "", otherBooksOnly);
    // A "more like this" costs a query of its own, so it gets its own counters rather than the search's.
    panel.append(hoodFor(call, reply));
  } catch (e) {
    if (panel.dataset.run !== String(mine)) return;
    panel.dataset.state = "error";
    panel.innerHTML = similarPanelHTML(null, String(e?.message ?? e), otherBooksOnly);
  }
}

/** The disclosure a similar reply earns: this query's own panel, explained again only when a reader opens it. */
function hoodFor(call, reply = {}) {
  const box = document.createElement("div");
  box.className = "hood-holder";
  const run = similarHoodRun(reply);
  box.innerHTML = hoodHTML(run);
  box.querySelector("details")?.addEventListener("toggle", (e) => {
    if (e.target.open) void fillHood(box, call, run);
  });
  return box;
}

/** Runs the exact search query again under execute explain, the first time the reader opens it. */
export async function fillHood(box, call, run = {}) {
  if (!box || box.dataset.state === "loading" || box.dataset.state === "done" || box.dataset.state === "error") return;
  box.dataset.state = "loading";
  box.innerHTML = hoodHTML({ ...run, open: true, facts: [] });
  try {
    const out = await call("/explain", { body: { query: String(run.query ?? ""), variables: run.variables } });
    if (out.facts?.errors?.length) throw new Error(out.facts.errors.join("; "));
    box.dataset.state = "done";
    box.innerHTML = hoodHTML({ ...run, open: true, query: out.query ?? run.query, explainMs: out.ms, facts: hoodFacts(out.facts) });
  } catch (e) {
    box.dataset.state = "error";
    box.innerHTML = `<div class="hood"><p class="err">${esc(String(e?.message ?? e))}</p></div>`;
  }
}

/** The button that opens this passage's neighbours, the switch that scopes them, and the panel it fills in place. */
export function mountSimilar(host, call, source) {
  if (!host || !canFindSimilar(source)) return null;
  const button = document.createElement("button");
  button.type = "button";
  button.className = "sim-open";
  button.textContent = "More like this";
  button.setAttribute("aria-expanded", "false");
  const panel = document.createElement("div");
  panel.className = "sim-holder";
  panel.hidden = true;
  let otherBooksOnly = false;
  button.addEventListener("click", () => {
    panel.hidden = !panel.hidden;
    const open = !panel.hidden;
    button.setAttribute("aria-expanded", String(open));
    button.textContent = open ? "Hide similar passages" : "More like this";
    if (open) void fillSimilar(panel, call, source, SIMILAR_LIMIT, otherBooksOnly);
  });
  // The switch lives inside the panel, which is rewritten on every fill, so it is read off the panel.
  panel.addEventListener("change", (e) => {
    if (!e.target.closest("[data-sim-other]")) return;
    otherBooksOnly = e.target.checked;
    void fillSimilar(panel, call, source, SIMILAR_LIMIT, otherBooksOnly);
  });
  host.append(button, panel);
  return { button, panel };
}

/** "Under the hood", filled the first time a reader opens it rather than on every search. */
export function mountHood(host, call, run = {}) {
  if (!host) return null;
  const box = document.createElement("div");
  box.className = "hood-holder";
  box.innerHTML = hoodHTML(run);
  const details = box.querySelector("details");
  const once = () => {
    details.removeEventListener("toggle", once);
    if (details.open) void fillHood(box, call, run);
  };
  details?.addEventListener("toggle", once);
  host.append(box);
  return box;
}
