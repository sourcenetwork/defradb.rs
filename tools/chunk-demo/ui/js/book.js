import { $, $$, S, api, busy, chapterAt, errBox, esc, fmt, hl, hueOf, kb, short, show, toast, registerView } from "./core.js";
import { loadBook, loadBooks } from "./library.js";

const vectors = new Map();
let pending = null;

export function openBook(docID, focus = null) {
  if (docID !== S.cur || S.book?.docID !== docID) {
    S.lastDiff = null;
    S.chapter = 0;
    S.sel = null;
  }
  S.cur = docID;
  pending = focus;
  show("book");
}

async function renderBook() {
  if (!S.cur) await loadBooks().catch(() => {});
  const empty = !S.cur;
  $("#book-empty").hidden = !empty;
  $("#book-main").hidden = empty;
  if (empty) return;
  $("#reader-pane").innerHTML = busy("Loading the book, its chunks and its commits…");
  let b;
  try {
    b = await loadBook(S.cur);
  } catch (e) {
    $("#reader-pane").innerHTML = errBox(e);
    return;
  }
  if (pending) {
    const f = pending;
    pending = null;
    const ci = f.chunkID ? b.layout.ranges.find((r) => r.c._docID === f.chunkID)?.ci : f.ci;
    if (ci != null && b.layout.ranges[ci]) {
      S.sel = ci;
      S.chapter = Math.max(0, chapterAt(b.layout, b.layout.ranges[ci].start));
    }
  }
  S.chapter = Math.min(S.chapter, b.layout.chapters.length - 1);
  $("#book-title").textContent = b.title;
  const gaps = b.layout.gaps.filter((g) => b.body.slice(g.start, g.end).trim()).length;
  $("#book-sub").innerHTML = `${esc(b.author)} · ${kb(b.body.length)} · ${fmt(b.chunks.length)} chunks · on ${esc(S.node)}${
    gaps || b.layout.unplaced.length ? ` · <span class="warnline">${gaps} stretches no chunk covers, ${b.layout.unplaced.length} chunks not found in the text</span>` : ""
  }`;
  renderToc();
  renderChapter();
  renderDag();
  $("#book-queries").innerHTML = hl(`${b.queries.book}\n\n${b.queries.chunks}\n\n${b.queries.commits}`);
}

function renderToc() {
  const { layout } = S.book;
  $("#toc-n").textContent = layout.chapters.length;
  const ranges = layout.ranges;
  $("#toc").innerHTML = layout.chapters
    .map(
      (ch, k) =>
        `<button data-k="${k}" aria-current="${k === S.chapter}"><b>${esc(ch.title)}</b><span class="small muted">${ch.chunks.length} chunks</span><span class="bar">${ch.chunks
          .slice(0, 40)
          .map((i) => `<i style="--h:${hueOf(ranges[i].c.hash)}"></i>`)
          .join("")}</span></button>`,
    )
    .join("");
  $("#toc [aria-current=true]")?.scrollIntoView({ block: "nearest" });
}

