// Every kept highlight, grouped by book, with notes that save as you leave them.
import { busy, esc } from "../js/core.js";
import { call, calm } from "./store.js";
import { cover } from "./covers.js";

const EMPTY = "Select text while reading to keep a highlight here.";
const COLORS = ["yellow", "green", "blue", "pink"];

export async function renderHighlights(host) {
  host.innerHTML = `
  <div class="wrap">
    <header class="home-head">
      <a class="brand" href="#/" aria-label="Folio, home">
        <span><h1 class="brand-name">Folio</h1><div class="brand-tag">your highlights</div></span>
      </a>
      <div class="head-actions">
        <a class="pill" href="#/">Your shelf</a>
        <a class="pill" href="/explorer.html">Under the hood</a>
      </div>
    </header>
    <div class="hl-all" id="hl-all"></div>
  </div>`;

  const box = host.querySelector("#hl-all");
  let dead = false;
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
  paint();

  function paint() {
    box.innerHTML = "";
    if (!rows.length) {
      box.innerHTML = `<div class="empty">
        <h2>Nothing kept yet</h2>
        <p class="note">${EMPTY}</p>
        <a class="pill acc" href="#/">Back to your shelf</a>
      </div>`;
      return;
    }
    for (const [bookID, list] of groupByBook(rows)) box.append(bookGroup(bookID, list));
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
    const open = document.createElement("a");
    open.className = "pill";
    open.href = `#/read/${encodeURIComponent(bookID)}`;
    open.textContent = "Read";
    head.append(cover({ title: first.title, author: first.author }, "sm"), meta, open);
    sec.append(head);
    for (const h of list) sec.append(card(h));
    return sec;
  }

  /** One quote card; its note saves on blur and its delete asks in place. */
  function card(h) {
    const el = document.createElement("article");
    el.className = "quote";
    el.dataset.color = COLORS.includes(h.color) ? h.color : "yellow";

    const text = String(h.text ?? "");
    el.innerHTML = `
      <p class="quote-text">${esc(text.length > 420 ? `${text.slice(0, 420)}…` : text)}</p>
      <label class="sr" for="note-${esc(h._docID)}">Note</label>
      <textarea class="quote-note" id="note-${esc(h._docID)}" rows="1" placeholder="Add a note…">${esc(h.note ?? "")}</textarea>
      <div class="quote-foot">
        <span class="quote-when">${esc(whenOf(h.createdAt))}</span>
        <a class="quote-go" href="#/read/${encodeURIComponent(String(h.bookID ?? ""))}?at=${Number(h.start) || 0}">Go to page</a>
        <button type="button" class="ghost quote-del" data-del>Delete</button>
      </div>`;

    const note = el.querySelector("textarea");
    let saved = String(h.note ?? "");
    note.addEventListener("blur", async () => {
      const want = note.value.trim();
      if (want === saved) return;
      try {
        await call(`/highlights/${encodeURIComponent(h._docID)}`, { method: "PATCH", body: { note: want } });
        saved = want;
        note.value = want;
      } catch (e) {
        note.value = saved;
        say(calm(e));
      }
    });

    el.querySelector("[data-del]").addEventListener("click", (e) => confirmInPlace(el, e.currentTarget, h));
    return el;
  }

  /** A second click on a button that has swapped its label, rather than a modal for one row. */
  function confirmInPlace(el, button, h) {
    if (button.dataset.armed !== "true") {
      button.dataset.armed = "true";
      button.dataset.label = button.textContent;
      button.textContent = "Delete?";
      button.classList.add("armed");
      return;
    }
    button.disabled = true;
    call(`/highlights/${encodeURIComponent(h._docID)}`, { method: "DELETE" })
      .then(() => {
        rows = rows.filter((x) => x._docID !== h._docID);
        el.remove();
        // a book with no highlights left would otherwise keep an empty heading
        if (!rows.some((x) => String(x.bookID) === String(h.bookID))) paint();
      })
      .catch((e) => {
        button.disabled = false;
        button.textContent = button.dataset.label || "Delete";
        button.dataset.armed = "false";
        button.classList.remove("armed");
        say(calm(e));
      });
  }

  return () => {
    dead = true;
  };
}

const whenOf = (at) => {
  const t = new Date(at ?? 0).getTime();
  if (!t) return "";
  return new Date(t).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
};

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
