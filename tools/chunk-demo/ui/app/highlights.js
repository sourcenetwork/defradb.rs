// Every kept highlight, findable by its words or its note, with notes, colours and deletes done in place.
import { busy, esc } from "../js/core.js";
import { bookPath, call, calm } from "./store.js";
import { cover } from "./covers.js";
import { mountSimilar } from "./similar.js";

const EMPTY = "Select text while reading to keep a highlight here.";
const COLORS = ["yellow", "green", "blue", "pink"];
const LABELS = { yellow: "Yellow", green: "Green", blue: "Blue", pink: "Pink" };
const UNDO_MS = 5000;
const SORTS = [["new", "Newest first"], ["position", "Book position"]];

export async function renderHighlights(host) {
  host.innerHTML = `
  <div class="wrap">
    <header class="home-head">
      <a class="brand" href="#/" aria-label="Folio, home">
        <span><h1 class="brand-name">Folio</h1><div class="brand-tag">your highlights</div></span>
      </a>
      <div class="head-actions">
        <button type="button" class="pill hl-export" id="hl-export" disabled>Export</button>
        <span class="small muted" id="hl-export-note" hidden>Nothing kept yet to export.</span>
        <a class="pill" href="#/">Your shelf</a>
        <a class="pill" href="/explorer.html">Under the hood</a>
      </div>
    </header>
    <div class="hl-tools" id="hl-tools" hidden>
      <div class="hl-find">
        <label class="sr" for="hl-q">Search your highlights</label>
        <input id="hl-q" type="search" autocomplete="off" enterkeyhint="search" placeholder="Search quotes and notes…">
      </div>
      <label class="hl-pick"><span>Book</span>
        <select id="hl-book"><option value="">Every book</option></select>
      </label>
      <label class="hl-pick"><span>Order</span>
        <select id="hl-sort">${SORTS.map(([v, label]) => `<option value="${v}">${esc(label)}</option>`).join("")}</select>
      </label>
      <div class="hl-colors" id="hl-colors" role="group" aria-label="Filter by colour"></div>
      <p class="hl-count" id="hl-count" role="status" aria-live="polite"></p>
    </div>
    <div class="hl-all" id="hl-all"></div>
    <div class="hl-undo" id="hl-undo" hidden></div>
  </div>`;

  const box = host.querySelector("#hl-all");
  const tools = host.querySelector("#hl-tools");
  const search = host.querySelector("#hl-q");
  const bookSel = host.querySelector("#hl-book");
  const sortSel = host.querySelector("#hl-sort");
  const chips = host.querySelector("#hl-colors");
  const countEl = host.querySelector("#hl-count");
  const undoBar = host.querySelector("#hl-undo");
  const exportBtn = host.querySelector("#hl-export");
  const exportNote = host.querySelector("#hl-export-note");
  // The note as typed, since an export click lands before the blur that saves it.
  const noteFields = new Map();
  // A book's chapters, read once per visit rather than per highlight.
  const chapterSets = new Map();
  const undos = new Map();
  let chipEls = new Map();
  let pending = 0;
  let dead = false;
  let view = readHash();
  box.innerHTML = busy("Gathering your highlights…");

  let rows = [];
  try {
    const got = await call("/highlights");
    rows = Array.isArray(got) ? got : [];
  } catch (e) {
    if (dead) return () => {};
    box.innerHTML = `<p class="err">${esc(calm(e))}</p>`;
    return () => {};
  }
  if (dead) return () => {};
  syncControls();
  paint();

  /* ---------- the controls ---------- */

  search.addEventListener("input", () => {
    view = { ...view, q: search.value.trim() };
    writeHash(view);
    paint();
  });

  bookSel.addEventListener("change", () => {
    view = { ...view, book: bookSel.value };
    writeHash(view);
    paint();
  });
  sortSel.addEventListener("change", () => {
    view = { ...view, sort: sortSel.value };
    writeHash(view);
    paint();
  });

  /** "/" reaches the search box from anywhere on the page, as it does on the ask page. */
  const onKey = (e) => {
    if (e.key !== "/" || e.metaKey || e.ctrlKey || e.altKey) return;
    const t = e.target;
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(t?.tagName ?? "") || t?.isContentEditable) return;
    e.preventDefault();
    search.focus();
  };
  document.addEventListener("keydown", onKey);

  function syncControls() {
    tools.hidden = !rows.length;
    if (!rows.length) return;
    const books = [...groupByBook(rows)].map(([id, list]) => [id, list[0], list.length]);
    bookSel.innerHTML = [`<option value="">Every book (${rows.length})</option>`]
      .concat(books.map(([id, b, n]) => `<option value="${esc(id)}">${esc(b.title || "Untitled")} (${n})</option>`))
      .join("");
    // A book picked in the URL outlives a reload only while that book still has a mark.
    if (view.book && !books.some(([id]) => id === view.book)) {
      view = { ...view, book: "" };
      bookSel.value = "";
      writeHash(view);
    }
    bookSel.value = view.book;
    sortSel.value = view.sort;
    if (document.activeElement !== search && search.value !== view.q) search.value = view.q;
    if (!chipEls.size) buildChips();
    paintColors();
  }

  function buildChips() {
    chips.innerHTML = "";
    chipEls = new Map();
    for (const value of ["", ...COLORS]) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "hl-chip";
      b.dataset.color = value;
      b.innerHTML = `${value ? `<i class="dot c-${value}"></i>` : ""}<span class="hl-chip-name">${esc(value ? LABELS[value] : "All")}</span><span class="hl-chip-n"></span>`;
      b.addEventListener("click", () => {
        view = { ...view, color: view.color === value ? "" : value };
        writeHash(view);
        paint();
      });
      chips.append(b);
      chipEls.set(value, b);
    }
  }

  function paintColors() {
    const counts = colorCounts(rows);
    for (const [value, b] of chipEls) {
      const n = value ? counts.get(value) ?? 0 : rows.length;
      b.querySelector(".hl-chip-n").textContent = String(n);
      const on = view.color === value;
      b.disabled = !n && !on;
      b.classList.toggle("on", on);
      b.setAttribute("aria-pressed", String(on));
    }
  }

  /* ---------- the list ---------- */

  function paint() {
    exportNote.hidden = rows.length > 0;
    if (!rows.length) {
      tools.hidden = true;
      exportBtn.disabled = true;
      box.innerHTML = `<div class="empty">
        <h2>Nothing kept yet</h2>
        <p class="note">${EMPTY}</p>
        <a class="pill acc" href="#/">Back to your shelf</a>
      </div>`;
      return;
    }
    tools.hidden = false;
    exportBtn.disabled = pending > 0;
    paintColors();
    // Every card that comes back registers its own field, so a stale one is never exported.
    noteFields.clear();
    const shown = filterHighlights(rows, view);
    countEl.textContent =
      shown.length === rows.length ? `${rows.length} highlight${rows.length === 1 ? "" : "s"}` : `${shown.length} of ${rows.length} highlights`;
    box.innerHTML = "";
    if (!shown.length) {
      box.append(noMatch());
      return;
    }
    for (const [bookID, list] of groupByBook(shown)) box.append(bookGroup(bookID, list));
  }

  function noMatch() {
    const el = document.createElement("div");
    el.className = "empty filter-empty";
    const parts = [view.q ? `“${view.q}”` : "", view.color ? `the ${LABELS[view.color].toLowerCase()} colour` : "", view.book ? "this book" : ""].filter(Boolean);
    el.innerHTML = `<h2>No highlight matches</h2>
      <p class="note">Nothing kept matches ${esc(parts.join(" and ")) || "these filters"}.</p>
      <button type="button" class="link" id="hl-clear">Clear the filters</button>`;
    el.querySelector("#hl-clear").addEventListener("click", () => {
      view = { q: "", book: "", color: "", sort: view.sort };
      writeHash(view);
      syncControls();
      paint();
      search.focus();
    });
    return el;
  }

  function bookGroup(bookID, list) {
    const first = list[0];
    const sec = document.createElement("section");
    sec.className = "group";
    const head = document.createElement("div");
    head.className = "group-head";
    const meta = document.createElement("div");
    meta.className = "group-meta";
    meta.innerHTML = `<div class="group-title">${esc(first.title || "Untitled")}</div>
      <div class="group-author">${esc(first.author || "")}</div>`;
    const only = document.createElement("button");
    only.type = "button";
    only.className = "group-export";
    only.textContent = "Export this book";
    only.addEventListener("click", async () => {
      only.disabled = true;
      try {
        download(`${slugOf(first.title || "book")}-highlights.md`, await toMarkdown(list));
      } catch (e) {
        say(calm(e));
      } finally {
        only.disabled = false;
      }
    });
    const open = document.createElement("a");
    open.className = "pill";
    open.href = `#/read/${encodeURIComponent(bookID)}`;
    open.textContent = "Read";
    head.append(cover({ title: first.title, author: first.author }, "sm"), meta, only, open);
    sec.append(head);
    for (const h of list) sec.append(card(h));
    return sec;
  }

  /** One quote card: open it to read, share a colour, write a note, or delete with an undo. */
  function card(h) {
    const el = document.createElement("article");
    el.className = "quote";
    el.dataset.color = COLORS.includes(h.color) ? h.color : "yellow";
    const at = Number(h.start) || 0;
    const href = `#/read/${encodeURIComponent(String(h.bookID ?? ""))}?at=${at}`;
    const text = String(h.text ?? "");

    el.innerHTML = `
      <a class="quote-text" href="${esc(href)}">${esc(text.length > 420 ? `${text.slice(0, 420)}…` : text)}</a>
      <div class="quote-edit">
        <button type="button" class="quote-note-open" data-note-open hidden></button>
        <label class="sr" for="note-${esc(h._docID)}">Note</label>
        <textarea class="quote-note" id="note-${esc(h._docID)}" rows="1" placeholder="Add a note…">${esc(h.note ?? "")}</textarea>
      </div>
      <div class="quote-foot">
        <span class="quote-when">${esc(whenOf(h.createdAt))}</span>
        <span class="quote-saved" data-saved role="status" aria-live="polite"></span>
        <div class="quote-colors" role="group" aria-label="Highlight colour">
          ${COLORS.map((c) => `<button type="button" class="dot c-${c}${c === el.dataset.color ? " on" : ""}" data-color="${c}" aria-label="${LABELS[c]}" aria-pressed="${c === el.dataset.color}"></button>`).join("")}
        </div>
        <button type="button" class="ghost quote-del" data-del>Delete</button>
        <a class="quote-go" href="${esc(href)}">Go to page</a>
      </div>`;

    const note = el.querySelector("textarea");
    const openNote = el.querySelector("[data-note-open]");
    const savedEl = el.querySelector("[data-saved]");
    noteFields.set(h._docID, note);
    let had = String(h.note ?? "").trim();

    const tell = (msg, bad = false) => {
      savedEl.textContent = msg;
      savedEl.classList.toggle("bad", bad);
    };
    const fit = () => {
      note.style.height = "auto";
      note.style.height = `${Math.min(220, Math.max(36, note.scrollHeight))}px`;
    };
    const rests = () => {
      had = String(h.note ?? "").trim();
      const has = String(note.value).trim();
      el.classList.toggle("has-note", Boolean(has));
      openNote.hidden = !has || el.classList.contains("editing");
      openNote.textContent = has;
      if (!has) tell("");
      fit();
    };

    const start = () => {
      el.classList.add("editing");
      openNote.hidden = true;
      fit();
    };
    const stop = () => {
      el.classList.remove("editing");
      rests();
    };

    openNote.addEventListener("click", () => {
      start();
      note.focus();
    });
    note.addEventListener("focus", start);
    note.addEventListener("input", fit);
    note.addEventListener("keydown", (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        note.value = had;
        stop();
        if (openNote.hidden) note.focus();
        else openNote.focus();
      } else if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        note.blur();
      }
    });
    note.addEventListener("blur", () => void save());

    async function save() {
      const want = note.value.trim();
      if (want === had) return stop();
      const was = h.note;
      // Held on the row first, so a paint while the request is out still draws the new note.
      h.note = want;
      tell("Saving…");
      try {
        await call(`/highlights/${encodeURIComponent(h._docID)}`, { method: "PATCH", body: { note: want } });
        note.value = want;
        stop();
        if (want) tell("Saved");
        if (view.q) paint();
      } catch (e) {
        h.note = was;
        note.value = had;
        stop();
        tell("Not saved", true);
        say(calm(e));
      }
    }

    const dots = [...el.querySelectorAll("[data-color]")];
    const mark = (want) => {
      for (const d of dots) {
        const on = d.dataset.color === want;
        d.classList.toggle("on", on);
        d.setAttribute("aria-pressed", String(on));
      }
    };
    for (const dot of dots) {
      dot.addEventListener("click", async () => {
        const want = dot.dataset.color;
        const was = el.dataset.color;
        if (want === was) return;
        el.dataset.color = want;
        mark(want);
        try {
          await call(`/highlights/${encodeURIComponent(h._docID)}`, { method: "PATCH", body: { color: want } });
          h.color = want;
          // A filtered list no longer holds the card it was given a new colour for.
          if (view.color) paint();
          else paintColors();
        } catch (e) {
          el.dataset.color = was;
          mark(was);
          say(calm(e));
        }
      });
    }

    el.querySelector("[data-del]").addEventListener("click", () => remove(h));
    if (had) tell("Saved");
    rests();
    mountSimilar(el, call, { highlightID: String(h._docID ?? "") });
    return el;
  }

  /* ---------- delete, undone for five seconds ---------- */

  function remove(h) {
    rows = rows.filter((x) => x !== h);
    noteFields.delete(h._docID);
    syncControls();
    paint();
    const timer = setTimeout(() => void commit(h), UNDO_MS);
    undos.set(h._docID, { h, timer });
    paintUndo();
    // The card that held the focus is gone, so the way back takes it.
    undoBar.querySelector(".hl-undo-btn")?.focus();
  }

  async function commit(h) {
    const waiting = undos.get(h._docID);
    if (waiting) clearTimeout(waiting.timer);
    undos.delete(h._docID);
    paintUndo();
    pending += 1;
    exportBtn.disabled = true;
    try {
      await call(`/highlights/${encodeURIComponent(h._docID)}`, { method: "DELETE" });
    } catch (e) {
      rows = inOrder([h, ...rows]);
      say(calm(e));
    } finally {
      pending -= 1;
      if (!dead) {
        syncControls();
        paint();
      }
    }
  }

  function paintUndo() {
    const list = [...undos.values()];
    undoBar.hidden = !list.length;
    undoBar.innerHTML = "";
    if (!list.length) return;
    const h = list[0].h;
    const line = String(h.text ?? "").replace(/\s+/g, " ").trim();
    const label = document.createElement("span");
    label.className = "hl-undo-said";
    label.textContent = list.length === 1 ? `Deleted “${line.slice(0, 60)}${line.length > 60 ? "…" : ""}”` : `${list.length} highlights deleted`;
    const back = document.createElement("button");
    back.type = "button";
    back.className = "hl-undo-btn";
    back.textContent = "Undo";
    back.setAttribute("aria-label", list.length === 1 ? "Undo that delete" : `Undo ${list.length} deletes`);
    back.addEventListener("click", restore);
    const now = document.createElement("button");
    now.type = "button";
    now.className = "hl-undo-x";
    now.textContent = "×";
    now.setAttribute("aria-label", "Delete now");
    now.addEventListener("click", () => {
      for (const { h: row } of list) void commit(row);
    });
    undoBar.append(label, back, now);
  }

  function restore() {
    const list = [...undos.values()];
    if (!list.length) return;
    for (const { h, timer } of list) {
      clearTimeout(timer);
      undos.delete(h._docID);
      if (!rows.includes(h)) rows.push(h);
    }
    rows = inOrder(rows);
    paintUndo();
    syncControls();
    paint();
  }

  /* ---------- export ---------- */

  exportBtn.addEventListener("click", () => void exportAll());

  async function exportAll() {
    if (!rows.length) return;
    exportBtn.disabled = true;
    try {
      download("folio-highlights.md", await toMarkdown(rows));
    } catch (e) {
      say(calm(e));
    } finally {
      if (!dead) exportBtn.disabled = pending > 0;
    }
  }

  const noteOf = (h) => String(noteFields.get(h._docID)?.value ?? h.note ?? "").trim();

  async function chaptersOf(bookID) {
    if (!chapterSets.has(bookID)) {
      const meta = await call(bookPath(bookID, "/pages?from=0&count=1&size=8000")).catch(() => null);
      chapterSets.set(bookID, Array.isArray(meta?.chapters) ? meta.chapters : []);
    }
    return chapterSets.get(bookID);
  }

  const toMarkdown = (list) => highlightsMarkdown(list, chaptersOf, noteOf);

  return () => {
    dead = true;
    document.removeEventListener("keydown", onKey);
    // Leaving the page is the end of the wait, and the reader already said delete.
    for (const { h, timer } of undos.values()) {
      clearTimeout(timer);
      void call(`/highlights/${encodeURIComponent(h._docID)}`, { method: "DELETE" }).catch(() => {});
    }
    undos.clear();
  };
}

