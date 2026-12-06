import { $, S, api, errBox, esc, fmt, hl, hueOf, short, wait, registerView } from "./core.js";
import { openBook } from "./book.js";

const SAMPLES = [
  "a whale attacks the ship",
  "a ghost visits on Christmas Eve",
  "a man wakes up changed into an insect",
  "a proud man proposes and is refused",
  "the creature asks its maker for a companion",
  "a detective studies a stranger's clothes",
];

/** Every value under `key` anywhere in the explain tree. */
function findAll(obj, key, out = []) {
  if (obj && typeof obj === "object") {
    for (const [k, v] of Object.entries(obj)) {
      if (k === key) out.push(v);
      findAll(v, key, out);
    }
  }
  return out;
}
const first = (obj, key) => findAll(obj, key)[0];
const sum = (obj, key) => findAll(obj, key).filter((x) => typeof x === "number").reduce((a, b) => a + b, 0);

function drawPipe(stages, lit) {
  $("#pipe").innerHTML = stages
    .map(
      (st, k) =>
        `<div class="stage ${lit >= k ? "lit" : ""}"><span class="n">step ${k + 1}</span><b>${esc(st.title)}</b><span class="small muted">${esc(st.sub)}</span><span class="count">${lit >= k ? esc(st.count ?? "·") : "·"}</span>${
          lit >= k && st.detail ? `<span class="detail">${esc(st.detail)}</span>` : ""
        }<div class="chips">${lit >= k ? (st.chips ?? []).map((h, i) => `<i style="--h:${h};animation-delay:${i * 25}ms"></i>`).join("") : ""}</div></div>`,
    )
    .join("");
}

const BLANK = [
  { title: "Embed the query", sub: "Ollama, in the demo server" },
  { title: "Vector index", sub: "nearest chunks first" },
  { title: "Fetch", sub: "documents and fields read" },
  { title: "Score", sub: "" },
  { title: "Ranked", sub: "what the reader gets" },
];

let run = 0;
async function runSearch() {
  const me = ++run;
  const text = $("#q").value.trim();
  if (!text) return;
  const mode = $("#qmode").value;
  const k = Math.min(100, Math.max(1, Math.round(Number($("#qk").value)) || 5));
  const blank = BLANK.map((s, i) => (i === 3 ? { ...s, sub: mode === "books" ? "best chunk per book" : "order by similarity" } : s));
  drawPipe(blank, -1);
  $("#results").innerHTML = "";
  $("#res-sub").textContent = "";
  $("#explain").textContent = "";
  $("#qgo").disabled = true;
  let r;
  try {
    r = await api(`/api/${S.node}/search`, { body: { q: text, mode, k, explain: $("#qx").checked } });
  } catch (e) {
    $("#results").innerHTML = errBox(e);
    $("#qgo").disabled = false;
    return;
  }
  $("#qgo").disabled = false;
  if (me !== run) return;
  const ex = r.explain;
  const vi = first(ex, "vectorIndex");
  const fallback = first(ex, "fallback");
  const warnings = JSON.stringify(r.warnings ?? "");
  const unused = /VECTOR_INDEX_UNUSED/.test(warnings) || /VECTOR_INDEX_UNUSED/.test(JSON.stringify(ex ?? ""));
  const hues = r.rows.map((x) => hueOf((mode === "books" ? x.best?.hash : x.hash) ?? x._docID));
  const stages = [
    { ...blank[0], count: `${r.dimensions}-d`, detail: `${S.state.embedding.model}, ${r.embedMs} ms`, chips: [200] },
    {
      ...blank[1],
      count: !ex ? "·" : vi ? fmt(sum(ex, "indexFetches")) : "unused",
      detail: !ex ? "turn on explain to see" : vi ? `${vi}${first(ex, "iterations") != null ? `, ${first(ex, "iterations")} iterations` : ""}${fallback ? `, fallback: ${fallback}` : ""}` : unused ? "VECTOR_INDEX_UNUSED: every chunk scored" : "no vectorIndex in the plan",
      chips: hues.slice(0, 1),
    },
    { ...blank[2], count: ex ? fmt(sum(ex, "docFetches")) : "·", detail: ex ? `docFetches · ${fmt(sum(ex, "fieldFetches"))} fieldFetches` : "turn on explain to see", chips: hues },
    { ...blank[3], count: fmt(r.rows.length), detail: mode === "books" ? "one score per book, its best chunk's" : "one score per chunk", chips: hues },
    { ...blank[4], count: fmt(r.rows.length), detail: `node answered in ${r.queryMs} ms`, chips: hues },
  ];
  $("#res-h").textContent = mode === "books" ? "Books, by their best passage" : "Top passages";
  $("#res-sub").textContent = `${r.rows.length} results`;
  $("#results").innerHTML =
    r.rows
      .map((x, i) => {
        const book = mode === "books" ? { _docID: x._docID, title: x.title, author: x.author } : x.source ?? { _docID: x._sourceID, title: "?" };
        const chunk = mode === "books" ? x.best : x;
        const sim = x.sim == null ? "null" : Number(x.sim).toFixed(4);
        return `<div class="res" style="--h:${hueOf(book._docID)};animation-delay:${i * 80}ms"><div class="cover"></div><div style="min-width:0"><div style="display:flex;justify-content:space-between;gap:8px;flex-wrap:wrap"><b>${esc(book.title)}</b><span class="score">sim ${sim}</span></div><div class="small muted">${esc(book.author ?? "")} · chapter: ${esc(chunk?.chapter ?? "?")} · chunk ${esc(short(chunk?._docID, 14))}</div>${
          chunk ? `<blockquote style="--h:${hueOf(chunk.hash)}">${esc(chunk.text.length > 600 ? `${chunk.text.slice(0, 600)}…` : chunk.text)}</blockquote>` : `<p class="muted">no chunk</p>`
        }${chunk ? `<button class="ghost small" data-book="${esc(book._docID)}" data-chunk="${esc(chunk._docID)}" style="margin-top:8px">Open at this passage</button>` : ""}</div></div>`;
      })
      .join("") || `<p class="muted">No matches. Add a book first.</p>`;
  $("#q-sent").innerHTML = hl(r.sent);
  $("#explain").textContent = (ex ? JSON.stringify(ex, null, 2) : "Explain is off.") + (r.warnings ? `\n\n// response extensions\n${JSON.stringify(r.warnings, null, 2)}` : "");
  // Results show at once; the steps light up after them.
  for (let i = 0; i < stages.length; i++) {
    if (me !== run) return;
    drawPipe(stages, i);
    await wait(150);
  }
}

export function initSearch() {
  registerView("search", () => {
    if (!S.state?.embedding?.ok) {
      $("#results").innerHTML = `<p class="muted">Search is off: ${esc(S.state?.embedding?.reason ?? "")}</p>`;
      $("#qgo").disabled = true;
    }
  });
  drawPipe(BLANK, -1);
  $("#qsamples").innerHTML = SAMPLES.map((s) => `<button class="ghost small" type="button">${esc(s)}</button>`).join("");
  $("#qsamples").addEventListener("click", (e) => {
    const b = e.target.closest("button");
    if (!b) return;
    $("#q").value = b.textContent;
    runSearch();
  });
  $("#qform").addEventListener("submit", (e) => {
    e.preventDefault();
    runSearch();
  });
  $("#results").addEventListener("click", (e) => {
    const b = e.target.closest("button[data-book]");
    if (b) openBook(b.dataset.book, { chunkID: b.dataset.chunk });
  });
}
