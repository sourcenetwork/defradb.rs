// The ask page: passage search across the whole library, grouped by book.
import { busy, esc } from "../js/core.js";
import { call, calm } from "./store.js";
import { cover } from "./covers.js";

const NO_MODEL = "Search needs the embedding model. Start Ollama and restart the app.";
const NOTHING = "Nothing close to that yet.";

export async function renderAsk(host, params = {}) {
  const q = String(params.q ?? "").trim();

  host.innerHTML = `
  <div class="wrap">
    <header class="home-head">
      <a class="brand" href="#/" aria-label="Folio, home">
        <span><h1 class="brand-name">Folio</h1><div class="brand-tag">ask your library</div></span>
      </a>
      <div class="head-actions">
        <a class="pill" href="#/highlights">Highlights</a>
        <a class="pill" href="/explorer.html">Under the hood</a>
      </div>
    </header>

    <section class="hero">
      <form class="askbar" id="askform">
        <label class="sr" for="ask">Ask your library</label>
        <input id="ask" name="q" type="search" placeholder="Ask your library anything…" autocomplete="off" enterkeyhint="search" value="${esc(q)}">
        <button class="primary" type="submit">Ask</button>
      </form>
    </section>

    <div class="ask-out" id="ask-out"></div>
  </div>`;

  const field = host.querySelector("#ask");
  const out = host.querySelector("#ask-out");
  let dead = false;
  let run = 0;

  host.querySelector("#askform").addEventListener("submit", (e) => {
    e.preventDefault();
    const text = field.value.trim();
    if (!text) return field.focus();
    const next = `#/ask?q=${encodeURIComponent(text)}`;
    // the same query is already the route, so the hash would not change and would not fire
    if (location.hash === next) return void search(text);
    location.hash = next; // the route mounts the page again with the new query
  });

  const onKey = (e) => {
    if (e.key !== "/" || e.metaKey || e.ctrlKey || e.altKey) return;
    const t = e.target;
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(t?.tagName ?? "") || t?.isContentEditable) return;
    e.preventDefault();
    field.focus();
  };
  document.addEventListener("keydown", onKey);

  async function search(text) {
    const mine = ++run;
    out.innerHTML = busy("Searching your library…");
    let res;
    try {
      res = await call("/ask", { body: { text, limit: 20 } });
    } catch (e) {
      if (mine === run && !dead) out.innerHTML = `<p class="err">${esc(failure(e))}</p>`;
      return;
    }
    if (mine === run && !dead) paint(res);
  }

  function paint(res) {
    const rows = Array.isArray(res?.results) ? res.results : [];
    const when = timeLine(res);
    if (!rows.length) {
      out.innerHTML = `<p class="note">${NOTHING}</p>${when}`;
      return;
    }
    const sims = rows.map((r) => Number(r.sim) || 0);
    const lo = Math.min(...sims);
    const hi = Math.max(...sims);
    const words = wordsOf(q);
    out.innerHTML = "";
    for (const [bookID, list] of groupByBook(rows)) out.append(bookGroup(bookID, list, lo, hi, words));
    out.insertAdjacentHTML("beforeend", when);
  }

  if (q) void search(q);
  else out.innerHTML = `<p class="note">Ask about something you remember from a book. The search reads meaning, not exact words.</p>`;

  return () => {
    dead = true;
    document.removeEventListener("keydown", onKey);
  };
}

const failure = (e) => (/search needs ollama/i.test(calm(e)) ? NO_MODEL : calm(e));

/** Books keyed by id, in the order of their best result. */
function groupByBook(rows) {
  const by = new Map();
  for (const r of [...rows].sort((a, b) => (Number(b.sim) || 0) - (Number(a.sim) || 0))) {
    const k = String(r.bookID ?? "");
    if (!by.has(k)) by.set(k, []);
    by.get(k).push(r);
  }
  return by;
}

/** The query's shortest words are too common to be worth marking. */
function wordsOf(text) {
  return [...new Set(String(text).toLowerCase().match(/[a-z0-9']{3,}/g) ?? [])];
}

function emphasise(text, words) {
  if (!words.length) return esc(text);
  const alts = words.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|");
  const re = new RegExp(`\\b(${alts})\\b`, "gi");
  // the capture group puts the matches at the odd indexes of split()
  return text.split(re).map((part, i) => (i % 2 ? `<mark class="hit">${esc(part)}</mark>` : esc(part))).join("");
}

function timeLine(res) {
  const ms = Math.round(Number(res?.ms));
  if (!Number.isFinite(ms)) return "";
  const embed = Math.round(Number(res?.embedMs));
  const tail = Number.isFinite(embed) && embed > 0 ? `, plus ${embed} ms to understand the question` : "";
  return `<p class="found-line">Found in ${ms} ms${tail}</p>`;
}

function bookGroup(bookID, list, lo, hi, words) {
  const first = list[0];
  const sec = document.createElement("section");
  sec.className = "group";

  const head = document.createElement("div");
  head.className = "group-head";
  const meta = document.createElement("div");
  meta.className = "group-meta";
  meta.innerHTML = `<div class="group-title">${esc(first.title || "Untitled")}</div>
    <div class="group-author">${esc(first.author || "")}</div>`;
  const open = document.createElement("a");
  open.className = "pill";
  open.href = `#/read/${encodeURIComponent(bookID)}`;
  open.textContent = "Read";
  head.append(cover({ title: first.title, author: first.author }, "sm"), meta, open);
  sec.append(head);

  for (const r of list) sec.append(passage(r, lo, hi, words));
  return sec;
}

function passage(r, lo, hi, words) {
  const a = document.createElement("a");
  a.className = "passage";
  a.href = `#/read/${encodeURIComponent(String(r.bookID ?? ""))}?at=${Number(r.offset) || 0}`;
  // the page's own best and worst results set the ends of the bar, so the spread reads at a glance
  const t = hi > lo ? ((Number(r.sim) || 0) - lo) / (hi - lo) : 1;
  const width = Math.round(8 + 92 * Math.max(0, Math.min(1, t)));
  a.innerHTML = `<div class="passage-top"><span class="passage-ch">${esc(r.chapter || "Opening")}</span>
      <span class="match" aria-hidden="true"><i style="width:${width}%"></i></span></div>
    <div class="passage-text">${emphasise(String(r.text ?? ""), words)}</div>`;
  return a;
}
