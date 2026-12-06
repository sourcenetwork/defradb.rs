// The reader: spreads measured in this browser, placed by character offset, with highlights and text settings.
import { busy, esc } from "../js/core.js";
import { bookPath, call, calm, deviceName, FONTS, getFont, getNode, getSize, getTheme, minutesFor, setFontPref, setSizePref, setThemePref, syncTheme, timeLabel } from "./store.js";
import { TextSource, layoutPage } from "./layout.js";
import { Pager, alignLeft, forgetMap, layoutKey, readMap, writeMap } from "./pager.js";
import { beat, counter, localDay, markSent, pending, STEP_SECONDS, STEP_MS, touch, turnPage } from "./activity.js";

const COLORS = ["yellow", "green", "blue", "pink"];
// More book text than the widest page this app can draw holds, so one read fills a page.
const AHEAD = 12000;
// How far before the current page a backward walk starts, so the page edge is found by walking forward.
const BACK = 4000;
// Often enough that a mark made on another device shows while you are still reading.
const LIVE_MS = 5000;
// Long enough to notice the bar, short enough that it stops covering the last line of the page.
const REMOTE_MS = 20000;

export async function renderReader(host, params = {}) {
  const id = params.id;
  const asked = Number(params.at);
  const atOpen = params.at != null && params.at !== "" && Number.isFinite(asked) ? asked : null;

  document.body.classList.add("reading");
  host.innerHTML = `
  <div class="rd" id="rd" data-size="${getSize()}" data-font="${getFont()}">
    <div class="rd-bar" id="rd-bar" data-hidden="false">
      <a class="back" href="#/" aria-label="Back to your shelf">←</a>
      <span class="rd-dev" id="rd-dev" hidden></span>
      <div class="rd-where"><a class="rd-title" id="rd-title" href="#/">Loading…</a><div class="rd-chapter" id="rd-chapter"></div></div>
      <div class="rd-tools">
        <button type="button" id="btn-toc" aria-label="Contents" aria-haspopup="dialog">☰ <span class="lbl">Contents</span></button>
        <button type="button" id="btn-find" aria-label="Search this book" aria-haspopup="dialog">⌕ <span class="lbl">Search</span></button>
        <button type="button" id="btn-aa" aria-label="Text size and theme" aria-haspopup="dialog">Aa</button>
        <button type="button" id="btn-hl" aria-label="Highlights" aria-haspopup="dialog">✎ <span class="lbl">Highlights</span></button>
        <button type="button" id="btn-help" aria-label="Reading keys" aria-haspopup="dialog" title="Reading keys (?)">?</button>
      </div>
    </div>
    <div class="rd-stage" id="rd-stage"><div class="spread" id="rd-spread"></div></div>
    <div class="rd-scrub">
      <input type="range" id="rd-scrub" min="0" max="1000" value="0" step="1" aria-label="Position in the book">
      <div class="rd-count"><span class="rd-pgwrap"><span id="rd-pg">Page 1</span><span class="rd-counting" id="rd-counting" hidden></span></span><span class="rd-pos"><span class="rd-chap" id="rd-chap"></span><span class="rd-left" id="rd-left"></span></span></div>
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
  const leftEl = host.querySelector("#rd-left");
  const countingEl = host.querySelector("#rd-counting");

  // The app server cuts the book into its own pages; this source holds that text and hands it over as blocks.
  const source = new TextSource((path) => call(path), bookPath(id));

  let sizePref = getSize();
  let fontPref = getFont();
  let offset = 0; // the left page's first character: the position, and the only thing progress stores
  let onScreen = []; // the pages drawn now, as their [start, end) ranges
  let chapters = [];
  let metaLength = 0;
  let shownPage = 0;
  let perPage = Number(localStorage.getItem(scaleKey())) || 1400; // characters a page held lately, only used to say roughly how far in the reader is
  let pageTotalAt = 0; // the book's page count, estimated once where the reader landed so it does not wobble per turn
  let highlights = [];
  let dead = false;
  let turnToken = 0;
  let flashWant = Number.isFinite(atOpen) ? atOpen : null;
  let saveTimer = null;
  let hideTimer = null;
  let resizeTimer = null;
  let flashTimer = null;
  let liveTimer = null; // the poll's interval, which runs only while the tab is visible
  let liveRun = null; // the round in flight, so a resume waits for it rather than overlapping
  let drawsActive = 0;
  let drawnWithMap = false;
  let map = null; // the page starts of this layout once counted, the only source of page numbers
  let mapKey = "";
  let pager = null;
  let probe = null;
  let probeRect = null;
  let staleCount = 0;
  let liveBusy = false; // a round runs while saving, turning or repainting, which it would otherwise undo
  // Reading time and pages, counted here and sent with the saves rather than on a request of their own.
  const activity = counter();
  let lastRemoteAt = ""; // the other device's move shown lately, so one move shows one bar
  let drawnHighlights = ""; // the marks on screen, so a poll repaints only a real change
  let castTimer = null;
  const castBar = document.createElement("div");
  castBar.className = "cast";
  castBar.hidden = true;
  document.body.append(castBar);
  castBar.addEventListener("click", (e) => {
    if (e.target.closest("[data-close]")) return void hideCast();
    if (!e.target.closest("[data-go]")) return;
    const want = Number(castBar.querySelector("[data-go]")?.dataset.go) || 0;
    hideCast();
    void jump(want);
  });
  const popups = new Set();
  const drawers = new Set();

  /* ---------- small helpers ---------- */

  const total = () => source.length || metaLength;
  const spreadCount = () => (matchMedia("(min-width: 1100px)").matches ? 2 : 1);
  const calmMotion = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
  const percent = () => (total() ? Math.min(1, offset / total()) : 0);
  const mapped = () => (map?.done ? map : null);
  const tilde = () => (mapped() ? "" : "~");
  const pageNumber = (at) => (mapped() ? map.pageOf(at) + 1 : Math.max(1, Math.floor(at / Math.max(400, perPage)) + 1));
  const pageTotal = (n) => (mapped() ? map.starts.length : Math.max(n, pageTotalAt || 1));
  const pageLine = (n) => `Page ${tilde()}${n} of ${tilde()}${pageTotal(n)}`;

  const chapterAt = (at) => {
    let found = "";
    for (const c of chapters) if (Number(c.offset) <= at) found = c.title;
    return found;
  };

  /** The reading time left in this chapter and in the book, from `at`. */
  function timeLeft(at) {
    const chars = total();
    if (!chars) return "";
    const nextChapter = chapters.map((c) => Number(c.offset)).find((o) => o > at) ?? chars;
    return `${timeLabel(minutesFor(nextChapter - at))} left in chapter · ${timeLabel(minutesFor(chars - at))} left in book`;
  }

  // Page size depends on the box and the type, so each layout keeps its own measure between visits.
  function scaleKey() {
    return `folio.pageScale.${getSize()}.${getFont()}.${Math.round(innerWidth / 100)}`;
  }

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

  function toastLine(text) {
    const d = document.createElement("div");
    d.className = "toast";
    d.setAttribute("role", "status");
    d.textContent = text;
    document.body.append(d);
    setTimeout(() => d.remove(), 4200);
  }

  /* ---------- laying out the spread ---------- */

  /** An empty page: the box the text is measured in, and the line under it saying where the reader is. */
  const pageArt = () => {
    const el = document.createElement("article");
    el.className = "rd-page";
    // The foot takes its room before any text is measured, so a page is measured in the box it is read in.
    el.innerHTML = `<div class="rd-body"></div><div class="rd-foot">Page 1</div>`;
    return el;
  };

  /** A block as the reader sees it, with the highlights and italics that cover it. */
  const renderBlock = (block, text) => {
    const el = document.createElement(block.heading ? "h2" : "p");
    el.className = block.heading ? "rd-h" : "rd-p";
    el.dataset.start = String(block.start);
    el.innerHTML = markedText(text, block.start);
    return el;
  };

  /** The text from `offset` on, with the pages around it loaded so a turn needs no request. */
  const blocksAt = async (from, src = source) => {
    await src.ensure(from);
    return src.blocksFrom(from, AHEAD);
  };

  /** Lays one page out in its own box, reading on once if the box was left short of text rather than room. */
  async function fill(body, from, src = source) {
    let got = await blocksAt(from, src);
    let placed = layoutPage(body, got.blocks, renderBlock);
    if (got.more && placed.end > from && body.scrollHeight <= body.clientHeight + 1) {
      await src.ensure(placed.end);
      if (dead) return placed;
      body.replaceChildren();
      got = src.blocksFrom(from, AHEAD);
      placed = layoutPage(body, got.blocks, renderBlock);
    }
    if (placed.blocks.length) return placed;
    // Not one word fitted, which a box with no height yet can do; showing the block whole beats losing its text.
    const first = got.blocks.find((b) => b.text);
    if (!first) return placed;
    body.replaceChildren(renderBlock(first, first.text));
    return { blocks: [first], end: first.start + first.text.length };
  }

  /** A poll never repaints over a spread being measured, and a spread that fails must not leave it thinking one is. */
  async function goTo(target, opts = {}) {
    liveBusy = true;
    drawsActive++;
    try {
      await drawSpread(target, opts);
    } finally {
      drawsActive--;
      liveBusy = drawsActive > 0;
    }
    if (!drawsActive && !dead && mapped() && !drawnWithMap) await goTo(offset, { quiet: true, step: 0 });
  }

  /** Draws the spread that begins at `target`, measuring every page in the box it will be read in. */
  async function drawSpread(target, opts = {}) {
    const token = ++turnToken;
    drawnWithMap = false;
    // Only clamp to a known length: before the first read it is zero, and clamping would throw the reader to the start.
    const reach = Math.max(0, total() - 1);
    const asked = Math.round(Number(target) || 0);
    let at = total() ? Math.max(0, Math.min(asked, reach)) : Math.max(0, asked);

    spreadEl.innerHTML = "";
    const arts = [];
    for (let i = 0; i < spreadCount(); i++) {
      const el = pageArt();
      spreadEl.append(el);
      arts.push(el);
    }
    syncMap(arts[0]);
    const known = mapped();
    let left = 0;
    if (known) {
      const want = opts.raw != null && total() ? Math.max(0, Math.min(Math.round(Number(opts.raw) || 0), reach)) : at;
      left = alignLeft(known.pageOf(want), arts.length);
      at = known.starts[left];
    }

    const drawn = [];
    let from = at;
    for (const art of arts) {
      const placed = await fill(art.querySelector(".rd-body"), from);
      if (dead || token !== turnToken) return;
      const end = placed.end > from ? placed.end : from + 1;
      drawn.push({ start: from, end });
      from = end;
    }

    onScreen = drawn;
    offset = at;
    const fits = !known || mapFits(known, left, drawn);
    if (known && !fits) staleMap();
    drawnWithMap = !!known && fits;
    if (drawnWithMap) shownPage = left + 1;
    else {
      // Turns count from where the reader landed, so pages go 30, 31, 32 and back; only a jump estimates afresh.
      if (at === 0) shownPage = 1;
      else if (opts.step && shownPage) shownPage = Math.max(1, shownPage + opts.step * arts.length);
      else if (opts.step !== 0 || !shownPage) shownPage = pageNumber(at);
      if (opts.step === undefined || !pageTotalAt) pageTotalAt = Math.max(shownPage, Math.round(total() / Math.max(400, perPage)));
    }
    for (let i = 0; i < arts.length; i++) {
      const n = shownPage + i;
      arts[i].setAttribute("aria-label", `Page ${tilde()}${n}`);
      arts[i].querySelector(".rd-foot").textContent = `Page ${tilde()}${n}`;
      const body = arts[i].querySelector(".rd-body");
      if (!calmMotion()) body.classList.add("fade");
      // what was drawn is the measure of what this box holds, so the page count follows the text
      const chars = drawn[i].end - drawn[i].start;
      if (chars > 0) perPage = Math.round(perPage * 0.7 + chars * 0.3);
    }
    localStorage.setItem(scaleKey(), String(perPage));
    // Whatever was drawn is what is on screen, so the poll compares against this spread and not an older one.
    drawnHighlights = highlightSig(highlights);
    showWhere();
    if (flashWant != null) {
      const want = flashWant;
      flashWant = null;
      // the boxes are only where the text lands after the frames that lay it out and show it
      requestAnimationFrame(() => requestAnimationFrame(() => !dead && flashAt(want)));
    }
    if (!opts.quiet) scheduleSave();
    // A page turn is one of the two things that count as reading; the first spread is just opening the book.
    if (opts.step) turnPage(activity);
  }

  /** The bar and the scrubber, after every move. */
  function showWhere() {
    const n = shownPage || pageNumber(offset);
    pgEl.textContent = pageLine(n);
    chapEl.textContent = chapterAt(offset);
    leftEl.textContent = timeLeft(offset);
    chapterEl.textContent = chapterAt(offset);
    scrub.value = String(Math.round(percent() * 1000));
  }

  /** A 2.5 s fade on the paragraph holding an offset, from `?at=` or a highlight jump. */
  function flashAt(want) {
    let last = null;
    for (const el of spreadEl.querySelectorAll("[data-start]")) {
      last = el;
      const s = Number(el.dataset.start);
      if (want >= s && want < s + (el.textContent ?? "").length + 1) break;
    }
    if (!last) return;
    last.classList.remove("flash");
    void last.offsetWidth;
    last.classList.add("flash");
    clearTimeout(flashTimer);
    flashTimer = setTimeout(() => last.classList.remove("flash"), 2600);
  }

  /** A big step back lands on a page edge, never on a paragraph inside a page: the walk has to run forward. */
  async function pageBefore(start) {
    if (start <= 0) return 0;
    const real = spreadEl.querySelector(".rd-page");
    const box = real?.getBoundingClientRect();
    if (!box || !(box.width > 60 && box.height > 60)) return Math.max(0, start - 1);
    const probe = pageArt();
    probe.classList.add("probe");
    probe.style.width = `${box.width}px`;
    probe.style.height = `${box.height}px`;
    rd.append(probe);
    const body = probe.querySelector(".rd-body");
    try {
      let at = Math.max(0, Math.min(start - 1, source.paragraphStartBefore(start) - BACK));
      for (let i = 0; i < 24; i++) {
        const got = await blocksAt(at);
        if (dead) return start;
        body.replaceChildren();
        const placed = layoutPage(body, got.blocks, renderBlock);
        const next = placed.end > at ? placed.end : at + 1;
        if (next >= start) return at;
        at = next;
      }
      return at;
    } finally {
      probe.remove();
    }
  }

  /* ---------- the page map ---------- */

  /** True when each page just drawn ended where the map says it does. */
  function mapFits(known, left, drawn) {
    const starts = known.starts;
    return drawn.every((d, i) => {
      if (d.start >= total()) return true;
      const want = left + i + 1 < starts.length ? starts[left + i + 1] : total();
      return want >= total() ? d.end >= total() : d.end === want;
    });
  }

  function stopPager() {
    pager?.cancel();
    pager = null;
    probe?.remove();
    probe = null;
    countingEl.hidden = true;
  }

  /** The map no longer matches what the type does, so it is counted again; twice is enough before trusting it. */
  function staleMap() {
    forgetMap(localStorage, mapKey);
    stopPager();
    map = null;
    if (++staleCount > 2) return;
    startPager(probeRect, mapKey);
  }

  /** Looks the map for this box up, or starts counting it; a new box, size or font is a new map. */
  function syncMap(art) {
    if (!total()) return;
    const body = art.querySelector(".rd-body");
    if (!(body.clientWidth > 60 && body.clientHeight > 60)) return;
    const key = layoutKey(id, getSize(), getFont(), body.clientWidth, body.clientHeight);
    if (key === mapKey) return;
    stopPager();
    mapKey = key;
    map = null;
    staleCount = 0;
    probeRect = art.getBoundingClientRect();
    const starts = readMap(localStorage, key, total());
    if (starts) map = Pager.ready(starts, total());
    else startPager(probeRect, key);
  }

  /** Lays the whole book out from its start in a hidden page the size of a real one. */
  function startPager(box, key) {
    if (dead || !box) return;
    const own = new TextSource((path) => call(path), bookPath(id));
    const el = pageArt();
    el.classList.add("probe");
    el.style.width = `${box.width}px`;
    el.style.height = `${box.height}px`;
    rd.append(el);
    probe = el;
    const body = el.querySelector(".rd-body");
    const length = total();
    const mine = new Pager({
      length,
      layout: async (from) => {
        body.replaceChildren();
        const placed = await fill(body, from, own);
        return placed.blocks.length ? placed.end : length;
      },
      onProgress: (p) => {
        if (pager !== mine) return;
        countingEl.hidden = false;
        countingEl.textContent = `Counting pages… ${Math.round(p.progress * 100)}%`;
      },
      onDone: (p) => {
        if (pager !== mine || key !== mapKey) return;
        writeMap(localStorage, key, p.starts, length);
        map = p;
        stopPager();
        backStack.length = 0;
        if (drawsActive) return;
        void goTo(offset, { quiet: true, step: 0 });
      },
    });
    pager = mine;
    void mine.start(document.fonts?.ready ?? null);
  }

  // Page breaks depend on where layout starts, so going back replays the starts the reader came through.
  const backStack = [];
  const next = () => {
    if (mapped()) {
      const to = alignLeft(map.pageOf(offset), spreadCount()) + spreadCount();
      if (to >= map.starts.length) return;
      return goTo(map.starts[to], { step: 1 });
    }
    if (total() && onScreen.length && onScreen[onScreen.length - 1].end >= total()) return;
    backStack.push(offset);
    return goTo(onScreen.length ? onScreen[onScreen.length - 1].end : offset + 1, { step: 1 });
  };
  const prev = async () => {
    if (mapped()) {
      const left = alignLeft(map.pageOf(offset), spreadCount());
      if (left <= 0) return;
      return goTo(map.starts[Math.max(0, left - spreadCount())], { step: -1 });
    }
    if (backStack.length) return goTo(backStack.pop(), { step: -1 });
    let at = offset;
    for (let i = 0; i < spreadCount() && at > 0; i++) at = await pageBefore(at);
    return goTo(at, { step: -1 });
  };

  /** Moves to the page holding `target` and pulses the words there. */
  const jump = async (target) => {
    backStack.length = 0;
    flashWant = target;
    await goTo(await paragraphStart(target), { raw: target });
  };

  /** A jump opens on the start of the paragraph it lands in, not in the middle of a word. */
  async function paragraphStart(target) {
    await source.ensure(target);
    const at = source.paragraphStartBefore(target + 1);
    return Number.isFinite(at) && at <= target ? at : target;
  }

  /* ---------- progress ---------- */

  function scheduleSave() {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(save, 800);
  }
  async function save() {
    if (dead || !onScreen.length) return;
    liveBusy = true; // the poll waits: a round that read before this write would compare against our own old row
    try {
      await call(bookPath(id, "/progress"), { method: "PUT", body: { offset } });
      await report(false);
    } catch {
      // the next save carries the position anyway
    } finally {
      liveBusy = false;
    }
  }
  function flushSave() {
    if (saveTimer) {
      clearTimeout(saveTimer);
      saveTimer = null;
      void save();
    }
  }

  /** The reading not yet reported, in one write; `leaving` skips the 30 s step because the book is closing. */
  async function report(leaving) {
    const add = pending(activity);
    if (!add.seconds && !add.pages) return;
    if (!leaving && !add.pages && Date.now() - activity.sentAt < STEP_MS) return;
    markSent(activity);
    await call("/activity", {
      method: "PUT",
      body: { device: getNode(), day: localDay(), seconds: add.seconds, pages: add.pages, book: id },
    }).catch(() => unsend(activity, add));
  }

  // A report that failed goes out with the next save, so a minute the reader spent is never dropped.
  function unsend(c, add) {
    c.sentSteps -= add.seconds / STEP_SECONDS;
    c.sentPages -= add.pages;
  }

  // A step every half minute while the reader is on the page; only the clock makes it count, never a rattle of scrolls.
  const beatTimer = setInterval(() => {
    if (dead || !beat(activity, Date.now(), document.visibilityState === "visible")) return;
    scheduleSave();
  }, STEP_MS);
  // Scrolling is the other thing that shows a reader is on the page, so it keeps the steps coming.
  const onScroll = () => touch(activity);

  /* ---------- highlights ---------- */

  /** What a set of marks looks like: the ids and the fields a reader can see change. */
  const highlightSig = (rows) =>
    rows
      .map((h) => [h._docID, h.updatedAt ?? h.createdAt ?? "", h.note ?? "", h.color ?? "", h.start, h.end].join("|"))
      .sort()
      .join("\n");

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

  async function loadHighlights() {
    try {
      const rows = await call(bookPath(id, "/highlights"));
      highlights = Array.isArray(rows) ? rows : [];
    } catch {
      highlights = [];
    }
  }

  /** Redraws the spread the reader is on, for a change in the marks it shows. */
  async function repaint() {
    await goTo(offset, { quiet: true, step: 0 });
    renderHighlightDrawer();
  }

  /** Redraws the blocks of the pages already on screen, so a mark made elsewhere appears without a page turn. */
  async function repaintInPlace() {
    const arts = [...spreadEl.querySelectorAll(".rd-page")];
    if (arts.length !== onScreen.length || !arts.length) return repaint();
    for (let i = 0; i < arts.length; i++) {
      const body = arts[i].querySelector(".rd-body");
      // The box is filled by appending, so the page it already holds is moved out first or the words would double.
      body.replaceChildren();
      const placed = await fill(body, onScreen[i].start);
      if (dead) return;
      // A page that now ends elsewhere means the box changed, so the whole spread is measured again.
      if (Math.abs(placed.end - onScreen[i].end) > 1) return repaint();
    }
  }

  /* ---------- live sync ---------- */

  function hideCast() {
    clearTimeout(castTimer);
    castBar.hidden = true;
    castBar.innerHTML = "";
  }

  /** Offers another device's position: only when it is elsewhere, not ours, and not already said. */
  function offerCast(prog) {
    const device = String(prog?.device ?? "");
    const updatedAt = String(prog?.updatedAt ?? "");
    // Our own write comes back carrying this node, and a row with no device is an older shared one.
    if (!prog || !device || device === getNode()) return;
    // The bar already named this position, and a poll every 5 s must not say it again.
    if (!updatedAt || updatedAt <= lastRemoteAt) return;
    // One page either way is the same place seen through another device's page size.
    if (!onScreen.length || Math.abs(Number(prog.offset) - offset) <= perPage) return hideCast();
    lastRemoteAt = updatedAt;
    castBar.innerHTML = `<span class="cast-txt">On ${esc(deviceName(device))} you're at page ${tilde()}${pageNumber(Number(prog.offset))}</span>
      <button type="button" class="cast-go" data-go="${Number(prog.offset) || 0}">Go there</button>
      <button type="button" class="cast-x" data-close aria-label="Dismiss">×</button>`;
    castBar.hidden = false;
    clearTimeout(castTimer);
    castTimer = setTimeout(hideCast, REMOTE_MS);
  }

  /** Reads the marks and the position again, repainting in place only when the marks really changed. */
  function poll() {
    if (dead || liveRun || liveBusy || saveTimer || document.visibilityState !== "visible") return;
    const at = offset;
    liveRun = (async () => {
      try {
        const [rows, prog] = await Promise.all([
          call(bookPath(id, "/highlights")).catch(() => null),
          call(bookPath(id, "/progress")).catch(() => null),
        ]);
        if (dead) return;
        if (Array.isArray(rows)) {
          const sig = highlightSig(rows);
          if (sig !== drawnHighlights) {
            highlights = rows;
            // A save or a turn in flight wins and the next round repaints, so a mark never lands on a spread being built.
            if (!liveBusy) {
              // The same spread and no animation: the reader's page must not turn under them for a mark made elsewhere.
              if (offset === at) await repaintInPlace();
              else await repaint();
              if (dead) return;
              drawnHighlights = sig;
            }
            renderHighlightDrawer();
          }
        }
        if (!dead) offerCast(prog);
      } finally {
        liveRun = null;
      }
    })();
  }

  function startLive() {
    if (dead || liveTimer || document.visibilityState !== "visible") return;
    liveTimer = setInterval(poll, LIVE_MS);
    // One look now, so a book opened or resumed shows another device's place without waiting for the first tick.
    poll();
  }

  function stopLive() {
    clearInterval(liveTimer);
    liveTimer = null;
  }

  /** A hidden tab polls nothing and its bar is gone; coming back looks at the book again at once. */
  function onVisible() {
    if (dead) return;
    if (document.visibilityState === "visible") return startLive();
    stopLive();
    hideCast();
  }

  async function addHighlight(start, end, text, color = "yellow", note = "") {
    try {
      const row = await call(bookPath(id, "/highlights"), { body: { start, end, text, note, color } });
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
    } catch {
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
    for (const d of drawers) d.remove();
    drawers.clear();
  }

  function openContents() {
    const list = document.createElement("div");
    const here = chapterAt(offset);
    if (!chapters.length) list.innerHTML = `<p class="small muted" style="padding:10px">This book has no chapter headings.</p>`;
    for (const c of chapters) {
      const b = document.createElement("button");
      b.type = "button";
      b.className = "item";
      b.innerHTML = `<span>${esc(c.title || "Untitled")}</span>`;
      if (c.title === here) b.setAttribute("aria-current", "true");
      b.addEventListener("click", () => {
        closeDrawers();
        void jump(Number(c.offset) || 0);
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

  const searchFailure = (e) =>
    /search needs ollama/i.test(calm(e)) ? "Search needs the embedding model. Start Ollama and restart the app." : calm(e);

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
        b.innerHTML = `<div class="find-where">${esc(r.chapter || "Opening")}</div>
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

  /* ---------- selection toolbar ---------- */

  const offsetIn = (node, at, paragraph) => {
    const r = document.createRange();
    r.setStart(paragraph, 0);
    try {
      r.setEnd(node, at);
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
    el.innerHTML =
      COLORS.map((c) => `<button type="button" class="dot c-${c}" data-color="${c}" aria-label="Highlight in ${c}"></button>`).join("") +
      `<span class="sep"></span><button type="button" data-note>Note</button><button type="button" data-similar>Find similar</button>`;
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
    const pop = popup(
      anchor,
      `
      <div class="qt" style="font:400 13.5px/1.5 var(--f-read);max-height:6.5em;overflow:auto">${esc(String(row.text || "").slice(0, 400))}</div>
      <div class="row">${COLORS.map((c) => `<button type="button" class="dot c-${c}" data-color="${c}" aria-label="Change to ${c}" ${row.color === c ? 'aria-pressed="true"' : ""}></button>`).join("")}</div>
      <label for="hl-note">Note</label>
      <textarea id="hl-note" placeholder="Why does this matter?">${esc(row.note ?? "")}</textarea>
      <div class="row"><button type="button" class="primary" data-save>Save note</button>
        <button type="button" class="danger" style="color:var(--gone)" data-del>Delete</button></div>`,
    );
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

  /** Stores the new type and measures the spread again at the same words, so the place is kept. */
  async function retype(keep) {
    // a poll's repaint would measure the spread being rebuilt, and a mark can land after it
    stopLive();
    try {
      // the type sets how much text a page holds, so the spread is measured again at the same place
      backStack.length = 0;
      await goTo(keep, { quiet: true });
      await save();
    } finally {
      startLive();
    }
  }

  function openSettings(anchor) {
    const pop = popup(
      anchor,
      `
      <label>Text size</label>
      <div class="size-row">${["s", "m", "l"].map((s) => `<button type="button" data-size="${s}" aria-pressed="${sizePref === s}" aria-label="${s === "s" ? "Small" : s === "m" ? "Medium" : "Large"} text">${s.toUpperCase()}</button>`).join("")}</div>
      <label>Font</label>
      <div class="font-row">${FONTS.map(([f, l]) => `<button type="button" data-font="${f}" aria-pressed="${fontPref === f}">${l}</button>`).join("")}</div>
      <label>Theme</label>
      <div class="theme-row">${[["light", "Light"], ["sepia", "Sepia"], ["dark", "Dark"]].map(([t, l]) => `<button type="button" data-theme="${t}" aria-pressed="${(getTheme() || "") === t}">${l}</button>`).join("")}</div>`,
    );
    pop.addEventListener("click", async (e) => {
      const s = e.target.closest("[data-size]");
      const f = e.target.closest("[data-font]");
      const t = e.target.closest("[data-theme]");
      if (s) {
        const want = s.dataset.size;
        if (want === sizePref) return closePopups();
        const keep = offset;
        closePopups();
        sizePref = want;
        setSizePref(sizePref);
        rd.dataset.size = sizePref;
        try {
          await retype(keep);
        } catch (err) {
          toastLine(calm(err));
        }
        return;
      }
      if (f) {
        const want = f.dataset.font;
        if (want === fontPref) return closePopups();
        const keep = offset;
        closePopups();
        fontPref = want;
        setFontPref(fontPref);
        rd.dataset.font = fontPref;
        try {
          await retype(keep);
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

  /* ---------- the keys overlay ---------- */

  // Written from the keyboard handler below, so the sheet cannot promise a key the reader does not answer.
  const KEY_LIST = [
    ["→ · PageDown · Space", "Next page"],
    ["← · PageUp", "Previous page"],
    ["Home", "Start of the book"],
    ["End", "End of the book"],
    ["Escape", "Close a panel or this list"],
    ["?", "This list"],
  ];

  let helpEl = null;

  /** The keys sheet; a press outside it or Escape puts it away, and the reader stays where it was. */
  function openHelp() {
    if (helpEl) return closeHelp();
    closePopups();
    // The sheet sits above a drawer and answers the keys, so a drawer under it would be open and out of reach.
    closeDrawers();
    const el = document.createElement("div");
    el.className = "keys-veil";
    el.innerHTML = `<div class="keys" role="dialog" aria-modal="true" aria-labelledby="keys-h">
      <div class="keys-head"><h3 id="keys-h">Reading keys</h3>
        <button type="button" class="ghost" data-close aria-label="Close">✕</button></div>
      <dl class="keys-list">${KEY_LIST.map(([k, what]) => `<div><dt>${esc(k)}</dt><dd>${esc(what)}</dd></div>`).join("")}</dl></div>`;
    document.body.append(el);
    helpEl = el;
    el.querySelector("[data-close]").addEventListener("click", () => closeHelp());
    // The veil is the part outside the sheet, so a press that lands on it is the click that closes.
    el.addEventListener("pointerdown", (e) => {
      if (!el.querySelector(".keys").contains(e.target)) closeHelp();
    });
    // The press is kept here so the document handler cannot reopen the sheet this closes.
    el.addEventListener("keydown", (e) => {
      // aria-modal is only true if the focus stays in the sheet, and the close button is the only thing to hold it.
      if (e.key === "Tab") {
        e.preventDefault();
        return el.querySelector("[data-close]").focus({ preventScroll: true });
      }
      if (e.key !== "Escape" && e.key !== "?") return;
      e.preventDefault();
      e.stopPropagation();
      closeHelp();
    });
    el.querySelector("[data-close]").focus({ preventScroll: true });
  }

  function closeHelp() {
    if (!helpEl) return;
    helpEl.remove();
    helpEl = null;
    showBar();
  }

  /* ---------- the top bar's auto-hide ---------- */

  function showBar() {
    bar.dataset.hidden = "false";
    clearTimeout(hideTimer);
    hideTimer = setTimeout(maybeHide, 3000);
  }
  function maybeHide() {
    if (drawers.size || popups.size || helpEl) return showBar();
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
    // The keys sheet is a dialog, so the two keys that put it away are the only ones it lets through.
    if (helpEl && k !== "Escape" && k !== "?") return;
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
      backStack.length = 0;
      void goTo(0);
    } else if (k === "End") {
      e.preventDefault();
      backStack.length = 0;
      if (mapped()) void goTo(total());
      else void pageBefore(total()).then((at) => goTo(at));
    } else if (k === "Escape") {
      closeHelp();
      closePopups();
      closeDrawers();
    } else if (k === "?") {
      e.preventDefault();
      openHelp();
    }
  };

  // Dragging names a place in the book; releasing goes there and snaps to the nearest page edge.
  const onScrubInput = () => {
    const at = Math.round((Number(scrub.value) / 1000) * total());
    const n = pageNumber(at);
    pgEl.textContent = pageLine(n);
    chapEl.textContent = chapterAt(at);
    leftEl.textContent = timeLeft(at);
  };
  const onScrubChange = () => ((backStack.length = 0), void goTo(Math.round((Number(scrub.value) / 1000) * total())));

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

  // A different box holds a different amount of text, so the spread is measured again from the same words.
  const relayout = () => {
    // A poll's repaint would measure the spread the reader is not turning, inside a box still settling.
    stopLive();
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(async () => {
      backStack.length = 0;
      try {
        await goTo(offset, { quiet: true });
      } finally {
        startLive();
      }
    }, 250);
  };
  // The reading face lands after first paint and lays out wider, so the pages are measured again when it does.
  const onFonts = () => {
    backStack.length = 0;
    if (pager && probeRect) {
      stopPager();
      startPager(probeRect, mapKey);
    }
    void goTo(offset, { quiet: true });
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
  window.addEventListener("resize", relayout);
  window.addEventListener("scroll", onScroll, { passive: true });
  stage.addEventListener("scroll", onScroll, { passive: true });
  document.fonts?.addEventListener?.("loadingdone", onFonts);
  document.addEventListener("visibilitychange", onVisible);
  host.querySelector("#btn-toc").addEventListener("click", () => (drawers.size ? closeDrawers() : openContents()));
  host.querySelector("#btn-hl").addEventListener("click", () => {
    if (drawers.size) return closeDrawers();
    const d = drawer("right", "Highlights", highlightNode());
    d.dataset.kind = "hl";
  });
  host.querySelector("#btn-aa").addEventListener("click", (e) => openSettings(e.currentTarget));
  host.querySelector("#btn-find").addEventListener("click", () => (drawers.size ? closeDrawers() : openFind()));
  host.querySelector("#btn-help").addEventListener("click", () => openHelp());

  /* ---------- open ---------- */

  showBar();
  syncTheme();
  try {
    // The contents and the title come with any page range, so one read of the opening lists them all.
    const meta = await call(bookPath(id, "/pages?from=0&count=1&size=8000")).catch(() => null);
    if (meta?.title) titleEl.textContent = meta.title;
    // The title is the way back to the book's own page, where its contents, notes and shelves live.
    titleEl.href = `#/book/${encodeURIComponent(id)}`;
    chapters = Array.isArray(meta?.chapters) ? meta.chapters : [];
    if (Number.isFinite(Number(meta?.length))) metaLength = Number(meta.length);
    const progress = await call(bookPath(id, "/progress")).catch(() => null);
    const start = flashWant != null ? await paragraphStart(flashWant) : Number(progress?.offset) || 0;
    await loadHighlights();
    if (dead) return;
    await goTo(start, { quiet: true, raw: flashWant });
    if (!total()) throw new Error("This book has no pages yet.");
    await save();
    startLive();
  } catch (e) {
    fail(e);
  }

  return () => {
    flushSave();
    // Leaving the reader is the last chance to report the minutes it counted; nothing waits for the answer.
    void report(true);
    clearInterval(beatTimer);
    dead = true;
    stopPager();
    clearTimeout(hideTimer);
    clearTimeout(resizeTimer);
    clearTimeout(saveTimer);
    clearTimeout(flashTimer);
    stopLive();
    hideCast();
    castBar.remove();
    stage.removeEventListener("click", onStageClick);
    spreadEl.removeEventListener("click", onMarkClick);
    document.removeEventListener("click", onUp);
    document.removeEventListener("mousemove", onMove);
    document.removeEventListener("keydown", onKey);
    stage.removeEventListener("touchstart", onTouchStart);
    stage.removeEventListener("touchend", onTouchEnd);
    window.removeEventListener("resize", relayout);
    window.removeEventListener("scroll", onScroll);
    stage.removeEventListener("scroll", onScroll);
    document.fonts?.removeEventListener?.("loadingdone", onFonts);
    document.removeEventListener("visibilitychange", onVisible);
    closePopups();
    closeDrawers();
    closeHelp();
    document.body.classList.remove("reading");
    syncTheme();
  };
}
