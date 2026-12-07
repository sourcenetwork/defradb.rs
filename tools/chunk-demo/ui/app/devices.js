// The devices page: what each DefraDB node holds, patched in place so a sync can be watched.
import { esc, fmt, toast } from "../js/core.js";
import { app, calm, deviceName, getNode, getState, setNode, timeLabel } from "./store.js";
import { localDay, minutesLabel } from "./activity.js";

const POLL_MS = 2000;
const MAX_DEVICES = 4;
const CALM = "Each device runs its own DefraDB node, and the library replicates between them.";

export async function renderDevices(host) {
  host.innerHTML = `
  <div class="wrap">
    <header class="home-head">
      <a class="brand" href="#/" aria-label="Folio, home">
        <span><h1 class="brand-name">Folio</h1><div class="brand-tag">your devices</div></span>
      </a>
      <div class="head-actions">
        <button class="primary" id="add-dev" type="button">Add a device</button>
        <button class="pill" id="add-shelf-dev" type="button">Add a shelf device</button>
        <span class="small muted" id="dev-hint" hidden>4 is the most this demo runs</span>
        <a class="pill" href="#/">Your shelf</a>
        <a class="pill" href="#/highlights">Highlights</a>
        <a class="pill" href="/explorer.html">Under the hood</a>
      </div>
    </header>
    <p class="note" id="dev-note">${CALM}</p>
    <div class="dev-grid" id="dev-grid"></div>
  </div>`;

  const grid = host.querySelector("#dev-grid");
  const note = host.querySelector("#dev-note");
  const hint = host.querySelector("#dev-hint");
  const addBtn = host.querySelector("#add-dev");
  const addShelfBtn = host.querySelector("#add-shelf-dev");
  const cards = new Map(); // node name → the card and its live text nodes
  const fresh = new Set(); // nodes added on this visit, waiting for their first counts
  const gone = new Set(); // nodes removed on this visit, so a refresh in flight cannot bring one back
  let dead = false;
  let timer = null;
  let running = false;
  let again = false;

  addBtn.addEventListener("click", () => void addDevice(false));
  addShelfBtn.addEventListener("click", () => void addDevice(true));

  /* ---------- one card per device ---------- */

  function cardFor(node) {
    const have = cards.get(node.name);
    if (have) return have;

    const el = document.createElement("article");
    el.className = "dev";
    el.dataset.node = node.name;
    el.innerHTML = `
      <div class="dev-head">
        <div class="dev-who">
          <div class="dev-name">${esc(deviceName(node.name))} <span class="dev-key">${esc(node.name)}</span></div>
          <div class="dev-line"><span class="dev-dot" aria-hidden="true"></span><span data-state>Online</span>
            <span class="dev-cur" data-cur hidden>· reading here</span></div>
        </div>
        <span class="dev-port">:${esc(String(node.port ?? ""))}</span>
      </div>
      <div class="dev-counts">
        <div class="dev-count"><b data-books>—</b><span>books</span></div>
        <div class="dev-count"><b data-passages>—</b><span>passages</span></div>
        <div class="dev-count"><b data-highlights>—</b><span>highlights</span></div>
      </div>
      <div class="dev-sync" data-sync hidden>
        <div class="dev-sync-line" data-sync-text></div>
        <div class="bar dev-bar"><i data-sync-bar style="width:0%"></i></div>
      </div>
      <div class="dev-share" data-share hidden></div>
      <div class="dev-reading" data-reading></div>
      <div class="dev-today" data-today hidden></div>
      <div class="dev-actions">
        <button type="button" class="pill dev-act" data-act="read">Read on this device</button>
        <button type="button" class="pill dev-act" data-act="net">Go offline</button>
        <button type="button" class="pill dev-act dev-remove" data-act="remove">Remove</button>
      </div>`;

    const q = (sel) => el.querySelector(sel);
    const card = {
      el, node, stats: null, error: "", painted: false,
      state: q("[data-state]"), books: q("[data-books]"), passages: q("[data-passages]"),
      highlights: q("[data-highlights]"), sync: q("[data-sync]"), syncText: q("[data-sync-text]"),
      syncBar: q("[data-sync-bar]"), share: q("[data-share]"), reading: q("[data-reading]"), cur: q("[data-cur]"), today: q("[data-today]"),
      net: q('[data-act="net"]'), remove: q('[data-act="remove"]'), read: q('[data-act="read"]'),
    };

    card.read.addEventListener("click", () => {
      setNode(card.node.name);
      location.hash = "#/";
    });
    card.net.addEventListener("click", () => void toggleNet(card));
    card.remove.addEventListener("click", () => void remove(card));

    grid.append(el);
    cards.set(node.name, card);
    return card;
  }

  function patchCard(card, node) {
    card.node = node;
    const online = Boolean(node.connected) && !node.exited;
    card.el.dataset.online = String(online);
    card.state.textContent = node.exited ? "Stopped" : node.connected ? "Online" : "Offline";
    card.net.textContent = node.connected ? "Go offline" : "Go online";
    card.net.hidden = Boolean(node.filtered);
    card.net.disabled = Boolean(node.exited) || Boolean(node.filtered);
    card.read.disabled = Boolean(node.exited);
    card.cur.hidden = getNode() !== node.name;
    // db0 holds the library itself, so it is never removed
    card.remove.hidden = node.name === "db0";
    card.el.querySelector(".dev-port").textContent = node.exited ? "gone" : `:${node.port ?? ""}`;
    paintShareLine(card);
  }

  /**
   * A shelf device holds one shelf and nothing else, so its card says which shelf and what came with
   * it. A blanket device holds the whole library and needs no such line.
   */
  function paintShareLine(card) {
    const held = card.share_;
    card.share.hidden = !card.node.filtered;
    if (card.share.hidden) {
      card.share.innerHTML = "";
      return;
    }
    if (!held || held.error) {
      card.share.innerHTML = `<span class="dev-share-label">Shelf device</span><span class="small muted">${held ? esc(held.error) : "Reading what it holds…"}</span>`;
      return;
    }
    const shelves = (held.shelves ?? []).map((s) => `<span class="chip">${esc(s)}</span>`).join(" ");
    const share = held.share;
    const counts = share
      ? `${fmt(share.books)} ${share.books === 1 ? "book" : "books"} · ${fmt(share.chunks)} passages · ${fmt(share.vectors)} vectors`
      : "—";
    // A passage whose book never arrived is one the device cannot open, so it is said out loud.
    const orphans = share?.orphanChunks ? ` · ${fmt(share.orphanChunks)} passages with no book` : "";
    const left = (held.unshareable ?? []).length;
    const older = left ? `<div class="dev-share-warn">${fmt(left)} ${left === 1 ? "book was" : "books were"} added before this demo tracked shelves, so no shelf can carry them.</div>` : "";
    // A replicator pushes and never retracts; a sync deletes what left the shelf, so this is a leftover.
    const stale = Number(held.heldBack ?? 0);
    const staleLine = stale
      ? `<div class="dev-share-warn">${fmt(stale)} ${stale === 1 ? "book is" : "books are"} still here from an earlier shelf; sending the shelf again removes ${stale === 1 ? "it" : "them"}.</div>`
      : "";
    const titles = (share?.titles ?? []).slice(0, 3).map((t) => esc(t)).join(", ");
    card.share.innerHTML = `<span class="dev-share-label">Holds ${shelves || "no shelf yet"}</span>
      <span class="small muted">${counts}${orphans}</span>
      ${titles ? `<div class="small muted dev-share-titles">${titles}${(share?.titles ?? []).length > 3 ? "…" : ""}</div>` : ""}
      ${staleLine}
      ${older}`;
  }

  function patchStats(card, peak) {
    const s = card.stats;
    // A placeholder counts as painted only once real numbers land, or once the read failed.
    if (s || card.error) card.painted = true;
    // A failed read keeps the last numbers on screen rather than blanking the row.
    card.books.textContent = s ? fmt(s.books) : card.books.textContent;
    card.passages.textContent = s ? fmt(s.passages) : card.passages.textContent;
    card.highlights.textContent = s ? fmt(s.highlights) : card.highlights.textContent;

    if (card.error) card.reading.textContent = card.error;
    else if (card.node.exited) card.reading.textContent = "Stopped";
    else if (fresh.has(card.node.name)) card.reading.textContent = "Setting up…";
    else if (!s) card.reading.textContent = "Reading the shelf…";
    else if (!s.reading) card.reading.textContent = "No book open";
    else card.reading.textContent = `Reading: ${s.reading.title || "Untitled"} at ${Math.round(s.reading.percent ?? 0)}%`;

    // The card's own minutes today, which only this device's row holds, so the grid shows who has read.
    const today = s ? Math.max(0, Number(s.todaySeconds ?? 0) || 0) : 0;
    card.today.hidden = today === 0;
    card.today.textContent = today > 0 ? `Read today: ${minutesLabel(today, timeLabel)}` : "";

    // A stopped or offline device holds what it holds; only a live one can still be catching up.
    const behind = Boolean(s) && !card.error && peak > s.passages && card.node.connected && !card.node.exited;
    card.sync.hidden = !behind;
    if (behind) {
      card.syncText.textContent = `Syncing… ${fmt(s.passages)} of ${fmt(peak)} passages`;
      card.syncBar.style.width = `${Math.max(2, Math.min(100, Math.round((s.passages / peak) * 100)))}%`;
    }
  }

  /* ---------- reading the nodes ---------- */

  async function once() {
    let list;
    try {
      const state = await getState(true);
      list = Array.isArray(state?.nodes) ? state.nodes : [];
    } catch (e) {
      if (dead) return;
      note.textContent = calm(e);
      return;
    }
    if (dead) return;

    note.textContent = CALM;
    hint.hidden = list.length < MAX_DEVICES;
    addBtn.disabled = list.length >= MAX_DEVICES;
    addShelfBtn.disabled = list.length >= MAX_DEVICES;

    for (const node of list) {
      if (gone.has(node.name)) continue;
      patchCard(cardFor(node), node);
    }
    // A brand new card says something before its first counts arrive; a painted one is left alone.
    for (const node of list) {
      if (gone.has(node.name)) continue;
      const card = cards.get(node.name);
      if (card && !card.painted) patchStats(card, 0);
    }
    // A node that was stopped has left the list, so its card leaves with it.
    for (const [name, card] of cards) {
      if (list.some((n) => n.name === name) && !gone.has(name)) continue;
      card.el.remove();
      cards.delete(name);
    }

    const mine = list.map((node) => {
      if (gone.has(node.name)) return Promise.resolve();
      const card = cardFor(node);
      // A shelf device is asked what it holds; a blanket one is asked for counts like any other.
      if (node.filtered) {
        return app(`/api/nodes/${encodeURIComponent(node.name)}/shelf`)
          .then((held) => {
            card.share_ = held && typeof held === "object" ? held : null;
            // The same three counts a blanket device shows, read off what arrived here.
            card.stats = held?.share
              ? { books: held.share.books, passages: held.share.chunks, highlights: held.share.highlights ?? 0, reading: null }
              : null;
            card.error = "";
            if (card.share_) fresh.delete(node.name);
          })
          .catch((e) => {
            card.share_ = { error: node.exited ? "Stopped" : calm(e) };
            card.stats = null;
            card.error = "";
          });
      }
      return app(`/api/${encodeURIComponent(node.name)}/stats?today=${localDay()}`)
        .then((s) => {
          card.stats = s && typeof s === "object" ? s : null;
          card.error = "";
          if (card.stats) fresh.delete(node.name);
        })
        .catch((e) => {
          card.stats = null;
          card.error = node.exited ? "" : calm(e);
        });
    });
    await Promise.all(mine);
    if (dead) return;

    const peak = list.reduce((max, node) => Math.max(max, cards.get(node.name)?.stats?.passages ?? 0), 0);
    for (const node of list) {
      const card = cards.get(node.name);
      if (card && !gone.has(node.name)) patchStats(card, peak);
    }
  }

  async function refresh() {
    if (dead) return;
    if (running) {
      again = true;
      return;
    }
    running = true;
    clearTimeout(timer);
    try {
      await once();
    } finally {
      running = false;
    }
    if (dead) return;
    if (again) {
      again = false;
      void refresh();
      return;
    }
    timer = setTimeout(() => void refresh(), POLL_MS);
  }

  /* ---------- actions ---------- */

  /** A shelf device is one a shelf is sent to, so it starts empty instead of taking the whole library. */
  async function addDevice(filtered) {
    addBtn.disabled = true;
    addShelfBtn.disabled = true;
    // The node takes seconds to boot, so a card stands in for it right away.
    const holder = document.createElement("article");
    holder.className = "dev dev-wait";
    holder.innerHTML = `<div class="dev-head"><div class="dev-who">
        <div class="dev-name">${filtered ? "A new shelf device" : "A new device"} <span class="dev-key">starting</span></div>
        <div class="dev-line"><span class="dev-dot" aria-hidden="true"></span><span>Setting up…</span></div>
      </div></div>`;
    grid.append(holder);
    try {
      const node = await app("/api/nodes", { method: "POST", body: { filtered } });
      if (node?.name) fresh.add(node.name);
      holder.remove();
      await refresh();
    } catch (e) {
      holder.remove();
      if (dead) return;
      addBtn.disabled = false;
      addShelfBtn.disabled = false;
      toast(calm(e));
    }
  }

  async function toggleNet(card) {
    const name = encodeURIComponent(card.node.name);
    const on = !card.node.connected;
    card.net.disabled = true;
    try {
      await app(`/api/nodes/${name}/${on ? "connect" : "disconnect"}`, { method: "POST" });
      await refresh();
    } catch (e) {
      if (!dead) toast(calm(e));
    } finally {
      card.net.disabled = false;
    }
  }

  /** A second click on the button that has swapped its label, rather than a modal for one card. */
  async function remove(card) {
    const b = card.remove;
    if (b.dataset.armed !== "true") {
      b.dataset.armed = "true";
      b.dataset.label = b.textContent;
      b.textContent = "Remove?";
      b.classList.add("armed");
      return;
    }
    b.disabled = true;
    try {
      await app(`/api/nodes/${encodeURIComponent(card.node.name)}/stop`, { method: "POST" });
      if (getNode() === card.node.name) setNode("db0");
      gone.add(card.node.name);
      cards.delete(card.node.name);
      card.el.remove();
      toast(`${deviceName(card.node.name)} left the library`);
      await refresh();
    } catch (e) {
      b.disabled = false;
      // A failed stop leaves the button unarmed, so it never sits on "Remove?" waiting to fire.
      b.dataset.armed = "false";
      b.textContent = b.dataset.label || "Remove";
      b.classList.remove("armed");
      if (!dead) toast(calm(e));
    }
  }

  await refresh();
  return () => {
    dead = true;
    clearTimeout(timer);
  };
}