function segmentsOf(p) {
  const { layout, body } = S.book;
  const segs = [];
  for (const r of layout.ranges) {
    if (r.end <= p.start || r.start >= p.end) continue;
    segs.push({ s: Math.max(r.start, p.start), e: Math.min(r.end, p.end), ci: r.ci, h: hueOf(r.c.hash) });
  }
  for (const g of layout.gaps) {
    if (g.end <= p.start || g.start >= p.end) continue;
    segs.push({ s: Math.max(g.start, p.start), e: Math.min(g.end, p.end), gap: true });
  }
  segs.sort((a, b) => a.s - b.s);
  return segs.map((x, i) => {
    let t = body.slice(x.s, x.e);
    if (p.heading && i === 0) t = t.replace(/^#+\s*/, "");
    return x.gap
      ? `<span class="s gap" title="no chunk covers this text">${esc(t)}</span>`
      : `<span class="s" data-ci="${x.ci}" style="--h:${x.h}">${esc(t)}</span>`;
  });
}

function renderChapter() {
  const { layout } = S.book;
  const ch = layout.chapters[S.chapter];
  $$("#toc button").forEach((x) => x.setAttribute("aria-current", String(Number(x.dataset.k) === S.chapter)));
  if (!ch) {
    $("#reader-pane").innerHTML = `<p class="muted">This book has no text.</p>`;
    renderRail();
    renderDoc();
    return;
  }
  let html = "";
  for (let i = ch.from; i <= ch.to; i++) {
    const p = layout.paras[i];
    if (S.editing === p.i) {
      html += `<div><textarea id="ed-ta" aria-label="Edit paragraph">${esc(p.text)}</textarea><div class="edit-actions"><button class="primary" id="ed-save">Commit change</button><button id="ed-cancel">Cancel</button></div></div>`;
    } else if (p.heading) html += `<h4 id="p${p.i}">${segmentsOf(p).join("")}</h4>`;
    else html += `<p id="p${p.i}">${segmentsOf(p).join("")}<button class="ed" data-p="${p.i}">Edit</button></p>`;
  }
  const prev = layout.chapters[S.chapter - 1];
  const next = layout.chapters[S.chapter + 1];
  html += `<div class="chnav">${prev ? `<button data-go="${S.chapter - 1}">← ${esc(short(prev.title, 30))}</button>` : "<span></span>"}${
    next ? `<button data-go="${S.chapter + 1}">${esc(short(next.title, 30))} →</button>` : ""
  }</div>`;
  const pane = $("#reader-pane");
  pane.innerHTML = html;
  pane.classList.toggle("tint", S.tint);
  if (S.lastDiff) {
    const fresh = new Set(S.lastDiff.created.map((c) => c._docID));
    $$(".reader .s[data-ci]").forEach((x) => {
      if (fresh.has(layout.ranges[Number(x.dataset.ci)].c._docID)) x.classList.add("flash");
    });
  }
  renderRail();
  renderDoc();
  if (S.sel != null) highlight(S.sel, true);
  else pane.scrollTop = 0;
}

function renderRail() {
  const { layout } = S.book;
  const ch = layout.chapters[S.chapter];
  const diff = S.lastDiff;
  const fresh = new Set(diff?.created.map((c) => c._docID) ?? []);
  const ids = ch?.chunks ?? [];
  let html = ids
    .map((i) => {
      const r = layout.ranges[i];
      const isNew = fresh.has(r.c._docID);
      return `<button class="tile ${isNew ? "is-new" : ""} ${S.sel === i ? "on" : ""}" data-i="${i}" style="--h:${hueOf(r.c.hash)};animation-delay:${Math.min(i * 15, 600)}ms"><span class="sw"></span><span><span class="tx">${esc(r.c.text)}</span><span class="meta"><span class="pill">${r.c.text.length} ch</span><span class="pill">${short(r.c._docID, 14)}</span>${
        isNew ? '<span class="pill new">created</span>' : diff ? '<span class="pill keep">kept</span>' : ""
      }</span></span></button>`;
    })
    .join("");
  if (diff?.deleted.length) {
    html += `<div class="seg-h">deleted by the last edit</div>`;
    html += diff.deleted
      .map((d) => `<div class="tile is-gone" style="--h:${hueOf(d.hash)}"><span class="sw"></span><span><span class="tx">${esc(d.text)}</span><span class="meta"><span class="pill gone">deleted</span><span class="pill">${short(d._docID, 14)}</span></span></span></div>`)
      .join("");
  }
  $("#rail").innerHTML = html || `<p class="muted small">No chunks here.</p>`;
  $("#rail-n").textContent = `${ids.length} of ${fmt(layout.ranges.length)}`;
  $("#diffbar").innerHTML = diff
    ? `<span class="pill keep">${diff.kept.length} kept</span><span class="pill gone">${diff.deleted.length} deleted</span><span class="pill new">${diff.created.length} created</span><span class="small muted">diffed by <code>_docID</code> before and after one update, ${diff.ms} ms, head ${esc(short(diff.head, 14))}</span>`
    : `<span class="small muted">Hover a paragraph and press Edit to change it. The app reads the chunk collection before and after, and diffs it by <code>_docID</code>.</span>`;
}

async function renderDoc() {
  const b = S.book;
  const ci = S.sel ?? b.layout.chapters[S.chapter]?.chunks[0];
  const r = b.layout.ranges[ci];
  if (!r) {
    $("#doc").innerHTML = `<p class="muted">No chunk selected.</p>`;
    return;
  }
  const c = r.c;
  const src = b.commits.find((k) => k.cid === c.sourceCID);
  const vecId = `vec-${ci}`;
  $("#doc").innerHTML = `<dl class="kv">
    <dt>_docID</dt><dd>${esc(c._docID)}</dd>
    <dt>_sourceID</dt><dd>${esc(b.docID)}</dd>
    <dt>hash</dt><dd>${esc(c.hash)}</dd>
    <dt>sourceCID</dt><dd>${esc(c.sourceCID)} <span class="pill">${src ? `${esc(src.fieldName ?? "commit")} block, height ${src.height}` : "not in this history"}</span></dd>
    <dt>place</dt><dd>chars ${fmt(r.start)} to ${fmt(r.end)} <span class="small muted">(found by matching the text)</span></dd>
    <dt>text</dt><dd style="font-family:var(--f-read);font-size:13.5px;word-break:normal;white-space:pre-wrap;max-height:220px;overflow:auto">${esc(c.text)}</dd>
    <dt>body_v</dt><dd id="${vecId}">${S.state?.embedding?.ok ? busy("reading the vector…") : `<span class="small muted">no embedding: ${esc(S.state?.embedding?.reason ?? "")}</span>`}</dd>
  </dl>`;
  if (!S.state?.embedding?.ok) return;
  try {
    let v = vectors.get(c._docID);
    if (!v) {
      v = (await api(`/api/${S.node}/chunks/${encodeURIComponent(c._docID)}/vector`)).vector;
      vectors.set(c._docID, v);
    }
    const el = document.getElementById(vecId);
    if (!el) return;
    if (!v) {
      el.innerHTML = `<span class="small muted">this chunk has no vector</span>`;
      return;
    }
    const part = v.slice(0, 48);
    const m = Math.max(...part.map(Math.abs)) || 1;
    el.innerHTML = `<div class="vec">${part.map((x) => `<i style="height:${3 + 30 * (Math.abs(x) / m)}px;opacity:${x < 0 ? 0.45 : 0.85}" title="${x.toFixed(4)}"></i>`).join("")}</div><span class="small muted">first 48 of ${v.length} dimensions, real values from the node</span>`;
  } catch (e) {
    const el = document.getElementById(vecId);
    if (el) el.innerHTML = errBox(e);
  }
}

function highlight(i, scroll) {
  S.sel = i;
  $$(".reader .s[data-ci]").forEach((s) => s.classList.toggle("on", Number(s.dataset.ci) === i));
  $$("#rail .tile[data-i]").forEach((t) => t.classList.toggle("on", Number(t.dataset.i) === i));
  renderDoc();
  if (scroll) {
    $(`.reader .s[data-ci="${i}"]`)?.scrollIntoView({ block: "center", behavior: "smooth" });
    $(`#rail .tile[data-i="${i}"]`)?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }
}

function goChapter(k, keepSel = false) {
  S.chapter = k;
  if (!keepSel) S.sel = null;
  S.editing = null;
  renderChapter();
}

function renderDag() {
  const b = S.book;
  const comp = b.commits.filter((c) => !c.fieldName || c.fieldName === "_C").sort((x, y) => x.height - y.height);
  const compIds = new Set(comp.map((c) => c.cid));
  const byCid = new Map(b.commits.map((c) => [c.cid, c]));
  const linked = new Set(comp.flatMap((c) => c.heads.map((l) => l.cid)));
  const lanes = new Map();
  const pos = new Map();
  const STEP = 200;
  comp.forEach((c) => {
    const lane = lanes.get(c.height) ?? 0;
    lanes.set(c.height, lane + 1);
    pos.set(c.cid, { x: 50 + (c.height - 1) * STEP, y: 40 + lane * 110 });
  });
  const W = Math.max(640, (Math.max(1, ...comp.map((c) => c.height)) - 1) * STEP + 260);
  const H = 40 + Math.max(1, ...lanes.values()) * 110;
  let g = "";
  for (const c of comp) {
    const to = pos.get(c.cid);
    for (const l of c.heads) {
      if (!compIds.has(l.cid)) continue;
      const from = pos.get(l.cid);
      g += `<path class="lk ${from.y !== to.y ? "side" : ""}" d="M${from.x + 12} ${from.y} C${from.x + 90} ${from.y} ${to.x - 90} ${to.y} ${to.x - 12} ${to.y}"/>`;
    }
  }
  for (const c of comp) {
    const { x, y } = pos.get(c.cid);
    const parents = c.heads.filter((l) => compIds.has(l.cid)).length;
    const bodyLink = c.links.find((l) => (l.fieldName ?? byCid.get(l.cid)?.fieldName) === "body");
    const naming = bodyLink ? b.chunks.filter((k) => k.sourceCID === bodyLink.cid).length : 0;
    const edit = b.edits.find((e) => e.head === c.cid);
    const head = !linked.has(c.cid);
    g += `<circle class="cn ${head ? "head" : ""} ${parents > 1 ? "merge" : ""}" cx="${x}" cy="${y}" r="11"><title>${esc(c.cid)}</title></circle>`;
    g += `<text x="${x - 10}" y="${y - 20}">${c.height === 1 ? "create" : parents > 1 ? "merge" : "edit"} · h${c.height}${head ? " · head" : ""}</text>`;
    g += `<text x="${x - 10}" y="${y + 28}">${esc(short(c.cid, 16))}</text>`;
    let bx = x - 10;
    const blk = (cls, label, title) => {
      const w = 12 + label.length * 7;
      g += `<rect class="${cls}" x="${bx}" y="${y + 40}" width="${w}" height="20" rx="4"><title>${esc(title)}</title></rect><text x="${bx + 6}" y="${y + 54}">${esc(label)}</text>`;
      bx += w + 4;
    };
    if (bodyLink) blk("bb", "body", `body block ${bodyLink.cid}`);
    if (edit?.created) blk("bc", `+${edit.created}`, `${edit.created} chunks created by this edit`);
    if (edit?.deleted) blk("bd", `−${edit.deleted}`, `${edit.deleted} chunks deleted by this edit`);
    if (naming) blk("bb", `${naming} name it`, `${naming} current chunks have this body block as sourceCID`);
  }
  $("#dag").innerHTML = comp.length
    ? `<svg width="${W}" height="${H}" viewBox="0 0 ${W} ${H}" role="img" aria-label="Commit history">${g}</svg><p class="small muted">${comp.length} composite commits, ${b.commits.length - comp.length} field blocks. Created and deleted counts come from edits made in this app session; the database keeps no count of them.</p>`
    : `<p class="muted">No commits.</p>`;
}

async function commitEdit() {
  const b = S.book;
  const p = b.layout.paras[S.editing];
  const val = $("#ed-ta").value.trim();
  if (!val || val === p.text) {
    S.editing = null;
    renderChapter();
    return;
  }
  const btn = $("#ed-save");
  btn.disabled = true;
  btn.innerHTML = `<span class="spin"></span> Writing${S.state?.embedding?.ok ? " and embedding" : ""}…`;
  const body = b.body.slice(0, p.start) + val + b.body.slice(p.end);
  try {
    const diff = await api(`/api/${S.node}/books/${encodeURIComponent(b.docID)}/edit`, { body: { body } });
    S.editing = null;
    S.lastDiff = diff;
    const book = await loadBook(b.docID, true);
    const first = book.layout.ranges.find((r) => diff.created.some((c) => c._docID === r.c._docID));
    S.sel = first?.ci ?? null;
    renderToc();
    renderChapter();
    renderDag();
    toast(`${diff.created.length} chunks created, ${diff.deleted.length} deleted, ${diff.kept.length} kept`);
  } catch (e) {
    btn.disabled = false;
    btn.textContent = "Commit change";
    toast(`Edit failed: ${e.message}`, 8000);
  }
}

export function initBook() {
  registerView("book", renderBook);
  $("#reader-pane").addEventListener("click", (e) => {
    const go = e.target.closest("button[data-go]");
    if (go) return goChapter(Number(go.dataset.go));
    const ed = e.target.closest(".ed");
    if (ed) {
      S.editing = Number(ed.dataset.p);
      S.lastDiff = null;
      renderChapter();
      $("#ed-ta")?.focus();
      return;
    }
    if (e.target.id === "ed-cancel") {
      S.editing = null;
      return renderChapter();
    }
    if (e.target.closest("#ed-save")) return commitEdit();
    const s = e.target.closest(".s[data-ci]");
    if (s) highlight(Number(s.dataset.ci), false);
  });
  $("#rail").addEventListener("click", (e) => {
    const t = e.target.closest(".tile[data-i]");
    if (t) highlight(Number(t.dataset.i), true);
  });
  $("#toc").addEventListener("click", (e) => {
    const t = e.target.closest("button[data-k]");
    if (t) goChapter(Number(t.dataset.k));
  });
  $("#tint").onclick = (e) => {
    S.tint = !S.tint;
    e.currentTarget.setAttribute("aria-pressed", String(S.tint));
    $("#reader-pane").classList.toggle("tint", S.tint);
  };
  $("#reload-book").onclick = async () => {
    S.book = null;
    S.lastDiff = null;
    renderBook();
  };
}

