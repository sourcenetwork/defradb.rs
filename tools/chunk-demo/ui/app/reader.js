// The reader: paged spreads, position by character offset, highlights, contents and text settings.
import { busy, esc } from "../js/core.js";
import { call, calm, getNode, deviceName, getSize, setSizePref, getTheme, setThemePref, syncTheme, getFit, setFit } from "./store.js";

const COLORS = ["yellow", "green", "blue", "pink"];
// The Aa sizes are the fallback for a box we cannot measure, as when the page is not laid out yet.
const SIZE_CHARS = { s: 1400, m: 2200, l: 3200 };
// Words of near-average English length, so the probe's characters per line match a real page's.
const SAMPLE =
  "When the afternoon came round again the room kept its quiet, and the letters on the table lay where they had been left, " +
  "the ink gone a little brown about the edges of the paper.";

export async function renderReader(host, params = {}) {
  const id = params.id;
  const at = params.at != null && params.at !== "" ? Number(params.at) : null;

  document.body.classList.add("reading");
  host.innerHTML = `
  <div class="rd" id="rd" data-size="${getSize()}">
    <div class="rd-bar" id="rd-bar" data-hidden="false">
      <a class="back" href="#/" aria-label="Back to your shelf">←</a>
      <span class="rd-dev" id="rd-dev" hidden></span>
      <div class="rd-where"><div class="rd-title" id="rd-title">Loading…</div><div class="rd-chapter" id="rd-chapter"></div></div>
      <div class="rd-tools">
        <button type="button" id="btn-toc" aria-label="Contents" aria-haspopup="dialog">☰ <span class="lbl">Contents</span></button>
        <button type="button" id="btn-find" aria-label="Search this book" aria-haspopup="dialog">⌕ <span class="lbl">Search</span></button>
        <button type="button" id="btn-aa" aria-label="Text size and theme" aria-haspopup="dialog">Aa</button>
        <button type="button" id="btn-hl" aria-label="Highlights" aria-haspopup="dialog">✎ <span class="lbl">Highlights</span></button>
      </div>
    </div>
    <div class="rd-stage" id="rd-stage"><div class="spread" id="rd-spread"></div></div>
    <div class="rd-scrub">
      <input type="range" id="rd-scrub" min="0" max="0" value="0" step="1" aria-label="Page">
      <div class="rd-count"><span id="rd-pg">Page 1 of 1</span><span id="rd-chap"></span></div>
    </div>
  </div>`;

  const rd = host.querySelector("#rd");
  const stage = host.querySelector("#rd-stage");
  const spreadEl = host.querySelector("#rd-spread");
  const bar = host.querySelector("#rd-bar");
  // db0 is where the library lives, so only a reading copy is worth naming in the bar.
  const devEl = host.querySelector("#rd-dev");
  if (getNode() !== "db0") {
    devEl.hidden = false;
    devEl.textContent = `on ${deviceName(getNode())}`;
    devEl.title = getNode();
  }
  const titleEl = host.querySelector("#rd-title");
  const chapterEl = host.querySelector("#rd-chapter");
  const scrub = host.querySelector("#rd-scrub");
  const pgEl = host.querySelector("#rd-pg");
  const chapEl = host.querySelector("#rd-chap");

  let sizePref = getSize(); // the Aa choice, which only changes the type
  let fit = SIZE_CHARS[sizePref]; // characters per page for this screen and this type
  let total = 0;
  let length = 0;
  let chapters = [];
  let page = 0; // first page index of the spread on screen
  let spread = window.matchMedia("(min-width: 1100px)").matches ? 2 : 1;
  let pages = []; // the pages on screen
  let cache = new Map();
  let highlights = [];
  let dead = false;
  let flashOffset = Number.isFinite(at) ? at : null;
  let saveTimer = null;
  let hideTimer = null;
  let resized = null;
  let fillRaises = 0; // the two chances a spread gets to grow into its box before the size is kept
  let flashTarget = null; // the offset a jump asked to show, kept so a repaint of the spread fades it again
  let flashTimer = null;
  const popups = new Set();
  const drawers = new Set();

  /* ---------- small helpers ---------- */

  const pageCount = () => Math.max(1, spread);

  const chapterFor = (idx) => {
    let found = null;
    for (const c of chapters) if (c.page <= idx) found = c;
    return found;
  };

  const pctThrough = (start) => (length ? Math.round((start / length) * 100) : 0);

  function fail(e) {
    if (dead) return;
    host.innerHTML = `<div class="fail">
      <h2>This book could not open</h2>
      <p>${esc(calm(e))}</p>
      <a class="pill acc" href="#/">Back to your shelf</a>
      <a class="pill" href="/explorer.html">Under the hood</a>
    </div>`;
    document.body.classList.remove("reading");
  }

  /* ---------- loading ---------- */

  async function load(from, count) {
    const want = [];
    for (let i = from; i < from + count; i++) want.push(cache.get(i));
    if (want.every(Boolean)) return want;
    const r = await call(`/books/${encodeURIComponent(id)}/pages?from=${from}&count=${count}&size=${fit}`);
    if (typeof r.total === "number") total = r.total;
    if (typeof r.length === "number") length = r.length;
    if (Array.isArray(r.chapters)) chapters = r.chapters;
    if (r.title) titleEl.textContent = r.title;
    for (const p of r.pages ?? []) cache.set(p.index, p);
    const out = [];
    for (let i = from; i < from + count; i++) {
      const p = cache.get(i);
      if (p) out.push(p);
    }
    return out;
  }

  /* ---------- fitting the page box ---------- */

  /** The width and height the CSS gives a page box; the real pages step aside for one frame's layout, never a paint.
   * Too wide an estimate clips text, and the retry below can only shrink once. */
  function pageBox() {
    const real = [...spreadEl.children];
    for (const el of real) el.style.display = "none";
    const ghosts = [];
    for (let i = 0; i < spread; i++) {
      const g = document.createElement("div");
      g.className = "rd-page";
      spreadEl.append(g);
      ghosts.push(g);
    }
    const box = ghosts[0].getBoundingClientRect();
    for (const g of ghosts) g.remove();
    for (const el of real) el.style.display = "";
    return box;
  }

  /** How many characters of the current type this screen's page box holds, at 92% of the measured room. */
  function measure() {
    const box = pageBox();
    const w = box.width;
    const h = box.height;
    if (!(w > 60 && h > 60)) return SIZE_CHARS[sizePref]; // not laid out yet
    const probe = document.createElement("div");
    probe.className = "rd-page probe";
    probe.style.width = `${w}px`;
    probe.style.height = `${h}px`;
    probe.innerHTML = `<div class="rd-body"><p class="rd-p">${SAMPLE.repeat(60)}</p></div>
      <div class="rd-foot">Page 1 of 1</div>`;
    rd.append(probe);
    const body = probe.querySelector(".rd-body");
    const para = probe.querySelector(".rd-p");
    const line = parseFloat(getComputedStyle(para).lineHeight) || 0;
    const charW = charWidth(probe, para);
    // .rd-foot is in the probe so the body measures the same height a real page gives it
    const pad = parseFloat(getComputedStyle(body).paddingTop) || 0; // the air above the text is not a line
    const lines = Math.floor((body.clientHeight - pad) / Math.max(1, line));
    const perLine = Math.floor(para.clientWidth / Math.max(0.1, charW));
    probe.remove();
    const chars = Math.floor(lines * perLine * 0.92);
    return Math.max(400, Math.min(8000, chars || SIZE_CHARS[sizePref]));
  }

  /** One unwrapped line in the paragraph's own type: a wrapped span's box is only its widest line. */
  function charWidth(probe, para) {
    const ruler = document.createElement("span");
    ruler.textContent = SAMPLE;
    const ps = getComputedStyle(para);
    ruler.style.cssText =
      "position:absolute;left:-10000px;top:0;visibility:hidden;white-space:nowrap;hyphens:none;" +
      `font-family:${ps.fontFamily};font-size:${ps.fontSize};font-weight:${ps.fontWeight};letter-spacing:${ps.letterSpacing}`;
    probe.append(ruler);
    const wide = ruler.getBoundingClientRect().width / ruler.textContent.length;
    ruler.remove();
    return wide;
  }

  /** The body clips what it cannot show, and its last paragraph's bottom margin is not text. */
  const overflows = () =>
    [...spreadEl.querySelectorAll(".rd-body")].some((b) => {
      const last = b.lastElementChild;
      return last ? last.offsetTop + last.offsetHeight > b.clientHeight + 1 : b.scrollHeight > b.clientHeight + 1;
    });

  /** How full the fullest page on screen is, as the bottom of its last paragraph over the box's room. */
  function fullness() {
    let best = 0;
    pages.forEach((p, i) => {
      const body = spreadEl.children[i]?.querySelector(".rd-body");
      // the last page of the book is short by nature and says nothing about the estimate
      if (!body || (total && p.index >= total - 1)) return;
      const room = body.clientHeight;
      if (!room) return;
      const last = body.lastElementChild;
      const used = last ? last.offsetTop + last.offsetHeight : 0;
      if (used / room > best) best = used / room;
    });
    return best;
  }

  /** The screen a settled size belongs to: the same window and the same Aa size lay out the same box. */
  const fitKey = () => `${window.innerWidth}x${window.innerHeight}:${sizePref}`;

  /** Paragraph text with the highlights and the Gutenberg italics that cover it, as ranges inside this paragraph. */
  function markedText(text, start) {
    const end = start + text.length;
    const hits = highlights
      .filter((h) => Number(h.end) > start && Number(h.start) < end)
      .sort((a, b) => Number(a.start) - Number(b.start))
      .map((h) => ({
        s: Math.max(0, Number(h.start) - start),
        e: Math.min(text.length, Number(h.end) - start),
        color: h.color || "yellow",
        id: h._docID,
      }))
      .filter((h) => h.e > h.s);
    const runs = italicRuns(text);
    if (!hits.length && !runs.length) return esc(text);
    const cuts = new Set([0, text.length]);
    for (const h of hits) {
      cuts.add(h.s);
      cuts.add(h.e);
    }
    // a run's two underscores are their own cuts, so they can be hidden without moving any offset
    for (const r of runs) {
      cuts.add(r.s - 1);
      cuts.add(r.s);
      cuts.add(r.e);
      cuts.add(r.e + 1);
    }
    const at = [...cuts].filter((n) => n >= 0 && n <= text.length).sort((a, b) => a - b);
    let out = "";
    for (let i = 0; i < at.length - 1; i++) {
      const a = at[i];
      const b = at[i + 1];
      if (b <= a) continue;
      const kept = runs.some((r) => (a === r.s - 1 && b === r.s) || (a === r.e && b === r.e + 1));
      let piece = kept ? `<span class="mk">_</span>` : esc(text.slice(a, b));
      const hit = hits.find((h) => h.s <= a && h.e >= b);
      if (hit) piece = `<mark class="hl c-${esc(hit.color)}" data-hid="${esc(hit.id)}">${piece}</mark>`;
      if (runs.some((r) => r.s <= a && r.e >= b)) piece = `<em>${piece}</em>`;
      out += piece;
    }
    return out;
  }

  /** The inner ranges of `_word_` pairs, with the underscores left outside so a `_` in prose is left alone. */
  function italicRuns(text) {
    const out = [];
    for (const m of text.matchAll(/(^|[\s([{"“'«—])_([^_\n]{1,400}?)_(?=$|[\s)\]}"”'»—.,;:!?…])/g)) {
      const s = m.index + m[1].length + 1;
      out.push({ s, e: s + m[2].length });
    }
    return out;
  }

  function pageHTML(p) {
    const heads = new Set(p.headings ?? []);
    const body = (p.paragraphs ?? []).map((text, i) => {
      const start = p.offsets?.[i] ?? p.start;
      const inner = markedText(text, start);
      return heads.has(i)
        ? `<h2 class="rd-h" data-start="${start}">${inner}</h2>`
        : `<p class="rd-p" data-start="${start}">${inner}</p>`;
    });
    return `<div class="rd-body">${body.join("")}</div><div class="rd-foot">Page ${p.index + 1} of ${total || p.index + 1}</div>`;
  }

  function paint(list) {
    pages = list.filter(Boolean);
    if (!pages.length) return;
    spreadEl.innerHTML = "";
    const animate = !matchMedia("(prefers-reduced-motion: reduce)").matches;
    for (const p of pages) {
      const pageEl = document.createElement("article");
      pageEl.className = "rd-page";
      pageEl.setAttribute("aria-label", `Page ${p.index + 1}`);
      pageEl.innerHTML = pageHTML(p);
      if (animate) pageEl.querySelector(".rd-body")?.classList.add("fade");
      spreadEl.append(pageEl);
    }
    const first = pages[0];
    const ch = first.chapter || chapterFor(first.index)?.title || "";
    chapterEl.textContent = ch;
    scrub.max = String(Math.max(0, (total || 1) - 1));
    scrub.value = String(first.index);
    pgEl.textContent = `Page ${first.index + 1} of ${total || first.index + 1} · ${pctThrough(first.start)}%`;
    chapEl.textContent = ch;
    if (flashOffset != null) {
      flashTarget = flashOffset;
      flashOffset = null; // only a jump sets a target; every paint of it keeps the fade on the words
    }
    if (flashTarget != null) {
      const want = flashTarget;
      // the paragraph's box is only where it lands after the frame that lays it out and the one that shows it
      requestAnimationFrame(() => requestAnimationFrame(() => !dead && flashAt(want)));
    }
  }

  /** A 2.5 s fade on the paragraph holding an offset, from `?at=` or a highlight jump. */
  function flashAt(offset) {
    const nodes = [...spreadEl.querySelectorAll("[data-start]")];
    let hit = null;
    let last = null;
    for (const n of nodes) {
      last = n;
      const s = Number(n.dataset.start);
      const len = (n.textContent ?? "").length;
      if (offset >= s && offset < s + len + 1) {
        hit = n;
        break;
      }
    }
    hit ??= last;
    if (!hit) return;
    hit.classList.remove("flash");
    void hit.offsetWidth;
    hit.classList.add("flash");
    clearTimeout(flashTimer);
    flashTimer = setTimeout(() => hit.classList.remove("flash"), 2600);
  }

  /** A spread at a new size, found by offset so the reader keeps their place in the words. */
  async function resizedTo(size, keep) {
    fit = Math.max(400, Math.min(8000, Math.round(size)));
    cache = new Map(); // a smaller page is a different page, so nothing cached under this size still holds
    const loc = await call(`/books/${encodeURIComponent(id)}/locate?offset=${keep}&size=${fit}`).catch(() => null);
    return loc && Number.isFinite(loc.page) ? loc.page : null;
  }

  async function go(index, opts = {}) {
    if (dead) return;
    // Before the first load the page count is unknown, so only the server can clamp.
    const target = Math.max(0, total ? Math.min(total - 1, index) : index);
    let list;
    try {
      list = await load(target, pageCount());
    } catch (e) {
      fail(e);
      return;
    }
    if (dead || !list.length) return;
    if (list[0].index !== target) list = [list[0]]; // the end of the book can return fewer pages
    page = list[0].index;
    paint(list);
    if (!opts.refit && overflows()) {
      // one refetch at 85%, found by offset so the reader keeps their place in the words
      const was = fit;
      const keep = list[0].start ?? 0;
      const at = await resizedTo(fit * 0.85, keep);
      await go(at ?? target, { ...opts, refit: true });
      if (overflows()) {
        // the estimate was wrong for this one page; the old size keeps every other page right
        const back = await resizedTo(was, keep);
        await go(back ?? target, { ...opts, refit: true });
      }
      setFit(fitKey(), fit); // whatever this spread settled on is the size this screen wants
      return;
    }
    // A page that ends well above its footer means the estimate ran low; two raises, then keep the size.
    if (!opts.refit) {
      await Promise.race([fontsReady(), new Promise((r) => setTimeout(r, 400))]);
      while (await grow(list[0].start ?? 0, opts)) {}
      setFit(fitKey(), fit);
    }
    void load(page + pageCount(), pageCount()).catch(() => {}); // prefetch the next spread
    if (!opts.quiet) scheduleSave();
  }

  /** Grows the size of the spread on screen toward the room its fullest page leaves unused. */
  async function grow(keep, opts) {
    if (dead || fillRaises >= 2) return false;
    const filled = fullness();
    // nothing painted, or a page that already fills the box
    if (!(filled > 0.05 && filled < 0.85)) return false;
    // the room over the room used, kept a little under so the next page cannot clip
    const want = Math.min(fit * 1.6, (fit / filled) * 0.95);
    if (!(want > fit * 1.02)) return false;
    const was = fit;
    fillRaises += 1;
    const at = await resizedTo(want, keep);
    if (at == null || dead) return false;
    await go(at, { ...opts, refit: true });
    if (overflows()) {
      // this spread held more text than the raise allowed; the size that fit keeps the rest right
      const back = await resizedTo(was, keep);
      if (back != null && !dead) await go(back, { ...opts, refit: true });
    }
    return true;
  }

  const next = () => go(page + pageCount());
  const prev = () => go(page - pageCount());

  /** Lands on the page holding `offset` and pulses the paragraph there, as `?at=` does. */
  async function jump(offset) {
    try {
      const loc = await call(`/books/${encodeURIComponent(id)}/locate?offset=${offset}&size=${fit}`);
      flashOffset = offset;
      await go(loc.page ?? 0);
    } catch (e) {
      toastLine(calm(e));
    }
  }

  /** Re-measures the page box for a new Aa size or screen, then returns to the same words. */
  async function refit(want, keep, opts = {}) {
    sizePref = want;
    setSizePref(sizePref);
    rd.dataset.size = sizePref;
    cache = new Map();
    fillRaises = 0; // a new box deserves its own two raises
    fit = getFit(fitKey()) ?? measure(); // a screen that settled before starts at its own size
    const loc = await call(`/books/${encodeURIComponent(id)}/locate?offset=${keep}&size=${fit}`).catch(() => null);
    await go(loc && Number.isFinite(loc.page) ? loc.page : 0, opts);
  }

  /* ---------- progress ---------- */

  function scheduleSave() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(save, 800);
  }
  async function save() {
    const first = pages[0];
    if (!first || dead) return;
    try {
      await call(`/books/${encodeURIComponent(id)}/progress`, { method: "PUT", body: { offset: first.start } });
    } catch {}
  }
  function flushSave() {
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
      void save();
    }
  }

  /* ---------- highlights ---------- */

  async function loadHighlights() {
    try {
      const rows = await call(`/books/${encodeURIComponent(id)}/highlights`);
      highlights = Array.isArray(rows) ? rows : [];
    } catch {
      highlights = [];
    }
  }

  async function repaint() {
    paint(pages);
    renderHighlightDrawer();
  }

  async function addHighlight(start, end, text, color = "yellow", note = "") {
    try {
      const row = await call(`/books/${encodeURIComponent(id)}/highlights`, {
        body: { start, end, text, note, color },
      });
      highlights = [...highlights, row].sort((a, b) => Number(a.start) - Number(b.start));
      await repaint();
      return row;
    } catch (e) {
      toastLine(calm(e));
      return null;
    }
  }

  async function patchHighlight(row, patch) {
    try {
      const out = await call(`/highlights/${encodeURIComponent(row._docID)}`, { method: "PATCH", body: patch });
      highlights = highlights.map((h) => (h._docID === row._docID ? { ...h, ...(out && !out.error ? out : patch) } : h));
    } catch (e) {
      // keep the local change visible, the next open will reconcile
    }
    await repaint();
  }

  async function deleteHighlight(row) {
    try {
      await call(`/highlights/${encodeURIComponent(row._docID)}`, { method: "DELETE" });
    } catch (e) {
      toastLine(calm(e));
    }
    highlights = highlights.filter((h) => h._docID !== row._docID);
    await repaint();
  }

  function toastLine(text) {
    const d = document.createElement("div");
    d.className = "toast";
    d.setAttribute("role", "status");
    d.textContent = text;
    document.body.append(d);
    setTimeout(() => d.remove(), 4200);
  }

  /* ---------- popovers and drawers ---------- */

  function popup(anchor, html) {
    closePopups();
    const pop = document.createElement("div");
    pop.className = "pop";
    pop.setAttribute("role", "dialog");
    pop.innerHTML = html;
    document.body.append(pop);
    place(pop, anchor);
    popups.add(pop);
    const onDoc = (e) => {
      if (!pop.contains(e.target)) closePopups();
    };
    setTimeout(() => document.addEventListener("pointerdown", onDoc), 0);
    pop._onDoc = onDoc;
    return pop;
  }

  function closePopups() {
    for (const p of popups) {
      document.removeEventListener("pointerdown", p._onDoc);
      document.removeEventListener("click", p._onDoc);
      p.remove();
    }
    popups.clear();
  }

  function place(pop, anchor) {
    const r = anchor?.getBoundingClientRect?.() ?? { left: 20, top: 60, right: 20, bottom: 60, width: 0, height: 0 };
    const w = pop.offsetWidth;
    const h = pop.offsetHeight;
    const left = Math.min(Math.max(8, r.left), Math.max(8, window.innerWidth - w - 8));
    let top = r.bottom + 8;
    if (top + h > window.innerHeight - 12) top = Math.max(12, r.top - h - 8);
    pop.style.left = `${left}px`;
    pop.style.top = `${top}px`;
  }

  function drawer(side, title, node) {
    closeDrawers();
    const d = document.createElement("aside");
    d.className = `drawer${side === "right" ? " right" : ""}`;
    d.setAttribute("role", "dialog");
    d.setAttribute("aria-label", title);
    d.innerHTML = `<div class="drawer-head"><h3>${esc(title)}</h3>
      <button type="button" class="ghost" data-close aria-label="Close">✕</button></div>`;
    const body = document.createElement("div");
    body.className = "drawer-body";
    body.append(node);
    d.append(body);
    d.querySelector("[data-close]").addEventListener("click", () => closeDrawers());
    document.body.append(d);
    drawers.add(d);
    requestAnimationFrame(() => d.setAttribute("data-open", "true"));
    return d;
  }

  function closeDrawers() {
    for (const d of drawers) {
      d.remove();
    }
    drawers.clear();
  }

  function openContents() {
    const list = document.createElement("div");
    const current = chapterFor(page);
    if (!chapters.length) list.innerHTML = `<p class="small muted" style="padding:10px">This book has no chapter headings.</p>`;
    for (const c of chapters) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "item";
      b.innerHTML = `<span>${esc(c.title || "Untitled")}</span><small>page ${c.page + 1}</small>`;
      if (current && current.page === c.page && current.title === c.title) b.setAttribute("aria-current", "true");
      b.addEventListener("click", () => {
        closeDrawers();
        void go(c.page);
      });
      list.append(b);
    }
    drawer("left", "Contents", list);
  }

  function highlightNode() {
    const wrap = document.createElement("div");
    if (!highlights.length) {
      wrap.innerHTML = `<p class="small muted" style="padding:10px">Select a passage as you read to keep it here.</p>`;
      return wrap;
    }
    for (const h of highlights) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "hl-item";
      b.innerHTML = `<div class="qt"><span class="swatch dot c-${esc(h.color || "yellow")}"></span>${esc(String(h.text || "").slice(0, 220))}</div>
        ${h.note ? `<div class="nt">${esc(h.note)}</div>` : ""}`;
      b.addEventListener("click", () => {
        closeDrawers();
        void jump(Number(h.start));
      });
      wrap.append(b);
    }
    return wrap;
  }

  function renderHighlightDrawer() {
    const d = [...drawers].find((x) => x.dataset.kind === "hl");
    if (!d) return;
    const body = d.querySelector(".drawer-body");
    body.innerHTML = "";
    body.append(highlightNode());
  }

  /* ---------- search this book ---------- */

  function openFind() {
    const box = document.createElement("div");
    box.innerHTML = `<form class="findbar">
        <label class="sr" for="find-q">Search this book</label>
        <input id="find-q" type="search" placeholder="Search this book…" autocomplete="off" enterkeyhint="search">
        <button class="primary" type="submit">Find</button>
      </form>
      <div class="find-out" id="find-out"><p class="small muted" style="padding:10px">Search for a scene, a line, an idea. The passages come back by meaning.</p></div>`;
    const d = drawer("right", "Search this book", box);
    d.dataset.kind = "find";
    const form = box.querySelector(".findbar");
    const field = box.querySelector("#find-q");
    const out = box.querySelector("#find-out");
    let mine = 0;

    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      const text = field.value.trim();
      if (!text) return field.focus();
      const run = ++mine;
      out.innerHTML = busy("Searching this book…");
      let res;
      try {
        res = await call("/ask", { body: { text, limit: 10, bookID: id } });
      } catch (err) {
        if (run === mine && !dead) out.innerHTML = `<p class="err">${esc(searchFailure(err))}</p>`;
        return;
      }
      if (run !== mine || dead) return;
      const rows = Array.isArray(res?.results) ? res.results : [];
      if (!rows.length) {
        out.innerHTML = `<p class="small muted" style="padding:10px">Nothing in this book is close to that.</p>`;
        return;
      }
      out.innerHTML = "";
      for (const r of rows) {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "find-item";
        b.innerHTML = `<div class="find-where">${esc(r.chapter || "Opening")} · page ${Number(r.page) + 1}</div>
          <div class="find-text">${esc(String(r.text ?? "").slice(0, 240))}</div>`;
        b.addEventListener("click", () => {
          closeDrawers();
          void jump(Number(r.offset) || 0);
        });
        out.append(b);
      }
    });
    setTimeout(() => field.focus({ preventScroll: true }), 60);
  }

  const searchFailure = (e) =>
    /search needs ollama/i.test(calm(e)) ? "Search needs the embedding model. Start Ollama and restart the app." : calm(e);

  /* ---------- selection toolbar ---------- */

  const offsetIn = (node, offset, paragraph) => {
    const r = document.createRange();
    r.setStart(paragraph, 0);
    try {
      r.setEnd(node, offset);
    } catch {
      return 0;
    }
    return r.toString().length;
  };

  const paragraphOf = (node) => {
    let el = node.nodeType === 1 ? node : node.parentElement;
    while (el && !el.dataset?.start) el = el.parentElement;
    return el && spreadEl.contains(el) ? el : null;
  };

  function selectionInfo() {
    const sel = window.getSelection();
    if (!sel || sel.isCollapsed || !sel.rangeCount) return null;
    const range = sel.getRangeAt(0);
    const startEl = paragraphOf(range.startContainer);
    const endEl = paragraphOf(range.endContainer);
    if (!startEl || !endEl) return null;
    const text = sel.toString().trim();
    if (!text) return null;
    const start = Number(startEl.dataset.start) + offsetIn(range.startContainer, range.startOffset, startEl);
    const end = Number(endEl.dataset.start) + offsetIn(range.endContainer, range.endOffset, endEl);
    if (!(end > start)) return null;
    return { start, end, text, rect: range.getBoundingClientRect() };
  }

  function showTools(info) {
    closePopups();
    const el = document.createElement("div");
    el.className = "tools";
    el.setAttribute("role", "toolbar");
    el.setAttribute("aria-label", "Highlight this passage");
    el.innerHTML = COLORS.map((c) => `<button type="button" class="dot c-${c}" data-color="${c}" aria-label="Highlight in ${c}"></button>`).join("")
      + `<span class="sep"></span><button type="button" data-note>Note</button><button type="button" data-similar>Find similar</button>`;
    document.body.append(el);
    const r = info.rect;
    const w = el.offsetWidth;
    el.style.left = `${Math.min(Math.max(w / 2 + 8, r.left + r.width / 2), window.innerWidth - w / 2 - 8)}px`;
    el.style.top = `${Math.max(56, r.top - 8)}px`;
    popups.add(el);
    const onDown = (e) => {
      if (!el.contains(e.target)) {
        closePopups();
        window.getSelection()?.removeAllRanges();
      }
    };
    setTimeout(() => document.addEventListener("pointerdown", onDown), 0);
    el._onDoc = onDown;

    el.addEventListener("click", async (e) => {
      const color = e.target.closest("[data-color]")?.dataset.color;
      const wantNote = e.target.closest("[data-note]");
      const similar = e.target.closest("[data-similar]");
      if (similar) {
        closePopups();
        location.hash = `#/ask?q=${encodeURIComponent(info.text.slice(0, 300))}`;
        return;
      }
      if (!color && !wantNote) return;
      const row = await addHighlight(info.start, info.end, info.text, color || "yellow");
      closePopups();
      window.getSelection()?.removeAllRanges();
      if (row && wantNote) {
        const mark = spreadEl.querySelector(`mark[data-hid="${CSS.escape(row._docID)}"]`);
        if (mark) openMark(row, mark);
      }
    });
  }

  /* ---------- a mark's popover ---------- */

  function openMark(row, anchor) {
    const pop = popup(anchor, `
      <div class="qt" style="font:400 13.5px/1.5 var(--f-read);max-height:6.5em;overflow:auto">${esc(String(row.text || "").slice(0, 400))}</div>
      <div class="row">${COLORS.map((c) => `<button type="button" class="dot c-${c}" data-color="${c}" aria-label="Change to ${c}" ${row.color === c ? 'aria-pressed="true"' : ""}></button>`).join("")}</div>
      <label for="hl-note">Note</label>
      <textarea id="hl-note" placeholder="Why does this matter?">${esc(row.note ?? "")}</textarea>
      <div class="row"><button type="button" class="primary" data-save>Save note</button>
        <button type="button" class="danger" style="color:var(--gone)" data-del>Delete</button></div>`);
    const area = pop.querySelector("#hl-note");
    pop.addEventListener("click", async (e) => {
      const color = e.target.closest("[data-color]")?.dataset.color;
      if (color) {
        closePopups();
        await patchHighlight(row, { color });
        row.color = color;
        return;
      }
      if (e.target.closest("[data-save]")) {
        closePopups();
        await patchHighlight(row, { note: area.value.trim() });
        toastLine("Note saved");
        return;
      }
      if (e.target.closest("[data-del]")) {
        closePopups();
        await deleteHighlight(row);
      }
    });
    setTimeout(() => area.focus({ preventScroll: true }), 30);
  }

  /* ---------- the Aa popover ---------- */

  function openSettings(anchor) {
    const pop = popup(anchor, `
      <label>Text size</label>
      <div class="size-row">${["s", "m", "l"].map((s) => `<button type="button" data-size="${s}" aria-pressed="${sizePref === s}" aria-label="${s === "s" ? "Small" : s === "m" ? "Medium" : "Large"} text">${s.toUpperCase()}</button>`).join("")}</div>
      <label>Theme</label>
      <div class="theme-row">${[["light", "Light"], ["sepia", "Sepia"], ["dark", "Dark"]].map(([t, l]) => `<button type="button" data-theme="${t}" aria-pressed="${(getTheme() || "") === t}">${l}</button>`).join("")}</div>`);
    pop.addEventListener("click", async (e) => {
      const s = e.target.closest("[data-size]");
      const t = e.target.closest("[data-theme]");
      if (s) {
        const want = s.dataset.size;
        if (want === sizePref) return closePopups();
        const keep = pages[0]?.start ?? 0;
        closePopups();
        try {
          await refit(want, keep, { quiet: true });
          await save();
        } catch (err) {
          toastLine(calm(err));
        }
        return;
      }
      if (t) {
        const want = t.dataset.theme;
        const current = getTheme() || (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
        setThemePref(want === current ? "" : want);
        syncTheme();
        closePopups();
        openSettings(anchor);
      }
    });
  }

  /* ---------- the top bar's auto-hide ---------- */

  function showBar() {
    bar.dataset.hidden = "false";
    clearTimeout(hideTimer);
    hideTimer = setTimeout(maybeHide, 3000);
  }
  function maybeHide() {
    if (drawers.size || popups.size) return showBar();
    if (bar.contains(document.activeElement)) return showBar();
    bar.dataset.hidden = "true";
  }

  /* ---------- wiring ---------- */

  const onMove = () => showBar();
  const onKey = (e) => {
    if (e.metaKey || e.ctrlKey || e.altKey) return;
    // typing and focused controls keep their keys
    if (/^(INPUT|TEXTAREA|SELECT|BUTTON|A)$/.test(e.target?.tagName ?? "") || e.target?.isContentEditable) return;
    const k = e.key;
    if (k === "ArrowRight" || k === "PageDown" || k === " ") {
      e.preventDefault();
      showBar();
      void next();
    } else if (k === "ArrowLeft" || k === "PageUp") {
      e.preventDefault();
      showBar();
      void prev();
    } else if (k === "Home") {
      e.preventDefault();
      void go(0);
    } else if (k === "End") {
      e.preventDefault();
      void go((total || 1) - 1);
    } else if (k === "Escape") {
      closePopups();
      closeDrawers();
    }
  };

  const onScrubInput = () => {
    const idx = Number(scrub.value);
    const p = cache.get(idx);
    const c = chapterFor(idx);
    pgEl.textContent = `Page ${idx + 1} of ${total} · ${p ? pctThrough(p.start) : Math.round((idx / Math.max(1, total)) * 100)}%`;
    chapEl.textContent = c?.title ?? "";
  };
  const onScrubChange = () => {
    void go(Number(scrub.value));
  };

  const onStageClick = (e) => {
    if (e.target.closest("mark.hl")) return;
    if (window.getSelection()?.toString().trim()) return;
    if (e.target.closest(".pop,.tools,.drawer")) return;
    const x = e.clientX / window.innerWidth;
    if (x > 0.75) return void next();
    if (x < 0.25) return void prev();
    showBar();
  };

  const onUp = () => {
    setTimeout(() => {
      const info = selectionInfo();
      if (info) showTools(info);
    }, 10);
  };

  let touch = null;
  const onTouchStart = (e) => {
    touch = e.touches.length === 1 ? { x: e.touches[0].clientX, y: e.touches[0].clientY, t: Date.now() } : null;
  };
  const onTouchEnd = (e) => {
    if (!touch) return;
    const t = e.changedTouches[0];
    const dx = t.clientX - touch.x;
    const dy = t.clientY - touch.y;
    const quick = Date.now() - touch.t < 700;
    touch = null;
    if (!quick || Math.abs(dx) < 55 || Math.abs(dy) > 70) return;
    if (dx < 0) void next();
    else void prev();
  };

  const onMarkClick = (e) => {
    const m = e.target.closest("mark.hl");
    if (!m) return;
    e.stopPropagation();
    const row = highlights.find((h) => h._docID === m.dataset.hid);
    if (row) openMark(row, m);
  };

  stage.addEventListener("click", onStageClick);
  spreadEl.addEventListener("click", onMarkClick);
  document.addEventListener("click", onUp);
  document.addEventListener("mousemove", onMove, { passive: true });
  document.addEventListener("keydown", onKey);
  stage.addEventListener("touchstart", onTouchStart, { passive: true });
  stage.addEventListener("touchend", onTouchEnd, { passive: true });
  bar.addEventListener("focusin", showBar);
  scrub.addEventListener("input", onScrubInput);
  scrub.addEventListener("change", onScrubChange);
  host.querySelector("#btn-toc").addEventListener("click", () => (drawers.size ? closeDrawers() : openContents()));
  host.querySelector("#btn-hl").addEventListener("click", () => {
    if (drawers.size) return closeDrawers();
    const d = drawer("right", "Highlights", highlightNode());
    d.dataset.kind = "hl";
  });
  host.querySelector("#btn-aa").addEventListener("click", (e) => openSettings(e.currentTarget));
  host.querySelector("#btn-find").addEventListener("click", () => (drawers.size ? closeDrawers() : openFind()));
  const onResize = () => {
    clearTimeout(resized);
    resized = setTimeout(() => {
      const want = window.matchMedia("(min-width: 1100px)").matches ? 2 : 1;
      const spreadMoved = want !== spread;
      spread = want; // measure() lays out this many page boxes, so the count has to be settled first
      const keep = pages[0]?.start ?? 0;
      // a size this screen settled on before beats a fresh estimate, which runs in whatever face has landed
      const settled = getFit(fitKey());
      const target = settled ?? measure();
      // a narrow screen hides the second page, so a new fit only matters when the box actually changed
      if (!spreadMoved && Math.abs(target - fit) <= Math.max(60, fit * 0.04)) return;
      fillRaises = 0; // the two raises belong to the box, and this is a new one
      void refit(sizePref, keep, { quiet: true });
    }, 300);
  };
  // The first estimate is taken in the face the browser had at hand; the reading face lays out wider, so a fill
  // check waits for it, but not for long, as a font host that never answers must not hold up the reader.
  const fontsReady = () => document.fonts?.ready ?? Promise.resolve(null);
  const onFonts = () => void refit(sizePref, pages[0]?.start ?? 0, { quiet: true });
  window.addEventListener("resize", onResize);
  document.fonts?.addEventListener?.("loadingdone", onFonts); // the reading face lands after first paint

  /* ---------- open ---------- */

  showBar();
  syncTheme();
  try {
    let start = 0;
    fit = getFit(fitKey()) ?? measure(); // a screen that settled before starts at its own size
    const prog = await call(`/books/${encodeURIComponent(id)}/progress`).catch(() => null);
    const target = Number.isFinite(flashOffset) && flashOffset != null ? flashOffset : Number(prog?.offset ?? 0);
    if (target > 0) {
      const loc = await call(`/books/${encodeURIComponent(id)}/locate?offset=${target}&size=${fit}`).catch(() => null);
      if (loc && Number.isFinite(loc.page)) start = loc.page;
    }
    await loadHighlights();
    await go(start, { quiet: true });
    if (!total && !pages.length) throw new Error("This book has no pages yet.");
    await save();
  } catch (e) {
    fail(e);
  }

  return () => {
    flushSave();
    dead = true;
    clearTimeout(hideTimer);
    clearTimeout(resized);
    clearTimeout(saveTimer);
    clearTimeout(flashTimer);
    stage.removeEventListener("click", onStageClick);
    spreadEl.removeEventListener("click", onMarkClick);
    document.removeEventListener("click", onUp);
    document.removeEventListener("mousemove", onMove);
    document.removeEventListener("keydown", onKey);
    stage.removeEventListener("touchstart", onTouchStart);
    stage.removeEventListener("touchend", onTouchEnd);
    window.removeEventListener("resize", onResize);
    document.fonts?.removeEventListener?.("loadingdone", onFonts);
    closePopups();
    closeDrawers();
    document.body.classList.remove("reading");
    syncTheme();
  };
}
