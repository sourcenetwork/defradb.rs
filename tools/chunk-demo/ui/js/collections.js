import { $, S, api, busy, errBox, esc, fmt, hl, hueOf, short, registerView } from "./core.js";
import { openBook } from "./book.js";

const PAGE = 50;
let offset = 0;
let filterID = undefined;

async function renderCollections() {
  if (filterID === undefined) filterID = S.cur ?? "";
  $("#t-chunks").innerHTML = `<tbody><tr><td>${busy("Querying the node…")}</td></tr></tbody>`;
  let d;
  try {
    d = await api(`/api/${S.node}/collections?docID=${encodeURIComponent(filterID)}&offset=${offset}&limit=${PAGE}`);
  } catch (e) {
    $("#t-chunks").innerHTML = `<tbody><tr><td>${errBox(e)}</td></tr></tbody>`;
    return;
  }
  $("#q-books").innerHTML = hl(d.bookQuery);
  $("#c-books-n").textContent = `${d.books.length} docs · ${d.bookMs} ms`;
  $("#t-books").innerHTML = `<thead><tr><th>_docID</th><th>title</th><th>author</th></tr></thead><tbody>${d.books
    .map((b) => `<tr data-id="${esc(b._docID)}" class="${b._docID === filterID ? "sel" : ""}"><td class="mono"><span class="dot" style="background:hsl(${hueOf(b._docID)} 55% 45%)"></span> ${esc(short(b._docID, 16))}</td><td>${esc(b.title)}</td><td>${esc(b.author)}</td></tr>`)
    .join("")}</tbody>`;
  $("#q-chunks").innerHTML = hl(d.chunkQuery);
  $("#c-chunks-n").textContent = `${fmt(d.total)} docs · ${d.chunkMs} ms`;
  const last = offset + d.chunks.length;
  $("#c-pager").innerHTML = `<button data-p="-1" ${offset ? "" : "disabled"}>← Prev</button><span class="muted">${d.total ? `${fmt(offset + 1)} to ${fmt(last)} of ${fmt(d.total)}` : "none"}${
    filterID ? ` · one book` : " · every book"
  } · no order is asked for, so this is the node's scan order</span><button data-p="1" ${last < d.total ? "" : "disabled"}>Next →</button>`;
  const title = new Map(d.books.map((b) => [b._docID, b.title]));
  $("#t-chunks").innerHTML = `<thead><tr><th>_docID</th><th>_sourceID</th><th>hash</th><th>sourceCID</th><th>text</th><th>body_v</th></tr></thead><tbody>${d.chunks
    .map(
      (c) => `<tr data-src="${esc(c._sourceID)}" data-id="${esc(c._docID)}"><td class="mono"><span class="dot" style="background:hsl(${hueOf(c.hash)} 60% 50%)"></span> ${esc(short(c._docID, 14))}</td><td class="mono" title="${esc(title.get(c._sourceID) ?? "")}">${esc(short(c._sourceID, 12))}</td><td class="mono">${esc(short(c.hash, 10))}</td><td class="mono">${esc(short(c.sourceCID, 14))}</td><td class="txt">${esc(c.text.slice(0, 140))}${c.text.length > 140 ? "…" : ""}</td><td>${
        c.vecPreview
          ? `<div class="vec" style="height:20px;width:80px">${c.vecPreview.map((x) => `<i style="height:${3 + 120 * Math.abs(x)}px;max-height:20px"></i>`).join("")}</div><span class="small muted">${c.dims}-d</span>`
          : '<span class="small muted">none</span>'
      }</td></tr>`,
    )
    .join("")}</tbody>`;
  if (d.errors?.length) $("#c-pager").insertAdjacentHTML("afterend", errBox(d.errors.map((e) => e.message).join("\n")));
}

export function initCollections() {
  registerView("collections", () => {
    filterID = S.cur ?? "";
    offset = 0;
    renderCollections();
  });
  $("#t-books").addEventListener("click", (e) => {
    const r = e.target.closest("tr[data-id]");
    if (!r) return;
    filterID = filterID === r.dataset.id ? "" : r.dataset.id;
    if (filterID) S.cur = filterID;
    offset = 0;
    renderCollections();
  });
  $("#c-pager").addEventListener("click", (e) => {
    const b = e.target.closest("button[data-p]");
    if (!b) return;
    offset = Math.max(0, offset + Number(b.dataset.p) * PAGE);
    renderCollections();
  });
  $("#t-chunks").addEventListener("click", (e) => {
    const r = e.target.closest("tr[data-id]");
    if (r) openBook(r.dataset.src, { chunkID: r.dataset.id });
  });
}
