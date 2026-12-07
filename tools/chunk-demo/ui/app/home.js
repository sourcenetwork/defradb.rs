// The home page: search field, continue-reading row, and the shelf of generated covers.
import { esc, fmt, toast } from "../js/core.js";
import { call, calm, getState, getNode, minutesFor, setNode, deviceName, timeLabel, app } from "./store.js";
import { cover } from "./covers.js";
import { recentOrder } from "./order.js";
import { addDialog, initUpload, openAddDialog } from "./upload.js";
import { confirmDelete } from "./confirm.js";
import { activityLine, localDay, minutesLabel, weekBars } from "./activity.js";
import { wireShare } from "./share.js";

const logo = `<svg class="mark" viewBox="0 0 34 34" aria-hidden="true">
  <rect x="2" y="4" width="9" height="26" rx="2" fill="var(--accent)"/>
  <rect x="13" y="8" width="8" height="22" rx="2" fill="var(--new)"/>
  <rect x="23" y="4" width="4" height="7" rx="1" fill="var(--keep)"/>
  <rect x="23" y="13" width="4" height="7" rx="1" fill="var(--keep)" opacity=".7"/>
  <rect x="23" y="22" width="4" height="8" rx="1" fill="var(--keep)" opacity=".45"/></svg>`;

const POLL_MS = 4000;
const SORT_KEY = "folio-sort";
const SHELF_KEY = "folio-shelf";
const SORTS = ["recent", "title", "author", "progress"];
/** The two shelves every reader has, so the tab row never starts empty. */
const BUILT_IN = ["To read", "Favorites"];

const readSort = () => {
  try {
    const s = localStorage.getItem(SORT_KEY);
    return SORTS.includes(s) ? s : "recent";
  } catch {
    return "recent";
  }
};

const keepSort = (s) => {
  try {
    localStorage.setItem(SORT_KEY, s);
  } catch {}
};

/** The chosen shelf outlives a reload, since which shelf a reader browses is a habit, not navigation. */
const readShelf = () => {
  try {
    return localStorage.getItem(SHELF_KEY) ?? "";
  } catch {
    return "";
  }
};

const keepShelf = (s) => {
  try {
    if (s) localStorage.setItem(SHELF_KEY, s);
    else localStorage.removeItem(SHELF_KEY);
  } catch {}
};

/** One label for the shelf's status line; 99% is how the reader rounds a finished book. */
const progressLabel = (percent) =>
  percent >= 99 ? `<span class="done">Finished</span>` : percent > 0 ? `${Math.round(percent)}% read` : "Not started";

/** How much reading a book has left, from an offset the card already knows; a finished book says nothing. */
const leftLabel = (b) =>
  b.length > 0 && (b.percent ?? 0) < 99 ? `${timeLabel(minutesFor(b.length - (b.offset ?? 0)))} left` : "";

function ago(at) {
  const t = new Date(at ?? 0).getTime();
  if (!t) return "";
  const mins = Math.round((Date.now() - t) / 60000);
  if (mins < 2) return "just now";
  if (mins < 60) return `${mins} min ago`;
  const hrs = Math.round(mins / 60);
  if (hrs < 24) return `${hrs} h ago`;
  const days = Math.round(hrs / 24);
  return days === 1 ? "yesterday" : `${days} days ago`;
}

