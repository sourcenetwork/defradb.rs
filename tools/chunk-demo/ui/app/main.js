// The router: hash routes, one view mounted at a time, and a registry so #/ask and #/highlights can plug in.
import { renderHome } from "./home.js";
import { renderReader } from "./reader.js";
import { renderAsk } from "./ask.js";
import { renderHighlights } from "./highlights.js";
import { renderDevices } from "./devices.js";
import { renderBook } from "./book.js";
import { syncTheme } from "./store.js";

const host = document.getElementById("app");
const routes = [];
let unmount = null;
let token = 0;

export function registerRoute(name, render) {
  const i = routes.findIndex((r) => r.name === name);
  const entry = { name, render };
  if (i >= 0) routes[i] = entry;
  else routes.push(entry);
}

/** "#/read/abc?at=120" → { path: ["read", "abc"], query: URLSearchParams }. */
function parse() {
  const raw = location.hash.replace(/^#\/?/, "");
  const [pathPart, queryPart] = raw.split("?");
  const path = pathPart.split("/").filter(Boolean).map((p) => {
    try {
      return decodeURIComponent(p);
    } catch {
      return p;
    }
  });
  return { path, query: new URLSearchParams(queryPart ?? "") };
}

async function route() {
  const { path, query } = parse();
  const mine = ++token;
  const old = unmount;
  unmount = null;
  try {
    await old?.();
  } catch {}

  document.body.classList.toggle("home", path.length === 0);
  host.innerHTML = "";
  window.scrollTo(0, 0);
  // stale toasts belong to the page we left; the upload tray outlives routes
  document.querySelectorAll(".toast").forEach((n) => n.remove());
  syncTheme();

  const name = path[0] ?? "home";
  const handler = routes.find((r) => r.name === name);
  if (!handler) {
    notFound();
    return;
  }
  try {
    const out = await handler.render(host, {
      id: path[1],
      query,
      r: path.slice(1),
      param: (k) => query.get(k),
    });
    if (mine === token) unmount = typeof out === "function" ? out : null;
  } catch (e) {
    if (mine !== token) return;
    host.innerHTML = `<div class="fail">
      <h2>That page did not load</h2>
      <p>${escapeText(e?.message ?? e)}</p>
      <a class="pill acc" href="#/">Back to your shelf</a></div>`;
  }
}

function escapeText(s) {
  return String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
}

function notFound() {
  host.innerHTML = `<div class="fail">
    <h2>There is nothing here</h2>
    <p>That address does not match a page in Folio.</p>
    <a class="pill acc" href="#/">Back to your shelf</a></div>`;
}

registerRoute("home", async (el) => renderHome(el));
registerRoute("read", async (el, ctx) => renderReader(el, { id: ctx.id, at: ctx.param("at") }));
registerRoute("book", async (el, ctx) => renderBook(el, { id: ctx.id }));
registerRoute("ask", async (el, ctx) => renderAsk(el, { q: ctx.param("q"), books: ctx.param("books"), passages: ctx.param("passages"), plain: ctx.param("plain"), grouped: ctx.param("grouped"), mode: ctx.param("mode") }));
registerRoute("highlights", async (el) => renderHighlights(el));
registerRoute("devices", async (el) => renderDevices(el));

addEventListener("hashchange", () => void route());
syncTheme();
void route();
