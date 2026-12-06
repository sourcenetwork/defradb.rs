import { $, S, api, busy, errBox, esc, fmt, hl, hueOf, kb, layoutBook, show, toast, registerView } from "./core.js";
import { openBook } from "./book.js";

export async function loadBooks() {
  S.books = await api(`/api/${S.node}/books`);
  if (!S.books.some((b) => b.docID === S.cur)) S.cur = S.books[0]?.docID ?? null;
}

/** Loads the full book (body, chunks, commits) once per change. */
export async function loadBook(docID, force = false) {
  if (!force && S.book?.docID === docID && S.book.node === S.node) return S.book;
  const b = await api(`/api/${S.node}/books/${encodeURIComponent(docID)}`);
  S.book = { ...b, docID: b._docID, node: S.node, layout: layoutBook(b) };
  return S.book;
}

async function renderLibrary() {
  $("#sdl").innerHTML = hl(S.state?.schemas ?? "");
  $("#lib-node").textContent = `on ${S.node}`;
  const shelf = $("#shelf");
  shelf.innerHTML = busy("Reading the shelf…");
  try {
    await loadBooks();
  } catch (e) {
    shelf.innerHTML = errBox(e);
    return;
  }
  const max = Math.max(1, ...S.books.map((b) => b.size));
  shelf.innerHTML =
    S.books
      .map(
        (b) => `<button class="spine" style="--h:${hueOf(b.docID)};height:${170 + 90 * Math.sqrt(b.size / max)}px" data-id="${esc(b.docID)}" aria-pressed="${S.cur === b.docID}" aria-label="${esc(b.title)}" title="${esc(b.title)} · ${kb(b.size)}"><span class="band" style="top:26px"></span><span class="band" style="bottom:30px"></span><b>${esc(b.title.length > 34 ? `${b.title.slice(0, 32)}…` : b.title)}</b></button>`,
      )
      .join("") + `<button class="spine add" id="add-book" aria-label="Add a book"><b>+ Add a book</b></button>`;
  renderSelected();
}

const POLL_MS = 1500;
let poll;

/** The chunks land with the write and their vectors follow, so the numbers move for a while. */
function watchEmbedding(b) {
  clearTimeout(poll);
  if (!b?.unembedded) return;
  poll = setTimeout(async () => {
    await loadBooks().catch(() => {});
    const now = S.books.find((x) => x.docID === S.cur);
    if (now) renderStats(now);
    watchEmbedding(now);
  }, POLL_MS);
}

function renderStats(b) {
  const embedded = S.state?.embedding?.ok ? [[`${fmt(b.chunks - b.unembedded)} / ${fmt(b.chunks)}`, b.unembedded ? "embedded so far" : "embedded"]] : [];
  $("#lib-stats").innerHTML = [
    [kb(b.size), "body size"],
    [fmt(b.words), "words"],
    [fmt(b.chunks), "chunk documents"],
    ...embedded,
    [fmt(b.chapters), "chapters"],
    [fmt(b.commits), "commits"],
  ]
    .map(([v, l]) => `<div class="stat"><b>${v}</b><span>${l}</span></div>`)
    .join("");
}

