// "More like this" for a result or a highlight, and the collapsed panel that says what a search cost.
import { esc, hl } from "../js/core.js";

export const SIMILAR_LIMIT = 5;

/** The body of a similar-passage request: the passage id when there is one, else the highlight's. */
export function similarBody(source = {}, limit = SIMILAR_LIMIT) {
  const body = { limit };
  if (source.chunkID) body.chunkID = String(source.chunkID);
  else if (source.highlightID) body.highlightID = String(source.highlightID);
  return body;
}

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

/** What the panel shows: a wait, the passages, or why there are none. */
export function similarPanelHTML(reply = null, error = "") {
  if (error) return `<div class="sim-panel"><p class="err">${esc(error)}</p></div>`;
  if (!reply) return `<div class="sim-panel"><p class="note">Looking for passages like this…</p></div>`;
  const rows = Array.isArray(reply.rows) ? reply.rows : [];
  const book = String(reply.title ?? "");
  const where = book ? `“${esc(book)}”` : "this passage";
  if (!rows.length) return `<div class="sim-panel"><p class="note">Nothing else reads like ${where}.</p></div>`;
  return `<div class="sim-panel">
      <p class="sim-said">${rows.length} passage${rows.length === 1 ? "" : "s"} like ${where}, in ${Number(reply.ms) || 0} ms</p>
      ${rows.map(similarRowHTML).join("")}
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

/** Fills a panel with the nearest passages once; a second click on the same one costs nothing. */
export async function fillSimilar(panel, call, source, limit = SIMILAR_LIMIT) {
  if (!panel || panel.dataset.state === "loading" || panel.dataset.state === "done") return;
  panel.dataset.state = "loading";
  panel.innerHTML = similarPanelHTML();
  try {
    const reply = await call("/similar", { body: similarBody(source, limit) });
    panel.dataset.state = "done";
    panel.innerHTML = similarPanelHTML(reply);
  } catch (e) {
    panel.dataset.state = "error";
    panel.innerHTML = similarPanelHTML(null, String(e?.message ?? e));
  }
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

/** The button that opens this passage's neighbours, and the panel it fills in place. */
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
  button.addEventListener("click", () => {
    panel.hidden = !panel.hidden;
    const open = !panel.hidden;
    button.setAttribute("aria-expanded", String(open));
    button.textContent = open ? "Hide similar passages" : "More like this";
    if (open) void fillSimilar(panel, call, source);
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
