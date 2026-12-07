export const $ = (s, root = document) => root.querySelector(s);
export const $$ = (s, root = document) => [...root.querySelectorAll(s)];
export const esc = (s) => String(s ?? "").replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
export const short = (s, n = 10) => (s && s.length > n + 1 ? `${s.slice(0, n)}…` : s ?? "");
export const fmt = (n) => Number(n).toLocaleString();
export const kb = (n) => (n > 1e6 ? `${(n / 1e6).toFixed(2)} MB` : `${(n / 1000).toFixed(1)} KB`);
export const reduced = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
export const wait = (ms) => new Promise((r) => setTimeout(r, reduced() ? 0 : ms));

/** A stable hue from any string, so a chunk keeps its color across views and nodes. */
export function hueOf(s) {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 16777619);
  return (h >>> 0) % 360;
}

export const S = {
  state: null,
  node: "db0",
  books: [],
  cur: null,
  book: null,
  chapter: 0,
  sel: null,
  lastDiff: null,
  tint: true,
};

export async function api(path, opts = {}) {
  const init = { method: opts.method ?? (opts.body ? "POST" : "GET") };
  if (opts.body) {
    init.headers = { "content-type": "application/json" };
    init.body = JSON.stringify(opts.body);
  }
  const res = await fetch(path, init);
  const data = await res.json().catch(() => ({ error: `HTTP ${res.status}` }));
  if (!res.ok || data?.error) {
    // The server says why in `code`; carrying it lets a view explain a case instead of printing the raw message.
    const err = new Error(data?.error ?? `HTTP ${res.status}`);
    if (data?.code) err.code = data.code;
    throw err;
  }
  return data;
}

let tt;
export function toast(m, ms = 4200) {
  $(".toast")?.remove();
  const d = document.createElement("div");
  d.className = "toast";
  d.setAttribute("role", "status");
  d.textContent = m;
  document.body.appendChild(d);
  clearTimeout(tt);
  tt = setTimeout(() => d.remove(), ms);
}

export const busy = (msg) => `<div class="busy"><span class="spin"></span>${esc(msg)}</div>`;
export const errBox = (e) => `<div class="err">${esc(e.message ?? e)}</div>`;

/** A tiny GraphQL highlighter for the query panels. */
export function hl(gql) {
  return esc(gql)
    .replace(/\b(query|mutation|type)\b/g, '<span class="k">$1</span>')
    .replace(/@(chunk|embedding|index|explain)\b|\b(filter|order|limit|offset|docID|SIMILARITY)\b/g, '<span class="f">$&</span>')
    .replace(/(&quot;[^&]*?&quot;)/g, '<span class="c">$1</span>');
}

const views = {};
export function registerView(name, render) {
  views[name] = render;
}
export function currentView() {
  return $("#tabs [aria-selected=true]")?.dataset.v ?? "library";
}
export function show(v) {
  $$("#tabs button").forEach((b) => b.setAttribute("aria-selected", String(b.dataset.v === v)));
  $$(".view").forEach((s) => (s.hidden = s.id !== `v-${v}`));
  try {
    localStorage.setItem("cl-tab", v);
  } catch {}
  views[v]?.();
}

/** Paragraphs with their offsets in the body; `# ` lines are headings. */
export function paragraphs(body) {
  const out = [];
  const re = /\n[ \t]*\n/g;
  let start = 0;
  let m;
  const push = (end) => {
    const raw = body.slice(start, end);
    const lead = raw.length - raw.trimStart().length;
    const text = raw.trim();
    if (text) out.push({ i: out.length, start: start + lead, end: start + lead + text.length, text, heading: /^#{1,6}\s/.test(text) });
  };
  while ((m = re.exec(body))) {
    push(m.index);
    start = m.index + m[0].length;
  }
  push(body.length);
  return out;
}

/** Places each chunk in the body by matching its text, since the database stores no position. */
export function placeChunks(body, chunks) {
  const K = 16;
  const byPrefix = new Map();
  const shortOnes = [];
  for (const c of chunks) {
    if (c.text.length < K) shortOnes.push(c);
    else {
      const k = c.text.slice(0, K);
      if (!byPrefix.has(k)) byPrefix.set(k, []);
      byPrefix.get(k).push(c);
    }
  }
  const ranges = [];
  const gaps = [];
  const placed = new Set();
  let pos = 0;
  const hitAt = (p) => {
    let hit = null;
    for (const c of [...(byPrefix.get(body.slice(p, p + K)) ?? []), ...shortOnes]) {
      if (body.startsWith(c.text, p) && (!hit || c.text.length > hit.text.length)) hit = c;
    }
    return hit;
  };
  while (pos < body.length) {
    const hit = hitAt(pos);
    if (hit && hit.text.length) {
      ranges.push({ start: pos, end: pos + hit.text.length, c: hit });
      placed.add(hit._docID);
      pos += hit.text.length;
      continue;
    }
    let next = body.length;
    for (const c of chunks) {
      if (placed.has(c._docID) || !c.text) continue;
      const i = body.indexOf(c.text, pos + 1);
      if (i >= 0 && i < next) next = i;
    }
    gaps.push({ start: pos, end: next });
    pos = next;
  }
  ranges.forEach((r, i) => (r.ci = i));
  const unplaced = chunks.filter((c) => !placed.has(c._docID));
  return { ranges, gaps, unplaced };
}

export function chaptersOf(paras) {
  const out = [];
  let cur = null;
  for (const p of paras) {
    if (p.heading || !cur) {
      cur = { title: p.heading ? p.text.replace(/^#+\s*/, "") : "Opening", from: p.i, to: p.i };
      out.push(cur);
    } else cur.to = p.i;
  }
  // A text with no headings is paged so the reader stays light.
  if (out.length === 1 && paras.length > 60) {
    out.length = 0;
    for (let i = 0; i < paras.length; i += 40) out.push({ title: `Part ${out.length + 1}`, from: i, to: Math.min(paras.length, i + 40) - 1, synthetic: true });
  }
  for (const ch of out) {
    ch.start = paras[ch.from].start;
    ch.end = paras[ch.to].end;
  }
  return out;
}

/** The book with paragraphs, placed chunks and chapters worked out once. */
export function layoutBook(book) {
  const paras = paragraphs(book.body ?? "");
  const placed = placeChunks(book.body ?? "", book.chunks);
  const chapters = chaptersOf(paras);
  for (const ch of chapters) {
    ch.chunks = placed.ranges.filter((r) => r.end > ch.start && r.start < ch.end).map((r) => r.ci);
  }
  return { paras, ...placed, chapters };
}

export function chapterAt(layout, offset) {
  return layout.chapters.findIndex((ch) => offset >= ch.start && offset <= ch.end + 2);
}

export function fly(fromEl, toEl, color) {
  return new Promise((res) => {
    if (!fromEl || !toEl || reduced()) return res();
    const a = fromEl.getBoundingClientRect();
    const b = toEl.getBoundingClientRect();
    const p = document.createElement("div");
    p.className = "packet";
    if (color) p.style.background = color;
    p.style.left = `${a.left + a.width / 2 - 7}px`;
    p.style.top = `${a.top + 40}px`;
    document.body.appendChild(p);
    requestAnimationFrame(() => (p.style.transform = `translate(${b.left + b.width / 2 - a.left - a.width / 2}px,${b.top - a.top}px)`));
    setTimeout(() => {
      p.remove();
      res();
    }, 880);
  });
}