/* ---------- the address ---------- */

/** `#/highlights?q=tea&book=abc&color=green&sort=position` → what the page filters and orders by. */
export function readHash(hash = location.hash) {
  const raw = String(hash ?? "").replace(/^#\/?/, "");
  const query = new URLSearchParams(raw.split("?")[1] ?? "");
  const color = String(query.get("color") ?? "").toLowerCase();
  const sort = String(query.get("sort") ?? "");
  return {
    q: String(query.get("q") ?? "").trim(),
    book: String(query.get("book") ?? ""),
    color: COLORS.includes(color) ? color : "",
    sort: SORTS.some(([v]) => v === sort) ? sort : "new",
  };
}

export const hashOf = (view) => {
  const query = new URLSearchParams();
  if (view.q) query.set("q", view.q);
  if (view.book) query.set("book", view.book);
  if (view.color) query.set("color", view.color);
  if (view.sort && view.sort !== "new") query.set("sort", view.sort);
  const text = query.toString();
  return `#/highlights${text ? `?${text}` : ""}`;
};

/** The router hears only a changed hash, so the page's own filters are written without remounting it. */
function writeHash(view) {
  const next = hashOf(view);
  if (location.hash !== next) history.replaceState(null, "", next);
}

/* ---------- filtering and ordering ---------- */

const wordsOf = (s) =>
  String(s ?? "")
    .toLocaleLowerCase()
    .split(/[^\p{L}\p{N}]+/u)
    .filter(Boolean);

/** Every typed word has to start a word of the quote or its note, so a half-typed search still finds the mark. */
export const matchesQuery = (h, q) => {
  const want = wordsOf(q);
  if (!want.length) return true;
  const have = [...wordsOf(h.text), ...wordsOf(h.note)];
  return want.every((w) => have.some((x) => x.startsWith(w)));
};

export const colorCounts = (list) => {
  const counts = new Map();
  for (const h of list) counts.set(colorOf(h), (counts.get(colorOf(h)) ?? 0) + 1);
  return counts;
};

export const colorOf = (h) => (COLORS.includes(h.color) ? h.color : "yellow");

const bookOf = (h) => String(h.bookID ?? "");
const stampOf = (h) => new Date(h.createdAt ?? 0).getTime() || 0;

/** Newest first across the page, or each book in its own reading order with the books side by side. */
export function sortHighlights(list, sort = "new") {
  const out = [...list];
  if (sort === "position") return out.sort((a, b) => bookOf(a).localeCompare(bookOf(b)) || Number(a.start ?? 0) - Number(b.start ?? 0));
  return out.sort((a, b) => stampOf(b) - stampOf(a) || Number(a.start ?? 0) - Number(b.start ?? 0));
}

export function filterHighlights(list, view = {}) {
  const q = view.q ?? "";
  const book = view.book ?? "";
  const color = view.color ?? "";
  const kept = list.filter((h) => (!book || bookOf(h) === book) && (!color || colorOf(h) === color) && matchesQuery(h, q));
  return sortHighlights(kept, view.sort ?? "new");
}

/** The server's own order, restored after an undo puts a mark back. */
const inOrder = (list) => [...list].sort((a, b) => stampOf(b) - stampOf(a));

/* ---------- one card's words ---------- */

const whenOf = (at) => {
  const t = new Date(at ?? 0).getTime();
  if (!t) return "";
  return new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
};

/** One line, so a newline in a title cannot break the Markdown heading that holds it. */
const flat = (s) => String(s ?? "").replace(/\s+/g, " ").trim();

/** The last chapter heading at or before an offset, named the way the reader names it. */
const chapterAt = (chapters, at) => {
  let found = "";
  for (const c of chapters) if (Number(c.offset) <= at) found = String(c.title ?? "");
  return found;
};

/** Every line keeps the quote marker and its leading marker character stays text. */
function quoteBlock(text) {
  return text
    .split(/\r?\n/)
    .map((line) => {
      const bare = line.replace(/\s+$/, "");
      // A leading #, > or - would open a heading, a quote or a list inside the quote.
      const safe = bare.replace(/^(\s*)([#>])/, "$1\\$2").replace(/^(\s*)-/, "$1\\-");
      return safe ? `> ${safe}` : ">";
    })
    .join("\n");
}

/** A file-safe name from a book title, since the download is named after it. */
export const slugOf = (title) =>
  flat(title)
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "") || "book";

/** A blob and a temporary anchor, so the export needs no server route. */
export function download(name, text) {
  const url = URL.createObjectURL(new Blob([text], { type: "text/markdown;charset=utf-8" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  a.hidden = true;
  document.body.append(a);
  a.click();
  a.remove();
  // The browser reads the blob after the click, so the URL has to outlive it.
  setTimeout(() => URL.revokeObjectURL(url), 10000);
}

/** Book order follows the newest highlight, since the server sends them newest first. */
function groupByBook(rows) {
  const by = new Map();
  for (const h of rows) {
    const k = String(h.bookID ?? "");
    if (!by.has(k)) by.set(k, []);
    by.get(k).push(h);
  }
  return by;
}

function say(text) {
  const d = document.createElement("div");
  d.className = "toast";
  d.setAttribute("role", "status");
  d.textContent = text;
  document.body.append(d);
  setTimeout(() => d.remove(), 4200);
}

/**
 * The Markdown a reader keeps, for the lists handed in.
 * `chaptersFor(bookID)` and `noteOf(h)` are passed in so a page that holds unsaved notes can export them.
 */
export async function highlightsMarkdown(list, chaptersFor, noteOf) {
  const out = ["# Highlights", ""];
  for (const [bookID, group] of groupByBook(list)) {
    const first = group[0];
    out.push(`## ${flat(first.title || "Untitled")}`);
    if (first.author) out.push(`*${flat(first.author)}*`);
    out.push("");
    const chapters = await chaptersFor(bookID);
    const reading = [...group].sort((a, b) => Number(a.start ?? 0) - Number(b.start ?? 0));
    for (const h of reading) {
      out.push(quoteBlock(String(h.text ?? "")), "");
      const note = noteOf(h);
      if (note) out.push(note, "");
      const where = [chapterAt(chapters, Number(h.start) || 0), whenOf(h.createdAt)].filter(Boolean).join(", ");
      if (where) out.push(`— ${where}`, "");
    }
  }
  return out.join("\n");
}
