// The ask page: passage search across the whole library, grouped by book or in plain similarity order.
import { busy, esc } from "../js/core.js";
import { call, calm, getAskCounts, setAskCounts, getGrouped, setGroupedPref, BOOKS_MAX, PASSAGES_MAX, PLAIN_MAX } from "./store.js";
import { cover } from "./covers.js";

const NO_MODEL = "Search needs the embedding model. Start Ollama and restart the app.";
const NOTHING = "Nothing close to that yet.";
const FLAT = "This node cannot group by book, so the passages were picked one by one.";

const onOff = (raw, fallback) => {
  if (raw === undefined || raw === null || raw === "") return fallback;
  return !(raw === "off" || raw === "false" || raw === "0" || raw === "no");
};

export async function renderAsk(host, params = {}) {
  const q = String(params.q ?? "").trim();
  const saved = getAskCounts();
  const wanted = onOff(params.grouped, getGrouped());
  setGroupedPref(wanted);
  setAskCounts({ books: params.books ?? saved.books, passages: params.passages ?? saved.passages, plain: params.plain ?? saved.plain });
  let counts = getAskCounts();
  let grouped = wanted;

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
      <div class="ask-counts">
        <label for="ask-grouped">Group by book <input id="ask-grouped" type="checkbox"${grouped ? " checked" : ""}></label>
        <label for="ask-books"${grouped ? "" : " hidden"}>Books <input id="ask-books" type="number" min="1" max="${BOOKS_MAX}" step="1" value="${counts.books}"></label>
        <label for="ask-passages"${grouped ? "" : " hidden"}>Passages per book <input id="ask-passages" type="number" min="1" max="${PASSAGES_MAX}" step="1" value="${counts.passages}"></label>
        <label for="ask-plain"${grouped ? " hidden" : ""}>Passages <input id="ask-plain" type="number" min="1" max="${PLAIN_MAX}" step="1" value="${counts.plain}"></label>
      </div>
    </section>

    <div class="ask-out" id="ask-out"></div>
  </div>`;

  const field = host.querySelector("#ask");
  const groupedField = host.querySelector("#ask-grouped");
  const booksField = host.querySelector("#ask-books");
  const passagesField = host.querySelector("#ask-passages");
  const plainField = host.querySelector("#ask-plain");
  const booksLabel = host.querySelector("label[for=ask-books]");
  const passagesLabel = host.querySelector("label[for=ask-passages]");
  const plainLabel = host.querySelector("label[for=ask-plain]");
  const out = host.querySelector("#ask-out");
  let dead = false;
  let run = 0;

  /** The page address carries the counts and the choice, so a reload or a shared link asks the same question. */
  const address = (text) =>
    `#/ask?q=${encodeURIComponent(text)}&books=${counts.books}&passages=${counts.passages}&plain=${counts.plain}&grouped=${grouped ? "on" : "off"}`;

  host.querySelector("#askform").addEventListener("submit", (e) => {
    e.preventDefault();
    const text = field.value.trim();
    if (!text) return field.focus();
    const next = address(text);
    // the same query is already the route, so the hash would not change and would not fire
    if (location.hash === next) return void search(text);
    location.hash = next; // the route mounts the page again with the new query
  });

  const applyCounts = () => {
    setAskCounts({ books: booksField.value, passages: passagesField.value, plain: plainField.value });
    counts = getAskCounts();
    booksField.value = counts.books;
    passagesField.value = counts.passages;
    plainField.value = counts.plain;
    const text = field.value.trim();
    // replaceState keeps the controls in place instead of mounting the page again on every edit
    if (text) history.replaceState(null, "", address(text));
    if (text) void search(text);
  };
  booksField.addEventListener("change", applyCounts);
  passagesField.addEventListener("change", applyCounts);
  plainField.addEventListener("change", applyCounts);

  groupedField.addEventListener("change", () => {
    grouped = groupedField.checked;
    setGroupedPref(grouped);
    booksLabel.hidden = !grouped;
    passagesLabel.hidden = !grouped;
    plainLabel.hidden = grouped;
    const text = field.value.trim();
    if (text) history.replaceState(null, "", address(text));
    if (text) void search(text);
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
      res = await call("/ask", {
        body: { text, books: counts.books, passages: counts.passages, plain: counts.plain, grouped },
      });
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
      out.append(hood(res.sent));
      return;
    }
    const sims = rows.map((r) => Number(r.sim) || 0);
    const lo = Math.min(...sims);
    const hi = Math.max(...sims);
    const words = wordsOf(q);
    out.innerHTML = countLine(res, grouped);
    if (!grouped) {
      for (const r of rows.slice(0, counts.plain)) out.append(plainPassage(r, lo, hi, words));
      out.insertAdjacentHTML("beforeend", when);
      out.append(hood(res.sent));
      return;
    }
    const groups = [...groupByBook(rows)];
    for (const [bookID, list] of groups.slice(0, counts.books)) {
      out.append(bookGroup(bookID, list.slice(0, counts.passages), lo, hi, words));
    }
    out.insertAdjacentHTML("beforeend", when);
    out.append(hood(res.sent));
  }

  if (q) void search(q);
  else out.innerHTML = `<p class="note">Ask about something you remember from a book. The search reads meaning, not exact words.</p>`;

  return () => {
    dead = true;
    document.removeEventListener("keydown", onKey);
  };
}

