// One book's own page: cover, progress, contents, its highlights and its shelves, with the actions a reader wants there.
import { busy, esc, fmt, toast } from "../js/core.js";
import { bookPath, call, calm, minutesFor, timeLabel } from "./store.js";
import { cover } from "./covers.js";
import { download, highlightsMarkdown, slugOf } from "./highlights.js";
import { confirmDelete } from "./confirm.js";

const COLORS = ["yellow", "green", "blue", "pink"];

/** A chapter runs to the next heading, and the last one to the end of the book. */
export function chapterTimes(chapters, length) {
  const list = (Array.isArray(chapters) ? chapters : [])
    .map((c) => ({ title: String(c?.title ?? ""), offset: Math.max(0, Math.round(Number(c?.offset) || 0)) }))
    .sort((a, b) => a.offset - b.offset);
  const end = Math.max(0, Math.round(Number(length) || 0));
  return list.map((c, i) => {
    // A heading past the end of a body that was rewritten leaves an empty chapter rather than a negative one.
    const stop = i + 1 < list.length ? list[i + 1].offset : Math.max(end, c.offset);
    const chars = Math.max(0, stop - c.offset);
    return { title: c.title, offset: c.offset, chars, minutes: minutesFor(chars) };
  });
}

/** How far through the book an offset is, rounded the way the shelf rounds it. */
const percentOf = (offset, length) =>
  length > 0 ? Math.round((Math.min(Math.max(offset, 0), length) / length) * 1000) / 10 : 0;

/** A date as the shelf says it; a book added before dates were kept has none. */
function whenOf(at) {
  const t = new Date(at ?? 0).getTime();
  if (!t) return "";
  return new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
}

/** The last chapter heading at or before an offset, named the way the reader names it. */
const chapterAt = (chapters, at) => {
  let found = "";
  for (const c of chapters) if (c.offset <= at) found = c.title;
  return found;
};

/** Newest kept first, since a page about a book is asked about its latest marks. */
const newestFirst = (a, b) =>
  (Number(new Date(b.createdAt ?? 0)) || 0) - (Number(new Date(a.createdAt ?? 0)) || 0) ||
  (Number(b.start ?? 0) || 0) - (Number(a.start ?? 0) || 0);

/** A count with its noun, singular only for one, since a save reporting "1 chunks" reads as a bug. */
export const counted = (n, one, many) => `${fmt(Number(n) || 0)} ${Number(n) === 1 ? one : many}`;

/** What a save leaves behind: what the edit cut, what the book holds now, what it cost, and how long it took. */
export function saveLine(out = {}) {
  const c = out.chunks ?? {};
  const vectors =
    c.vectorsRecomputed === null || c.vectorsRecomputed === undefined
      ? "no embedding on this node"
      : `${counted(c.vectorsRecomputed, "vector recomputed", "vectors recomputed")}${
          c.vectorsPending ? `, ${fmt(c.vectorsPending)} still waiting` : ""
        }`;
  return [
    counted(c.created, "chunk cut anew", "chunks cut anew"),
    counted(c.kept, "kept", "kept"),
    counted(c.total, "chunk in the book", "chunks in the book"),
    vectors,
    `${fmt(Number(out.totalMs) || 0)} ms`,
  ].join(", ");
}