export async function renderHome(host) {
  host.innerHTML = `
  <div class="wrap">
    <header class="home-head">
      <a class="brand" href="#/" aria-label="Folio, home">${logo}
        <span><h1 class="brand-name">Folio</h1><div class="brand-tag" id="node-tag">your reading library</div></span>
      </a>
      <div class="head-actions">
        <button class="primary" id="add-books" type="button">Add books</button>
        <a class="pill" href="#/devices">Devices</a>
        <a class="pill" href="#/highlights">Highlights</a>
        <span class="node-pick"><label class="sr" for="node-sel">Node</label><select id="node-sel" aria-label="Node"></select></span>
        <a class="pill" href="/explorer.html">Under the hood</a>
      </div>
    </header>

    <section class="read-strip" id="read-strip" aria-label="Your reading" hidden>
      <h2 class="strip-title">Your reading</h2>
      <div class="strip-nums">
        <div class="stat"><b id="stat-started">0</b><span>books started</span></div>
        <div class="stat"><b id="stat-finished">0</b><span>books finished</span></div>
        <div class="stat"><b id="stat-pages">0</b><span>pages read</span></div>
      </div>
    </section>

    <section class="act-strip" id="act-strip" aria-label="Reading activity" hidden>
      <h2 class="strip-title">Reading time</h2>
      <p class="act-line" id="act-line"></p>
      <div class="act-bars" id="act-bars" aria-hidden="true"></div>
    </section>

    <section class="band" id="phone-panel" hidden></section>

    <section class="hero">
      <form class="askbar" id="askform">
        <label class="sr" for="ask">Ask your library</label>
        <input id="ask" name="q" type="search" placeholder="Ask your library anything…" autocomplete="off" enterkeyhint="search">
        <button class="primary" type="submit">Ask</button>
      </form>
    </section>

    <section class="band" id="cont-band" hidden>
      <div class="band-head"><h2>Continue reading</h2><a class="link" href="#/highlights">Your highlights →</a></div>
      <div class="cont-row" id="cont-row"></div>
    </section>

    <section class="band">
      <div class="band-head"><h2>Your shelf</h2><span class="small muted" id="shelf-count"></span></div>
      <div class="tabs shelves" id="shelf-tabs" role="tablist" aria-label="Shelves" hidden></div>
      <div class="shelf-share" id="shelf-share" hidden></div>
      <div class="shelf-confirm" id="shelf-confirm" hidden></div>
      <div class="shelf-tools" id="shelf-tools" hidden>
        <label class="sr" for="shelf-filter">Filter by title or author</label>
        <input id="shelf-filter" type="search" placeholder="Filter by title or author" autocomplete="off">
        <label class="sort-pick"><span class="sr">Sort the shelf</span>
          <select id="shelf-sort" aria-label="Sort the shelf">
            <option value="recent">Recent</option>
            <option value="title">Title</option>
            <option value="author">Author</option>
            <option value="progress">Progress</option>
          </select></label>
      </div>
      <div class="shelf" id="shelf"></div>
      <div id="shelf-empty"></div>
    </section>
  </div>`;

  const shelf = host.querySelector("#shelf");
  const empty = host.querySelector("#shelf-empty");
  const band = host.querySelector("#cont-band");
  const row = host.querySelector("#cont-row");
  const count = host.querySelector("#shelf-count");
  const tag = host.querySelector("#node-tag");
  const select = host.querySelector("#node-sel");
  const tools = host.querySelector("#shelf-tools");
  const tabs = host.querySelector("#shelf-tabs");
  const confirmBox = host.querySelector("#shelf-confirm");
  const sharing = host.querySelector("#shelf-share");
  const filter = host.querySelector("#shelf-filter");
  const sortSel = host.querySelector("#shelf-sort");
  const strip = host.querySelector("#read-strip");
  const actStrip = host.querySelector("#act-strip");
  const actLine = host.querySelector("#act-line");
  const actBars = host.querySelector("#act-bars");

  let timer = null;
  let stopped = false;
  let dialog = null;
  let books = [];
  let failure = null;
  let term = "";
  let sortKey = readSort();
  let shelves = [];
  let activeShelf = readShelf();
  let makingShelf = false;
  let shelfName = "";
  let confirmingShelf = false;
  let devices = [];
  let sendTo = "";
  let sendingShare = "";

  /* header + node choice */
  const paintDevice = () => {
    // db0 is where the library lives, so a name only matters when reading on a copy.
    tag.textContent = getNode() === "db0" ? "your reading library" : `reading on ${deviceName(getNode())}`;
  };

  select.addEventListener("change", () => {
    setNode(select.value);
    paintDevice();
    void refresh();
  });

  host.querySelector("#askform").addEventListener("submit", (e) => {
    e.preventDefault();
    const q = host.querySelector("#ask").value.trim();
    if (!q) return host.querySelector("#ask").focus();
    location.hash = `#/ask?q=${encodeURIComponent(q)}`;
  });

  sortSel.value = sortKey;
  sortSel.addEventListener("change", () => {
    sortKey = SORTS.includes(sortSel.value) ? sortSel.value : "recent";
    keepSort(sortKey);
    paintShelf();
  });

  filter.addEventListener("input", () => {
    term = filter.value.trim();
    paintShelf();
  });

  filter.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || !filter.value) return;
    clearFilter();
  });

  function clearFilter() {
    filter.value = "";
    term = "";
    paintShelf();
    filter.focus();
  }

  function setActiveShelf(name) {
    activeShelf = shelves.some((s) => s.name === name) ? name : "";
    keepShelf(activeShelf);
  }

  tabs.addEventListener("click", (e) => {
    const del = e.target.closest("[data-del-shelf]");
    if (del) return askDeleteShelf(del.dataset.delShelf);
    if (e.target.closest("[data-new-shelf]")) {
      makingShelf = true;
      shelfName = "";
      paintShelf();
      return tabs.querySelector("#shelf-name")?.focus();
    }
    if (e.target.closest("[data-cancel-shelf]")) {
      makingShelf = false;
      shelfName = "";
      return paintShelf();
    }
    const tab = e.target.closest("[data-shelf]");
    if (!tab) return;
    setActiveShelf(tab.dataset.shelf);
    paintShelf();
  });

  // The name lives in a variable, so a repaint while the reader is typing does not swallow it.
  tabs.addEventListener("input", (e) => {
    if (e.target.id === "shelf-name") shelfName = e.target.value;
  });

  // The inline field shares the tab row, so Enter and Escape work the way a reader expects from a tab.
  tabs.addEventListener("keydown", (e) => {
    if (e.target.id !== "shelf-name") return;
    if (e.key === "Escape") {
      makingShelf = false;
      shelfName = "";
      return paintShelf();
    }
    if (e.key !== "Enter") return;
    e.preventDefault();
    void makeShelf(e.target.value);
  });

  async function makeShelf(raw) {
    const name = raw.trim().replace(/\s+/g, " ");
    if (!name) return toast("Give the shelf a name");
    try {
      await call("/shelves", { body: { name } });
    } catch (err) {
      return toast(calm(err));
    }
    makingShelf = false;
    shelfName = "";
    activeShelf = name;
    keepShelf(name);
    toast(`“${name}” is ready`);
    void refresh();
  }

  /** An in-page confirm rather than a dialog, so the shelf stays visible while the reader decides. */
  function askDeleteShelf(name) {
    confirmingShelf = name;
    paintConfirm();
    confirmBox.querySelector("[data-yes-shelf]")?.focus();
  }

  confirmBox.addEventListener("click", async (e) => {
    if (e.target.closest("[data-no-shelf]")) {
      confirmingShelf = false;
      return paintConfirm();
    }
    if (!e.target.closest("[data-yes-shelf]")) return;
    const name = confirmingShelf;
    confirmingShelf = false;
    try {
      await call(`/shelves/${encodeURIComponent(name)}`, { method: "DELETE" });
      if (activeShelf === name) setActiveShelf("");
      toast(`“${name}” is gone. The books stay.`);
      void refresh();
    } catch (err) {
      paintConfirm();
      toast(calm(err));
    }
  });

  let confirmShown = null;

  function paintConfirm() {
    confirmBox.hidden = !confirmingShelf;
    // The poll repaints, and rewriting the box would drop the button the reader had focused.
    if (confirmShown === confirmingShelf) return;
    confirmShown = confirmingShelf;
    if (!confirmingShelf) {
      confirmBox.innerHTML = "";
      return;
    }
    confirmBox.innerHTML = `<span>Delete the shelf “${esc(confirmingShelf)}”? The books stay in the library.</span>
      <button type="button" class="ghost" data-no-shelf>Keep it</button>
      <button type="button" class="primary" data-yes-shelf>Delete shelf</button>`;
  }

  let tabsShown = "";

  let sharingShown = "";

  /**
   * A shelf can be sent to one device on its own, which is the point of the filtered replicator: the
   * device holds that shelf and nothing else. The row says so, and only appears on a real shelf.
   */
  function paintShare() {
    const targets = devices.filter((d) => d.filtered && !d.exited);
    const shelfBooks = (shelves.find((s) => s.name === activeShelf)?.books ?? []).length;
    sharing.hidden = !activeShelf || shelfBooks === 0;
    if (sharing.hidden) {
      if (sharingShown) sharing.innerHTML = "";
      sharingShown = "";
      return;
    }
    if (!sendTo || !targets.some((d) => d.name === sendTo)) sendTo = targets[0]?.name ?? "";
    const html = targets.length
      ? `<span class="share-label">Send “${esc(activeShelf)}” to</span>
        <select id="share-to" aria-label="The device this shelf goes to">
          ${targets.map((d) => `<option value="${esc(d.name)}"${d.name === sendTo ? " selected" : ""}>${esc(deviceName(d.name))} (${esc(d.name)})</option>`).join("")}
        </select>
        <button class="pill" type="button" id="share-go"${sendingShare ? " disabled" : ""}>${sendingShare ? "Sending…" : "Send this shelf"}</button>
        <span class="small muted">${shelfBooks} ${shelfBooks === 1 ? "book" : "books"} and the passages, highlights and reading in them</span>`
      // A device that already holds the whole library has no shelf boundary left to show.
      : `<span class="small muted">Add a device on <a class="link" href="#/devices">Your devices</a> to send a shelf to it on its own.</span>`;
    if (html === sharingShown) return;
    sharingShown = html;
    sharing.innerHTML = html;
  }

  async function sendShelf() {
    const name = activeShelf;
    const device = sendTo;
    if (!name || !device || sendingShare) return;
    sendingShare = name;
    paintShare();
    try {
      const sent = await call(`/shelves/${encodeURIComponent(name)}/sync`, { method: "POST", body: { device } });
      const held = Number(sent?.books ?? 0);
      const left = Array.isArray(sent?.unshareable) ? sent.unshareable.length : 0;
      const gone = Number(sent?.removed ?? 0);
      const books = `${held} ${held === 1 ? "book" : "books"}`;
      const dropped = gone ? ` ${gone} ${gone === 1 ? "book that left the shelf was" : "books that left the shelf were"} deleted from it.` : "";
      toast(
        left
          ? `“${name}” is going to ${deviceName(device)}: ${books}. ${left} ${left === 1 ? "book was" : "books were"} added before this demo tracked shelves and cannot be sent.${dropped}`
          : `“${name}” is going to ${deviceName(device)}: ${books} and their passages.${dropped}`,
      );
      location.hash = "#/devices";
    } catch (err) {
      toast(calm(err));
    } finally {
      sendingShare = "";
      paintShare();
    }
  }

  sharing.addEventListener("change", (e) => {
    if (e.target.id !== "share-to") return;
    sendTo = e.target.value;
  });
  sharing.addEventListener("click", (e) => {
    if (e.target.closest("#share-go")) void sendShelf();
  });

  function paintTabs() {
    tabs.hidden = false;
    const on = (name) => (name === activeShelf ? ` aria-selected="true"` : ` aria-selected="false"`);
    const all = `<button type="button" role="tab" data-shelf=""${on("")}>All <span class="tab-n">${books.length}</span></button>`;
    const rest = shelves
      .map((s) => `<button type="button" role="tab" data-shelf="${esc(s.name)}"${on(s.name)}>${esc(s.name)} <span class="tab-n">${(s.books ?? []).length}</span></button>`)
      // Only a custom shelf can be deleted, since the two built-ins are part of the app.
      .join("") +
      (makingShelf
        ? `<span class="tab-new"><label class="sr" for="shelf-name">New shelf name</label>
            <input id="shelf-name" type="text" placeholder="Shelf name" autocomplete="off" maxlength="40" value="${esc(shelfName)}">
            <button type="button" class="link" data-cancel-shelf>Cancel</button></span>`
        : `<button type="button" class="tab-add" data-new-shelf aria-label="New shelf">+ New shelf</button>`);
    const del = activeShelf && !BUILT_IN.includes(activeShelf)
      ? `<button type="button" class="tab-del" data-del-shelf="${esc(activeShelf)}">Delete shelf</button>`
      : "";
    // The poll repaints every few seconds, so the row is only rebuilt when it differs or a half-typed name is lost.
    const html = all + rest + del;
    if (html === tabsShown) return;
    tabsShown = html;
    tabs.innerHTML = html;
  }

  const onKey = (e) => {
    if (e.key !== "/" || e.metaKey || e.ctrlKey || e.altKey) return;
    const t = e.target;
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(t?.tagName ?? "") || t?.isContentEditable) return;
    e.preventDefault();
    host.querySelector("#ask").focus();
  };
  document.addEventListener("keydown", onKey);

  host.querySelector("#add-books").addEventListener("click", () => {
    dialog ??= mountDialog();
    openAddDialog();
  });

  empty.addEventListener("click", (e) => {
    if (e.target.closest("#clear-filter")) return clearFilter();
    if (e.target.closest("#show-all")) {
      setActiveShelf("");
      return paintShelf();
    }
    if (!e.target.closest("#empty-add, #empty-classics, .drop")) return;
    dialog ??= mountDialog();
    openAddDialog(e.target.closest("#empty-classics") ? "gut" : "files");
  });

  function mountDialog() {
    const d = addDialog();
    initUpload({ onChange: () => void refresh() });
    return d;
  }

  try {
    const state = await getState();
    const nodes = state?.nodes ?? [];
    devices = nodes;
    if (!nodes.some((n) => n.name === getNode())) setNode(nodes[0]?.name ?? "db0");
    select.innerHTML = nodes
      .map((n) => `<option value="${esc(n.name)}"${n.name === getNode() ? " selected" : ""}>${esc(deviceName(n.name))} (${esc(n.name)})</option>`)
      .join("") || `<option value="db0">${esc(deviceName("db0"))} (db0)</option>`;
    paintDevice();
  } catch (e) {
    tag.textContent = "the server is not answering";
    select.innerHTML = `<option value="db0">${esc(deviceName("db0"))} (db0)</option>`;
    shelf.innerHTML = `<div class="err">${esc(calm(e))}</div>`;
  }
  if (stopped) return () => {};
  // The panel asks the server how a phone reaches it, so it says nothing on a loopback-only run.
  wireShare(host);

  /* the shelf and the reading row */
  async function refresh() {
    clearTimeout(timer);
    const [got, reading, shelved, activity, state] = await Promise.allSettled([
      call("/books"),
      call("/reading"),
      call("/shelves"),
      call(`/activity?days=30&today=${localDay()}`),
      // A device added or stopped on the other page changes which shelf has somewhere to go.
      getState(true),
    ]);
    if (stopped) return;
    if (state.status === "fulfilled") devices = Array.isArray(state.value?.nodes) ? state.value.nodes : [];
    books = got.status === "fulfilled" && Array.isArray(got.value) ? got.value : [];
    failure = got.status === "rejected" ? got.reason : null;
    shelves = shelved.status === "fulfilled" && Array.isArray(shelved.value) ? shelved.value : [];
    // A tab for a shelf another device deleted would filter to nothing for good, so it falls back to All.
    if (shelved.status === "fulfilled" && activeShelf && !shelves.some((s) => s.name === activeShelf)) setActiveShelf("");
    const recent = reading.status === "fulfilled" && Array.isArray(reading.value) ? reading.value : [];
    paintShelf();
    paintReading(recent);
    paintStats(recent);
    paintActivity(activity.status === "fulfilled" ? activity.value : null);
    if (books.some((b) => (b.unembedded ?? 0) > 0)) timer = setTimeout(refresh, POLL_MS);
  }

  function paintStats(list) {
    // A reading row is written the first time a book is opened, so a row is a book started.
    strip.hidden = list.length === 0;
    if (!list.length) return;
    host.querySelector("#stat-started").textContent = fmt(list.length);
    host.querySelector("#stat-finished").textContent = fmt(list.filter((r) => (r.percent ?? 0) >= 99).length);
    // Ten lines of 180 characters is a page, and each row rounds on its own so one long book cannot round away another.
    const pages = list.reduce((sum, r) => sum + Math.round((r.offset ?? 0) / 1800), 0);
    host.querySelector("#stat-pages").textContent = fmt(pages);
  }

  function paintActivity(summary) {
    // A library with no reading time yet says nothing, since an empty strip is not news.
    actStrip.hidden = !(summary?.seconds > 0);
    if (actStrip.hidden) return;
    actLine.textContent = activityLine(summary, timeLabel);
    const bars = weekBars(summary?.days, summary?.today, 7);
    actBars.innerHTML = bars
      .map((b) => `<div class="act-bar${b.today ? " is-today" : ""}" title="${esc(b.day)}: ${esc(minutesLabel(b.seconds, timeLabel))}"><i style="height:${b.height}%"></i></div>`)
      .join("");
  }

  function paintReading(list) {
    const top = list.slice(0, 6);
    band.hidden = top.length === 0;
    row.innerHTML = "";
    for (const b of top) {
      const card = document.createElement("a");
      card.className = "cont-card";
      card.href = `#/read/${encodeURIComponent(b.docID)}`;
      card.setAttribute("aria-label", `Continue reading ${b.title}, ${Math.round(b.percent ?? 0)} percent read`);
      const c = cover({ ...b, hasCover: books.find((x) => x.docID === b.docID)?.hasCover }, "sm");
      const meta = document.createElement("div");
      meta.className = "cont-meta";
      // The card already knows the book's length and the reader's place, so the time left needs no request.
      const left = leftLabel(b);
      meta.innerHTML = `<div class="cont-title">${esc(b.title || "Untitled")}</div>
        <div class="cont-sub">${Math.round(b.percent ?? 0)}%${left ? ` · ${left}` : ""}${ago(b.updatedAt) ? ` · ${esc(ago(b.updatedAt))}` : ""}${b.device && b.device !== getNode() ? ` · on ${esc(deviceName(b.device))}` : ""}</div>
        <div class="bar"><i style="width:${Math.max(2, Math.min(100, Math.round(b.percent ?? 0)))}%"></i></div>`;
      card.append(c, meta);
      row.append(card);
    }
  }

  function matches(b) {
    if (!term) return true;
    const t = term.toLowerCase();
    return String(b.title ?? "").toLowerCase().includes(t) || String(b.author ?? "").toLowerCase().includes(t);
  }

  /** A book is on the chosen shelf when the shelf lists it; All is every book. */
  function onShelf(b) {
    if (!activeShelf) return true;
    const held = shelves.find((s) => s.name === activeShelf);
    // A shelf the list does not know yet (a failed read, a deleted shelf) hides nothing.
    return held ? (held.books ?? []).includes(b.docID) : true;
  }

  const shelfOf = (bookID) => shelves.filter((s) => s.books?.includes(bookID)).map((s) => s.name);

  function sorted(list) {
    const by = (a, b) => String(a ?? "").localeCompare(String(b ?? ""), undefined, { sensitivity: "base" });
    const out = [...list];
    if (sortKey === "title") out.sort((a, b) => by(a.title, b.title));
    else if (sortKey === "author") out.sort((a, b) => by(a.author, b.author) || by(a.title, b.title));
    else if (sortKey === "progress") out.sort((a, b) => (b.percent ?? 0) - (a.percent ?? 0) || by(a.title, b.title));
    else out.sort(recentOrder);
    return out;
  }

  function paintShelf() {
    shelf.innerHTML = "";
    paintTabs();
    paintShare();
    paintConfirm();
    tools.hidden = books.length === 0;
    if (!books.length) {
      count.textContent = "";
      empty.innerHTML = emptyState(failure ? calm(failure) : null);
      shelf.hidden = true;
      return;
    }
    const shown = sorted(books.filter((b) => matches(b) && onShelf(b)));
    const scope = activeShelf ? ` in “${activeShelf}”` : "";
    count.textContent = term
      ? `${shown.length} of ${books.length} ${books.length === 1 ? "book" : "books"}${scope}`
      : `${shown.length} ${shown.length === 1 ? "book" : "books"}${scope}`;
    if (!shown.length) {
      // A shelf with nothing on it is not a failed search, so it says so and offers the whole library instead.
      empty.innerHTML = term
        ? `<div class="empty filter-empty">
        <h2>No books match “${esc(term)}”${activeShelf ? ` in “${esc(activeShelf)}”` : ""}.</h2>
        <p class="note">Try a shorter word, or clear the filter to see the whole shelf.</p>
        <button class="link" type="button" id="clear-filter">Clear the filter</button>
      </div>`
        : `<div class="empty filter-empty">
        <h2>“${esc(activeShelf)}” is empty.</h2>
        <p class="note">Use the ⋯ button on any book to put it here.</p>
        <button class="link" type="button" id="show-all">Show every book</button>
      </div>`;
      shelf.hidden = true;
      return;
    }
    empty.innerHTML = "";
    shelf.hidden = false;
    for (const b of shown) shelf.append(bookCard(b));
  }

  function bookCard(b) {
    const wrap = document.createElement("article");
    wrap.className = "book";

    const open = document.createElement("a");
    open.className = "book-open";
    open.href = `#/read/${encodeURIComponent(b.docID)}`;
    open.setAttribute("aria-label", `Read ${b.title || "Untitled"}`);
    open.append(cover(b, "md"));

    // The cover opens the reader; the title is its own link, since a link cannot sit inside the cover's.
    const meta = document.createElement("div");
    meta.className = "book-meta";
    meta.innerHTML = `<a class="book-title" href="#/book/${encodeURIComponent(b.docID)}">${esc(b.title || "Untitled")}</a>
      <div class="book-author">${esc(b.author || "")}</div>
      <div class="book-status">${statusOf(b)}</div>
      ${shelfOf(b.docID).length ? `<div class="book-shelves">${shelfOf(b.docID).map((n) => `<span class="chip">${esc(n)}</span>`).join("")}</div>` : ""}`;

    const menuBtn = document.createElement("button");
    menuBtn.type = "button";
    menuBtn.className = "book-menu";
    menuBtn.textContent = "⋯";
    menuBtn.setAttribute("aria-label", `More actions for ${b.title || "Untitled"}`);
    menuBtn.setAttribute("aria-haspopup", "menu");
    menuBtn.setAttribute("aria-expanded", "false");
    menuBtn.addEventListener("click", async (e) => {
      e.stopPropagation();
      openMenu(menuBtn, wrap, [
        { label: "Read", href: `#/read/${encodeURIComponent(b.docID)}` },
        { label: "About this book", href: `#/book/${encodeURIComponent(b.docID)}` },
        { label: "On a shelf", heading: true },
        // A checkbox per shelf toggles the membership at once, so one gesture is one write.
        ...shelves.map((s) => ({
          label: s.name,
          kind: "check",
          checked: (s.books ?? []).includes(b.docID),
          act: () => toggleShelf(s.name, b.docID, (s.books ?? []).includes(b.docID)),
        })),
        { label: "New shelf…", act: async () => {
          makingShelf = true;
          shelfName = "";
          paintShelf();
          tabs.querySelector("#shelf-name")?.focus();
        } },
        { label: "Delete book", danger: true, act: async () => {
          if (!(await confirmDelete(b.title || "this book"))) return;
          try {
            await call(`/books/${encodeURIComponent(b.docID)}`, { method: "DELETE" });
            toast("Deleted");
            void refresh();
          } catch (err) {
            toast(calm(err));
          }
        } },
        { label: "Open in explorer", href: "/explorer.html" },
      ]);
    });

    wrap.append(open, meta, menuBtn);
    return wrap;
  }

  /** One shelf's membership, written as its own small document so it never races another book's. */
  async function toggleShelf(name, bookID, on) {
    const path = `/shelves/${encodeURIComponent(name)}/books/${encodeURIComponent(bookID)}`;
    try {
      // An add is idempotent and a remove clears every duplicate row, so a double click is harmless.
      await call(path, { method: on ? "DELETE" : "PUT" });
      toast(on ? `Off “${name}”` : `On “${name}”`);
      void refresh();
    } catch (err) {
      toast(calm(err));
    }
  }

  function statusOf(b) {
    const bits = [];
    if ((b.unembedded ?? 0) > 0) bits.push(`<span class="idx">Indexing passages… ${fmt(b.unembedded)} left</span>`);
    bits.push(progressLabel(b.percent ?? 0));
    return bits.join(" · ");
  }

  void refresh();
  return () => {
    stopped = true;
    clearTimeout(timer);
    document.removeEventListener("keydown", onKey);
  };
}