const failure = (e) => (/search needs ollama/i.test(calm(e)) ? NO_MODEL : calm(e));

/** What the answer covers, and a word when the node could not group. */
function countLine(res, grouped) {
  const what = grouped ? groupedLine(res) : plainLine(res);
  return what + (grouped && res?.grouped === false ? `<p class="found-line">${FLAT}</p>` : "");
}

function groupedLine(res) {
  const books = Number(res?.books);
  const passages = Number(res?.passages);
  if (!Number.isFinite(books) || !Number.isFinite(passages)) return "";
  return `<p class="found-line">Up to ${books} ${books === 1 ? "book" : "books"}, ${passages} ${passages === 1 ? "passage" : "passages"} from each</p>`;
}

function plainLine(res) {
  const passages = Number(res?.plain);
  if (!Number.isFinite(passages)) return "";
  return `<p class="found-line">Up to ${passages} ${passages === 1 ? "passage" : "passages"} across the library, best first</p>`;
}

/** The query the node answered, for a reader who wants to see the machinery. */
function hood(sent) {
  const d = document.createElement("details");
  d.className = "ask-hood";
  d.innerHTML = `<summary>Under the hood</summary><pre>${esc(String(sent ?? ""))}</pre>`;
  return d;
}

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

/** The page's own best and worst results set the ends of the bar, so the spread reads at a glance. */
function matchBar(sim, lo, hi) {
  const t = hi > lo ? ((Number(sim) || 0) - lo) / (hi - lo) : 1;
  return Math.round(8 + 92 * Math.max(0, Math.min(1, t)));
}

const passageBody = (r, lo, hi, words) =>
  `<div class="passage-top"><span class="passage-ch">${esc(r.chapter || "Opening")}</span>
      <span class="match" aria-hidden="true"><i style="width:${matchBar(r.sim, lo, hi)}%"></i></span></div>
    <div class="passage-text">${emphasise(String(r.text ?? ""), words)}</div>`;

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
  a.innerHTML = passageBody(r, lo, hi, words);
  return a;
}

/** One ungrouped result: its book above the passage, then the same jump into the page. */
function plainPassage(r, lo, hi, words) {
  const bookID = String(r.bookID ?? "");
  const sec = document.createElement("section");
  sec.className = "group";

  const head = document.createElement("a");
  head.className = "group-head plain-head";
  head.href = `#/read/${encodeURIComponent(bookID)}`;
  const meta = document.createElement("div");
  meta.className = "group-meta";
  meta.innerHTML = `<div class="group-title">${esc(r.title || "Untitled")}</div>
    <div class="group-author">${esc(r.author || "")}</div>`;
  head.append(cover({ title: r.title, author: r.author }, "sm"), meta);
  sec.append(head);

  const a = document.createElement("a");
  a.className = "passage";
  a.href = `#/read/${encodeURIComponent(bookID)}?at=${Number(r.offset) || 0}`;
  a.innerHTML = `${passageBody(r, lo, hi, words)}
    <div class="passage-foot"><span>Go to page</span></div>`;
  sec.append(a);
  return sec;
}