export async function renderBook(host, params = {}) {
  const id = String(params.id ?? "").trim();

  host.innerHTML = `
  <div class="wrap">
    <header class="home-head">
      <a class="brand" href="#/" aria-label="Folio, home">
        <span><h1 class="brand-name">Folio</h1><div class="brand-tag">book details</div></span>
      </a>
      <div class="head-actions">
        <button type="button" class="pill" id="bk-export" disabled>Export notes</button>
        <button type="button" class="pill bk-del" id="bk-delete" disabled>Delete book</button>
        <a class="pill" href="#/highlights">Highlights</a>
        <a class="pill" href="#/">Your shelf</a>
      </div>
    </header>
    <div id="bk-load">${busy("Opening the book…")}</div>
    <div id="bk-page" hidden></div>
  </div>`;

  const load = host.querySelector("#bk-load");
  const page = host.querySelector("#bk-page");
  const exportBtn = host.querySelector("#bk-export");
  const delBtn = host.querySelector("#bk-delete");

  let dead = false;
  const fail = (title, note) => {
    // The page keeps its shell, so a book that will not open still offers the way back.
    load.innerHTML = `<div class="fail"><h2>${esc(title)}</h2><p>${esc(note)}</p>
      <a class="pill acc" href="#/">Back to your shelf</a></div>`;
    return () => {};
  };

  if (!id) return fail("That address does not name a book", "Open a book from your shelf to see its details.");

  const [paginated, listed, read, kept, shelved] = await Promise.allSettled([
    call(bookPath(id, "/pages?from=0&count=1&size=8000")),
    call("/books"),
    call(bookPath(id, "/progress")),
    call(bookPath(id, "/highlights")),
    call("/shelves"),
  ]);
  if (dead) return () => {};
  if (paginated.status === "rejected") return fail("That book is not on this device", calm(paginated.reason));

  const meta = paginated.value ?? {};
  const title = String(meta.title || "Untitled");
  const author = String(meta.author || "");
  const length = Math.max(0, Math.round(Number(meta.length) || 0));
  const chapters = chapterTimes(meta.chapters, length);
  const rows = kept.status === "fulfilled" && Array.isArray(kept.value) ? kept.value : [];
  const shelves = shelved.status === "fulfilled" && Array.isArray(shelved.value) ? shelved.value : [];
  const offset = read.status === "fulfilled" ? Math.max(0, Math.round(Number(read.value?.offset) || 0)) : 0;
  const book = (listed.status === "fulfilled" && Array.isArray(listed.value) ? listed.value : []).find((b) => b.docID === id) ?? null;
  const words = Math.round(Number(book?.words) || 0) || Math.round(length / 5.7);
  const added = whenOf(book?.addedAt);

  const percent = percentOf(offset, length);
  const left = Math.max(0, length - offset);
  const here = percent > 0 ? chapters.reduce((at, c, i) => (c.offset <= offset ? i : at), -1) : -1;
  const startLabel = percent > 0 ? "Continue reading" : "Start reading";
  const nowLine = percent >= 99 ? "Finished" : percent > 0 ? `${Math.round(percent)}% read · ${timeLabel(minutesFor(left))} left` : "Not started";
  const facts = [
    words > 0 ? `${fmt(words)} words` : "",
    length > 0 ? `${timeLabel(minutesFor(length))} to read` : "",
    added ? `Added ${added}` : "",
  ].filter(Boolean);

  page.innerHTML = `
    <section class="bk-hero">
      <div class="bk-art" id="bk-art"></div>
      <div class="bk-info">
        <h1 class="bk-title">${esc(title)}</h1>
        ${author ? `<div class="bk-author">${esc(author)}</div>` : ""}
        <div class="bk-facts">${esc(facts.join(" · "))}</div>
        <div class="bk-now">
          <div class="bar"><i style="width:${percent > 0 ? Math.max(2, Math.min(100, Math.round(percent))) : 0}%"></i></div>
          <div class="bk-now-line">${esc(nowLine)}</div>
        </div>
        <div class="bk-actions">
          <a class="pill acc" href="#/read/${encodeURIComponent(id)}">${startLabel}</a>
          ${chapters.length ? `<span class="small muted">${chapters.length} chapter${chapters.length === 1 ? "" : "s"}</span>` : ""}
        </div>
        <div class="bk-shelf" id="bk-shelf"></div>
      </div>
    </section>
    <section class="bk-band">
      <div class="band-head"><h2>Contents</h2><span class="small muted">${length > 0 ? esc(`${timeLabel(minutesFor(length))} in all`) : ""}</span></div>
      <div id="bk-toc"></div>
    </section>
    <section class="bk-band">
      <div class="band-head"><h2>Highlights</h2><span class="small muted">${rows.length ? esc(`${rows.length} kept in this book`) : ""}</span></div>
      <div class="bk-hl" id="bk-hl"></div>
    </section>
    <section class="bk-band">
      <div class="band-head"><h2>Edit text</h2><span class="small muted" id="bk-ed-note"></span></div>
      <div id="bk-ed"></div>
    </section>`;

  load.innerHTML = "";
  page.hidden = false;
  exportBtn.disabled = !rows.length;
  exportBtn.title = rows.length ? "" : "Nothing kept yet to export";
  delBtn.disabled = false;

  const art = host.querySelector("#bk-art");
  art.append(cover({ docID: id, title, author, hasCover: Boolean(book?.hasCover) }, "lg"));

  /* ---------- contents ---------- */

  const toc = host.querySelector("#bk-toc");
  if (!chapters.length) {
    toc.innerHTML = `<div class="bk-empty"><h3>No chapters</h3>
      <p class="note">This book has no headings, so it reads as one run from the first page to the last.</p></div>`;
  } else {
    const ol = document.createElement("ol");
    ol.className = "bk-toc";
    chapters.forEach((c, i) => {
      const li = document.createElement("li");
      li.innerHTML = `<a class="bk-ch-link" href="#/read/${encodeURIComponent(id)}?at=${c.offset}"${i === here ? ` aria-current="true"` : ""}>
        <span class="bk-ch-n">${i + 1}</span>
        <span class="bk-ch-t">${esc(c.title || `Chapter ${i + 1}`)}</span>
        <span class="bk-ch-min">${esc(timeLabel(c.minutes))}</span></a>`;
      ol.append(li);
    });
    toc.append(ol);
  }

  /* ---------- this book's highlights ---------- */

  const hl = host.querySelector("#bk-hl");
  if (!rows.length) {
    hl.innerHTML = `<div class="bk-empty"><h3>Nothing kept in this book yet</h3>
      <p class="note">Select text while reading to keep a highlight; its note and its chapter show up here.</p>
      <a class="pill acc" href="#/read/${encodeURIComponent(id)}">${startLabel}</a></div>`;
  } else {
    for (const h of [...rows].sort(newestFirst)) hl.append(quote(h));
  }

  function quote(h) {
    const el = document.createElement("article");
    el.className = "quote";
    el.dataset.color = COLORS.includes(h.color) ? h.color : "yellow";
    const text = String(h.text ?? "");
    const note = String(h.note ?? "").trim();
    const at = Math.max(0, Number(h.start) || 0);
    const where = [chapterAt(chapters, at), whenOf(h.createdAt)].filter(Boolean).join(", ");
    el.innerHTML = `<p class="quote-text">${esc(text.length > 420 ? `${text.slice(0, 420)}…` : text)}</p>
      ${note ? `<p class="quote-note-ro">${esc(note)}</p>` : ""}
      <div class="quote-foot"><span class="quote-when">${esc(where)}</span>
        <a class="quote-go" href="#/read/${encodeURIComponent(id)}?at=${at}">Go to page</a></div>`;
    return el;
  }

  /* ---------- shelves ---------- */

  const shelfBox = host.querySelector("#bk-shelf");

  function paintShelves() {
    shelfBox.innerHTML = "";
    const lbl = document.createElement("span");
    lbl.className = "bk-shelf-lbl";
    lbl.textContent = "Shelves";
    const chips = document.createElement("div");
    chips.className = "bk-chips";
    if (!shelves.length) chips.innerHTML = `<span class="small muted">The shelves did not load.</span>`;
    for (const s of shelves) {
      const on = (s.books ?? []).includes(id);
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = "bk-chip";
      chip.dataset.shelf = s.name;
      chip.setAttribute("aria-pressed", on ? "true" : "false");
      chip.textContent = on ? `✓ ${s.name}` : s.name;
      chip.addEventListener("click", () => void toggleShelf(s.name, on));
      chips.append(chip);
    }
    shelfBox.append(lbl, chips);
  }

  /** One membership, written as its own small document so it never races another book's. */
  async function toggleShelf(name, on) {
    const path = `/shelves/${encodeURIComponent(name)}/books/${encodeURIComponent(id)}`;
    try {
      // An add is idempotent and a remove clears every duplicate row, so a double click is harmless.
      await call(path, { method: on ? "DELETE" : "PUT" });
      const shelf = shelves.find((s) => s.name === name);
      if (shelf) {
        const held = shelf.books ?? [];
        shelf.books = on ? held.filter((b) => b !== id) : [...new Set([...held, id])];
      }
      toast(on ? `Off “${name}”` : `On “${name}”`);
      paintShelves();
    } catch (e) {
      toast(calm(e));
    }
  }

  paintShelves();

  /* ---------- edit text ---------- */

  const edBox = host.querySelector("#bk-ed");
  const edNote = host.querySelector("#bk-ed-note");
  let passages = [];
  let picked = 0;
  let saving = false;

  const clip = (t, n = 110) => (t.length > n ? `${t.slice(0, n).trimEnd()}…` : t);

  async function loadPassages() {
    edBox.innerHTML = busy("Reading the book's text…");
    try {
      const out = await call(bookPath(id, "/passages"));
      passages = Array.isArray(out.passages) ? out.passages : [];
      picked = Math.min(picked, Math.max(0, passages.length - 1));
      edNote.textContent = passages.length ? `${passages.length} passages, ${fmt(out.length)} characters in the body` : "";
      paintEditor();
    } catch (e) {
      edNote.textContent = "";
      edBox.innerHTML = `<p class="err">${esc(calm(e))}</p>`;
    }
  }

  function paintEditor() {
    if (!passages.length) {
      edBox.innerHTML = `<div class="bk-empty"><h3>Nothing to edit</h3>
        <p class="note">This book has no paragraphs to pick from.</p></div>`;
      return;
    }
    const p = passages[picked];
    edBox.innerHTML = `<div class="bk-ed">
      <label class="bk-ed-pick">Passage
        <select id="bk-ed-select">${passages
          .map((x, i) => `<option value="${i}"${i === picked ? " selected" : ""}>${esc(`${i + 1}. ${clip(x.text, 70)}`)}</option>`)
          .join("")}</select>
      </label>
      <label class="bk-ed-field">New text
        <textarea id="bk-ed-text" spellcheck="true">${esc(p.text)}</textarea>
      </label>
      <div class="bk-ed-actions">
        <span class="small muted">characters ${fmt(p.at)} to ${fmt(p.at + p.chars)} of the body</span>
        <button type="button" class="pill acc" id="bk-ed-save">Save to the book</button>
      </div>
      <div id="bk-ed-out"></div>
    </div>`;
  }

  function paintResult(out) {
    const c = out.chunks;
    const vec = c.vectorsRecomputed === null || c.vectorsRecomputed === undefined
      ? "no embedding on this node, so no vectors were written"
      : `${fmt(c.vectorsRecomputed)} recomputed${c.vectorsPending ? `, ${fmt(c.vectorsPending)} still waiting` : ""}`;
    const slot = host.querySelector("#bk-ed-out");
    if (!slot) return;
    const tiles = (c.createdChunks ?? [])
      .map((k) => `<li><span class="pill new">new</span> <code>${esc(k.hash.slice(0, 18))}…</code> ${esc(clip(k.text, 90))}</li>`)
      .join("");
    const gone = (c.deletedChunks ?? [])
      .map((k) => `<li><span class="pill gone">gone</span> <code>${esc(k.hash.slice(0, 18))}…</code> ${esc(clip(k.text, 90))}</li>`)
      .join("");
    slot.innerHTML = `<div class="bk-ed-out">
      <p class="bk-ed-said">${esc(saveLine(out))}</p>
      <div class="bk-ed-stats">
        <div class="stat"><b>${fmt(c.total)}</b><span>chunks in the book</span></div>
        <div class="stat"><b>${fmt(c.before)}</b><span>before the edit</span></div>
        <div class="stat"><b>${fmt(c.created)}</b><span>cut anew</span></div>
        <div class="stat"><b>${fmt(c.kept)}</b><span>kept their text, by hash</span></div>
        <div class="stat"><b>${fmt(c.vectorsRecomputed ?? 0)}</b><span>vectors recomputed</span></div>
        <div class="stat"><b>${fmt(c.sameDocIDs)}</b><span>kept their _docID too</span></div>
        <div class="stat"><b>${fmt(c.deleted)}</b><span>no longer used</span></div>
        <div class="stat"><b>${fmt(out.totalMs)}</b><span>ms for the whole edit</span></div>
      </div>
      <p class="small muted">Vectors: ${esc(vec)}; the write took ${fmt(out.writeMs)} ms${
        out.commit ? ` and made commit ${esc(out.commit.cid.slice(0, 18))}… at height ${fmt(out.commit.height)}` : ""
      }. ${fmt(out.oldChunkIDs.length)} chunk${out.oldChunkIDs.length === 1 ? "" : "s"} held the old passage, ${fmt(out.newChunkIDs.length)} hold the new one. A chunk's identity in its book is its <code>hash</code>, the SHA-256 of its text: ${fmt(c.kept)} survived with that hash${c.retexted ? `, and ${fmt(c.retexted)} of them carry other text` : ""}. Its <code>_docID</code> is a short ID the node allocates, so ${fmt(c.sameDocIDs)} of the survivors kept theirs. A chunk no longer in the book is hidden from queries and deleted with the book.</p>
      <div class="bk-ed-diff">
        <div><h3 class="bk-ed-lbl">Old text</h3><p class="bk-ed-old">${esc(out.old)}</p></div>
        <div><h3 class="bk-ed-lbl">New text</h3><p class="bk-ed-new">${esc(out.text)}</p></div>
      </div>
      ${tiles || gone ? `<ul class="bk-ed-chunks">${tiles}${gone}</ul>` : ""}
    </div>`;
  }

  async function savePassage() {
    const p = passages[picked];
    const field = host.querySelector("#bk-ed-text");
    const btn = host.querySelector("#bk-ed-save");
    if (!p || !field || saving) return;
    const text = field.value;
    if (text.trim() === p.text.trim()) {
      toast("That passage is unchanged");
      return;
    }
    saving = true;
    btn.disabled = true;
    btn.innerHTML = `<span class="spin"></span> Writing to the book…`;
    try {
      const out = await call(bookPath(id, "/passage"), { method: "POST", body: { at: p.at, old: p.text, text } });
      if (dead) return;
      toast(saveLine(out), 8000);
      // The page's own facts and counts came from the body as it was, so they are reread after the write,
      // and the result is painted after that reload since a repainted editor is a new, empty slot.
      await loadPassages();
      if (dead) return;
      paintResult(out);
    } catch (e) {
      if (dead) return;
      const slot = host.querySelector("#bk-ed-out");
      if (slot) slot.innerHTML = `<p class="err">${esc(calm(e))}</p>`;
      toast(calm(e), 8000);
    } finally {
      saving = false;
      if (!dead) {
        btn.disabled = false;
        btn.textContent = "Save to the book";
      }
    }
  }

  edBox.addEventListener("change", (e) => {
    if (e.target.id !== "bk-ed-select") return;
    picked = Math.max(0, Math.min(passages.length - 1, Number(e.target.value) || 0));
    paintEditor();
  });
  edBox.addEventListener("click", (e) => {
    if (e.target.closest("#bk-ed-save")) void savePassage();
  });

  void loadPassages();

  /* ---------- actions ---------- */

  async function exportNotes() {
    if (!rows.length) return;
    exportBtn.disabled = true;
    try {
      const noteOf = (h) => String(h.note ?? "").trim();
      download(`${slugOf(title)}-highlights.md`, await highlightsMarkdown(rows, async () => chapters, noteOf));
    } catch (e) {
      toast(calm(e));
    } finally {
      if (!dead) exportBtn.disabled = !rows.length;
    }
  }

  exportBtn.addEventListener("click", () => void exportNotes());

  delBtn.addEventListener("click", async () => {
    if (!(await confirmDelete(title))) return;
    delBtn.disabled = true;
    try {
      await call(bookPath(id), { method: "DELETE" });
      toast("Deleted");
      location.hash = "#/";
    } catch (e) {
      delBtn.disabled = false;
      toast(calm(e));
    }
  });

  return () => {
    dead = true;
  };
}