async function renderSelected() {
  const b = S.books.find((x) => x.docID === S.cur);
  watchEmbedding(b);
  for (const id of ["#open-book", "#open-cols", "#del-book"]) $(id).disabled = !b;
  if (!b) {
    $("#lib-title").textContent = S.books.length ? "Pick a book" : "No book yet";
    $("#lib-stats").innerHTML = "";
    $("#lib-mosaic-box").hidden = true;
    return;
  }
  $("#lib-title").textContent = b.title;
  $("#lib-sub").innerHTML = `${esc(b.author)} · <code>${esc(b.docID)}</code>`;
  renderStats(b);
  const box = $("#lib-mosaic-box");
  box.hidden = false;
  $("#lib-mosaic").innerHTML = busy("Placing the chunks in the text…");
  try {
    const book = await loadBook(b.docID);
    if (S.cur !== b.docID) return;
    const n = book.layout.ranges.length;
    const div = n > 600 ? 40 : n > 80 ? 24 : 12;
    $("#lib-mosaic").innerHTML = book.layout.ranges
      .map(
        (r, i) =>
          `<i style="--h:${hueOf(r.c.hash)};width:${Math.max(n > 600 ? 6 : 12, r.c.text.length / div)}px;animation-delay:${Math.min(i * 6, 1500)}ms" title="chunk ${i + 1}: ${esc(r.c.text.slice(0, 80))}…" data-i="${i}"></i>`,
      )
      .join("");
  } catch (e) {
    $("#lib-mosaic").innerHTML = errBox(e);
  }
}

function renderGutenberg() {
  $("#add-to").textContent = S.node;
  $("#gut").innerHTML = (S.state?.catalog ?? [])
    .map((g) => `<button type="button" data-g="${g.id}"><span>${esc(g.title)} <span class="small muted">· ${esc(g.author)}</span></span><span class="mono small">${esc(g.size)}</span></button>`)
    .join("");
}

async function addBook(payload, label) {
  const st = $("#add-status");
  st.innerHTML = busy(`Adding ${label}: cutting the text into chunks.`);
  for (const b of document.querySelectorAll("#gut button, #add-go")) b.disabled = true;
  try {
    const r = await api(`/api/${S.node}/books`, { body: payload });
    st.textContent = "";
    $("#add-dlg").close();
    S.cur = r.docID;
    toast(`Added "${r.title}": ${kb(r.size)} cut into ${fmt(r.chunks)} chunks in ${(r.ms / 1000).toFixed(1)} s`);
    await renderLibrary();
  } catch (e) {
    st.innerHTML = errBox(e);
  } finally {
    for (const b of document.querySelectorAll("#gut button, #add-go")) b.disabled = false;
  }
}

export function initLibrary() {
  registerView("library", renderLibrary);
  $("#shelf").addEventListener("click", (e) => {
    const s = e.target.closest(".spine");
    if (!s) return;
    if (s.id === "add-book") {
      renderGutenberg();
      $("#add-status").textContent = "";
      $("#add-dlg").showModal();
      return;
    }
    S.cur = s.dataset.id;
    S.sel = null;
    document.querySelectorAll("#shelf .spine").forEach((x) => x.setAttribute("aria-pressed", String(x === s)));
    renderSelected();
  });
  $("#lib-mosaic").addEventListener("click", (e) => {
    const t = e.target.closest("i[data-i]");
    if (t) openBook(S.cur, { ci: Number(t.dataset.i) });
  });
  $("#open-book").onclick = () => openBook(S.cur);
  $("#open-cols").onclick = () => show("collections");
  $("#del-book").onclick = async () => {
    const b = S.books.find((x) => x.docID === S.cur);
    if (!b || !confirm(`Delete "${b.title}" from ${S.node}? Its chunks go with it.`)) return;
    await api(`/api/${S.node}/books/${encodeURIComponent(b.docID)}`, { method: "DELETE" });
    toast(`Deleted "${b.title}" and its chunks`);
    S.cur = null;
    S.book = null;
    renderLibrary();
  };
  $("#gut").addEventListener("click", (e) => {
    const b = e.target.closest("button[data-g]");
    if (b) addBook({ gutenberg: Number(b.dataset.g) }, b.querySelector("span").textContent);
  });
  $("#add-form").addEventListener("submit", (e) => {
    if (e.submitter?.value !== "add") return;
    e.preventDefault();
    const text = $("#add-text").value.trim();
    if (!text) return;
    addBook({ title: $("#add-title").value.trim(), text, raw: $("#add-raw").checked }, `"${$("#add-title").value.trim() || "Untitled"}"`);
  });
}