function emptyState(note) {
  return `<div class="empty">
    <h2>Your shelf is waiting</h2>
    <p class="note">${note ? esc(note) : "Drop a few books here, or start with something classic."}</p>
    <div class="drop" id="empty-drop" role="button" tabindex="0"><div class="big">Drop books to add them</div>
      <div class="small">TXT, Markdown, HTML or EPUB</div></div>
    <div style="display:flex;gap:10px;flex-wrap:wrap;justify-content:center">
      <button class="primary" type="button" id="empty-add">Add books</button>
      <button class="ghost" type="button" id="empty-classics">Browse classics</button>
    </div>
  </div>`;
}

/* ---------- the ⋯ menu, one at a time ---------- */

let liveMenu = null;
document.addEventListener("click", () => closeMenu());
document.addEventListener("keydown", (e) => {
  if (e.key === "Escape") closeMenu();
});

function closeMenu() {
  if (!liveMenu) return;
  liveMenu.menu.remove();
  liveMenu.button.setAttribute("aria-expanded", "false");
  liveMenu = null;
}

function openMenu(button, host, items) {
  if (liveMenu?.button === button) return closeMenu();
  closeMenu();
  const menu = document.createElement("div");
  menu.className = "menu";
  menu.setAttribute("role", "menu");
  menu.addEventListener("click", (e) => e.stopPropagation());
  for (const it of items) {
    if (it.heading) {
      const h = document.createElement("div");
      h.className = "menu-head";
      h.textContent = it.label;
      menu.append(h);
      continue;
    }
    const el = document.createElement(it.href ? "a" : "button");
    el.setAttribute("role", "menuitem");
    if (it.kind === "check") {
      // A checkbox spells the current membership, and the row itself is the toggle.
      el.setAttribute("role", "menuitemcheckbox");
      el.setAttribute("aria-checked", it.checked ? "true" : "false");
      el.innerHTML = `<span class="tick" aria-hidden="true">${it.checked ? "✓" : ""}</span><span>${esc(it.label)}</span>`;
    } else el.textContent = it.label;
    if (it.href) el.href = it.href;
    else el.type = "button";
    if (it.danger) el.className = "danger";
    if (it.act)
      el.addEventListener("click", () => {
        closeMenu();
        void it.act();
      });
    else el.addEventListener("click", () => closeMenu());
    menu.append(el);
  }
  host.append(menu);
  button.setAttribute("aria-expanded", "true");
  liveMenu = { menu, button };
  menu.querySelector("a,button")?.focus();
}
