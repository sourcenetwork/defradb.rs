// Adding books: the dialog (file upload or Gutenberg classics), the queue of uploads in a tray, and the drop veil.
import { esc, fmt, kb, toast } from "../js/core.js";
import { call, calm, getNode, getState } from "./store.js";

// The catalogue the server reports, with the ids from the explorer's dialog as a fallback.
const FALLBACK = [
  { id: 1952, title: "The Yellow Wallpaper", author: "Charlotte Perkins Gilman", size: "50 KB" },
  { id: 5200, title: "Metamorphosis", author: "Franz Kafka", size: "140 KB" },
  { id: 11, title: "Alice's Adventures in Wonderland", author: "Lewis Carroll", size: "170 KB" },
  { id: 46, title: "A Christmas Carol", author: "Charles Dickens", size: "180 KB" },
  { id: 84, title: "Frankenstein", author: "Mary Shelley", size: "440 KB" },
  { id: 1661, title: "The Adventures of Sherlock Holmes", author: "Arthur Conan Doyle", size: "600 KB" },
  { id: 1342, title: "Pride and Prejudice", author: "Jane Austen", size: "750 KB" },
  { id: 2701, title: "Moby-Dick", author: "Herman Melville", size: "1.2 MB" },
  { id: 2600, title: "War and Peace", author: "Leo Tolstoy", size: "3.2 MB" },
];
const ACCEPT = [".txt", ".md", ".html", ".htm", ".epub"];
const MAX_BYTES = 64 * 1024 * 1024;
const POLL_MS = 2000;

/** The queue is module state, so leaving the page keeps the uploads and their rows. */
const queue = [];
let running = false;
let onChange = () => {};

/* ---------- status text ---------- */

/** The line one queued book shows; the tray and the tests read the same function. */
export function statusText(job) {
  switch (job?.state) {
    case "waiting":
      return "Waiting…";
    case "uploading": {
      const pct = job.total ? Math.min(100, Math.round((job.loaded / job.total) * 100)) : null;
      return pct == null ? `Uploading ${kb(job.loaded ?? 0)}` : `Uploading ${pct}% · ${kb(job.loaded)} of ${kb(job.total)}`;
    }
    case "saving":
      return "Saving the file on the server…";
    case "cutting":
      return "Cutting the book into passages…";
    case "cut":
      return `Cut into ${fmt(job.chunks ?? 0)} passages by the database`;
    case "embedding":
      return `Embedding ${fmt(Math.max(0, (job.chunks ?? 0) - (job.waiting ?? 0)))} of ${fmt(job.chunks ?? 0)} passages`;
    case "ready":
      return "Ready";
    case "failed":
      return job.error || "Something went wrong.";
    default:
      return "";
  }
}

/** The bar's width in percent: real bytes while uploading, then a share of the passages that have vectors. */
export function progressPct(job) {
  switch (job?.state) {
    case "uploading":
      return job.total ? Math.min(99, Math.max(2, (job.loaded / job.total) * 100)) : 4;
    case "saving":
      return 100;
    case "cutting":
      return Math.min(58, 14 + (job.cuttingTicks ?? 0) * 8);
    case "cut":
    case "embedding":
      return job.chunks ? 60 + Math.min(38, Math.max(0, 1 - (job.waiting ?? 0) / job.chunks) * 38) : 60;
    case "ready":
      return 100;
    default:
      return 0;
  }
}

const moving = (job) => job.state === "waiting" || job.state === "uploading" || job.state === "saving" || job.state === "cutting" || job.state === "cut" || job.state === "embedding";

/** "3 books on the way · 1 failed · 4 in all". */
export function queueSummary(jobs) {
  const list = [...(jobs ?? [])];
  if (!list.length) return "";
  if (list.every((j) => j.state === "ready")) return list.length === 1 ? "1 book added" : `All ${list.length} books added`;
  const left = list.filter(moving).length;
  const failed = list.filter((j) => j.state === "failed").length;
  const parts = [];
  if (left) parts.push(`${left} ${left === 1 ? "book" : "books"} on the way`);
  if (failed) parts.push(`${failed} failed`);
  return [...parts, `${list.length} in all`].join(" · ");
}

export const extOf = (name) => `.${(String(name ?? "").split(".").pop() ?? "").toLowerCase()}`;

/* ---------- the dialog ---------- */

export function initUpload(opts = {}) {
  onChange = opts.onChange ?? onChange;
  wireDropVeil();
  paintTray();
}

/** `which` is "files" or "gut", so the empty state's buttons can land on the right tab. */
export function openAddDialog(which = "files") {
  const dlg = document.getElementById("add-dlg");
  if (!dlg) return;
  fillClassics();
  showTab(which);
  dlg.showModal();
  document.getElementById(which === "gut" ? "add-tab-gut" : "add-pick")?.focus();
}

function showTab(which) {
  document.querySelectorAll('#add-dlg [role="tab"]').forEach((b) => b.setAttribute("aria-selected", String(b.id === `add-tab-${which}`)));
  const files = document.getElementById("add-panel-files");
  const gut = document.getElementById("add-panel-gut");
  if (files) files.hidden = which !== "files";
  if (gut) gut.hidden = which !== "gut";
}

export function addDialog() {
  const dlg = document.createElement("dialog");
  dlg.id = "add-dlg";
  dlg.setAttribute("aria-labelledby", "add-h");
  dlg.innerHTML = `
    <div class="dlg-head">
      <h3 id="add-h">Add books</h3>
      <button class="ghost" type="button" data-close aria-label="Close">✕</button>
    </div>
    <div class="dlg-body">
      <div class="tabs" role="tablist" aria-label="Where the book comes from">
        <button role="tab" id="add-tab-files" aria-selected="true" aria-controls="add-panel-files">Upload files</button>
        <button role="tab" id="add-tab-gut" aria-selected="false" aria-controls="add-panel-gut">Browse classics</button>
      </div>
      <div id="add-panel-files" role="tabpanel" aria-labelledby="add-tab-files">
        <div class="drop" id="add-drop" tabindex="0" role="button" aria-describedby="add-drop-note">
          <div class="big">Drop your books here</div>
          <div class="small">TXT, Markdown, HTML or EPUB · up to 64 MiB each · drop several at once</div>
          <button type="button" class="primary" id="add-pick">Choose files</button>
          <input type="file" id="add-input" multiple accept="${ACCEPT.join(",")}">
        </div>
        <p class="drop-note small muted" id="add-drop-note">The database cuts each book into passages and embeds them, so Ask can answer from what you add.</p>
      </div>
      <div id="add-panel-gut" role="tabpanel" aria-labelledby="add-tab-gut" hidden>
        <div class="classics" id="add-classics"></div>
      </div>
      <div class="small muted" id="add-status" role="status"></div>
    </div>
    <div class="dlg-foot"><button type="button" data-close>Done</button></div>`;
  document.body.append(dlg);

  document.getElementById("add-tab-files").addEventListener("click", () => showTab("files"));
  document.getElementById("add-tab-gut").addEventListener("click", () => showTab("gut"));
  dlg.querySelectorAll("[data-close]").forEach((b) => b.addEventListener("click", () => dlg.close()));

  const input = document.getElementById("add-input");
  const pick = () => input.click();
  document.getElementById("add-pick").addEventListener("click", pick);
  input.addEventListener("change", () => {
    addFiles([...input.files]);
    input.value = "";
  });
  const drop = document.getElementById("add-drop");
  drop.addEventListener("click", (e) => {
    if (!e.target.closest("#add-pick")) pick();
  });
  drop.addEventListener("keydown", (e) => {
    if (e.key !== "Enter" && e.key !== " ") return;
    e.preventDefault();
    pick();
  });
  drop.addEventListener("dragover", (e) => {
    e.preventDefault();
    drop.classList.add("over");
  });
  drop.addEventListener("dragleave", () => drop.classList.remove("over"));
  drop.addEventListener("drop", (e) => {
    e.preventDefault();
    drop.classList.remove("over");
    addFiles([...(e.dataTransfer?.files ?? [])]);
  });

  document.getElementById("add-classics").addEventListener("click", async (e) => {
    const b = e.target.closest("button[data-g]");
    if (!b) return;
    b.disabled = true;
    const st = document.getElementById("add-status");
    st.textContent = `Adding ${b.dataset.title}: downloading and cutting it into passages…`;
    try {
      const r = await call("/books", { body: { gutenberg: Number(b.dataset.g) } });
      st.textContent = "";
      toast(`Added "${r.title}"`);
      onChange();
    } catch (err) {
      st.textContent = calm(err);
      b.disabled = false;
    }
  });
  return dlg;
}

async function fillClassics() {
  const box = document.getElementById("add-classics");
  if (!box) return;
  box.innerHTML = `<div class="busy"><span class="spin"></span>Reading the catalogue…</div>`;
  let list = FALLBACK;
  try {
    const s = await getState();
    if (Array.isArray(s?.catalog) && s.catalog.length) list = s.catalog;
  } catch {}
  box.innerHTML = list
    .map(
      (g) => `<button type="button" class="classic" data-g="${esc(g.id)}" data-title="${esc(g.title)}">
        <span><b>${esc(g.title)}</b><br><span class="small muted">${esc(g.author ?? "")}</span></span>
        <span class="size">${esc(g.size ?? "")}</span></button>`,
    )
    .join("");
}

/* ---------- the queue ---------- */

export function addFiles(files) {
  let took = 0;
  for (const f of [...(files ?? [])]) {
    if (!f || typeof f.name !== "string") continue;
    queue.push(freshJob(f));
    took += 1;
  }
  if (!took) return;
  document.getElementById("add-dlg")?.close();
  paintTray();
  startQueue();
}

function freshJob(file) {
  return {
    id: `job-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`,
    name: file.name,
    size: Number(file.size) || 0,
    file,
    state: "waiting",
    error: "",
    loaded: 0,
    total: 0,
    chunks: 0,
    waiting: 0,
    cuttingTicks: 0,
    docID: "",
  };
}

async function runQueue() {
  const done = new Set();
  for (let job = nextToUpload(queue); job && !done.has(job); job = nextToUpload(queue)) {
    done.add(job);
    await uploadOne(job);
  }
  running = false;
  paintTray();
}

/** One uploader at a time; a file dropped mid-run still joins the same line. */
function startQueue() {
  if (running) return;
  running = true;
  void runQueue();
}

/** The row the queue is on: the first one still waiting, in the order the files were dropped. */
export function nextToUpload(jobs) {
  return (jobs ?? []).find((j) => j.state === "waiting") ?? null;
}

/** A failed row goes to the back of the line, so one bad file never holds up the rest. */
export function requeue(jobs, id) {
  const list = [...(jobs ?? [])];
  const i = list.findIndex((j) => j.id === id);
  if (i < 0) return jobs;
  const [old] = list.splice(i, 1);
  list.push({ ...old, state: "waiting", error: "", loaded: 0, total: 0, chunks: 0, waiting: 0, cuttingTicks: 0, docID: "" });
  return list;
}

export function retryJob(id) {
  const next = requeue(queue, id);
  if (next === queue) return;
  queue.splice(0, queue.length, ...next);
  paintTray();
  startQueue();
}

function fail(job, message) {
  job.state = "failed";
  job.error = message;
  paintTray();
}

function uploadOne(job) {
  return new Promise((resolve) => {
    const ext = extOf(job.name);
    if (!ACCEPT.includes(ext)) {
      fail(job, `${ext} is not a book Folio can read. Try TXT, Markdown, HTML or EPUB.`);
      return resolve();
    }
    if (job.size > MAX_BYTES) {
      fail(job, "This file is larger than 64 MiB.");
      return resolve();
    }
    job.state = "uploading";
    job.loaded = 0;
    job.total = job.size;
    paintTray();

    const xhr = new XMLHttpRequest();
    xhr.open("POST", `/api/${encodeURIComponent(getNode())}/upload`);
    xhr.setRequestHeader("x-filename", encodeURIComponent(job.name));
    xhr.setRequestHeader("content-type", job.file.type || "application/octet-stream");

    let ticker = null;
    const stopTicker = () => {
      if (ticker) clearInterval(ticker);
      ticker = null;
    };

    xhr.upload.addEventListener("progress", (e) => {
      job.loaded = e.loaded;
      if (e.lengthComputable) job.total = e.total;
      paintRow(job);
    });
    xhr.upload.addEventListener("load", () => {
      job.loaded = job.size;
      job.total = job.size;
      job.state = "saving";
      paintTray();
      ticker = setInterval(() => {
        if (job.state === "saving") job.state = "cutting";
        if (job.state !== "cutting") return;
        job.cuttingTicks = (job.cuttingTicks ?? 0) + 1;
        paintRow(job);
      }, 700);
    });
    xhr.addEventListener("error", () => {
      stopTicker();
      fail(job, "The connection dropped. Is the server still running?");
      resolve();
    });
    xhr.addEventListener("abort", () => {
      stopTicker();
      fail(job, "The upload was stopped.");
      resolve();
    });
    xhr.addEventListener("load", () => {
      stopTicker();
      let data = {};
      try {
        data = JSON.parse(xhr.responseText || "{}");
      } catch {}
      if (xhr.status >= 200 && xhr.status < 300 && !data.error) {
        job.docID = data.docID ?? "";
        job.chunks = Number(data.chunks) || 0;
        job.waiting = 0;
        job.title = data.title ?? job.name;
        job.state = "cut";
        paintTray();
        toast(`"${job.title}" is on your shelf`);
        try {
          onChange();
        } catch {}
        void followEmbedding(job).then(resolve);
        return;
      }
      if (xhr.status === 409) fail(job, data.error || "This book was deleted before and its ID is retired; try again.");
      else if (!xhr.status) fail(job, "The server did not answer. Is it still running?");
      else fail(job, data.error || `The server said no (HTTP ${xhr.status}).`);
      resolve();
    });
    xhr.send(job.file);
});
}

/** Polls the books list every 2 s until every passage of this book has a vector. */
async function followEmbedding(job) {
  await new Promise((r) => setTimeout(r, 600));
  let misses = 0;
  for (let tries = 0; tries < 3000 && moving(job); tries++) {
    try {
      const books = await call("/books");
      const b = Array.isArray(books) ? books.find((x) => x.docID === job.docID) : null;
      if (b) {
        misses = 0;
        job.chunks = Number(b.chunks) || job.chunks;
        job.waiting = Number(b.unembedded) || 0;
        job.title = b.title || job.title;
        if (!job.waiting) return settle(job);
        job.state = job.waiting < job.chunks ? "embedding" : "cut";
        paintRow(job);
      } else if (++misses > 5) {
        return settle(job);
      }
    } catch {}
    await new Promise((r) => setTimeout(r, POLL_MS));
  }
}

function settle(job) {
  job.state = "ready";
  job.waiting = 0;
  paintTray();
  try {
    onChange();
  } catch {}
}

/* ---------- the tray ---------- */

const rowOf = (id) => document.querySelector(`#upload-tray [data-job="${CSS.escape(id)}"]`);

function trayEl() {
  const have = document.getElementById("upload-tray");
  if (have) return have;
  const tray = document.createElement("div");
  tray.id = "upload-tray";
  tray.className = "tray up-tray";
  tray.setAttribute("aria-live", "polite");
  tray.addEventListener("click", (e) => {
    const btn = e.target.closest("button[data-retry]");
    if (btn) retryJob(btn.dataset.retry);
  });
  document.body.append(tray);
  return tray;
}

function rowEl(job) {
  const el = document.createElement("div");
  el.className = "tray-row up-row";
  el.dataset.job = job.id;
  el.innerHTML = `<div class="up-top">
      <div class="name" title="${esc(job.name)}">${esc(job.name)}</div>
      <div class="up-tag" data-tag hidden></div>
    </div>
    <div class="bar"><i></i></div>
    <div class="state" role="status"></div>
    <div class="up-foot" data-extra hidden></div>`;
  return el;
}

function paintRow(job) {
  const row = rowOf(job.id);
  if (!row) return paintTray();
  const text = statusText(job);
  const state = row.querySelector(".state");
  if (state.textContent !== text) state.textContent = text;
  row.querySelector(".bar > i").style.width = `${Math.max(2, Math.round(progressPct(job)))}%`;
  row.classList.toggle("failed", job.state === "failed");
  row.classList.toggle("ready", job.state === "ready");
  row.classList.toggle("live", moving(job));
  const tag = row.querySelector("[data-tag]");
  const label = job.state === "failed" ? "Failed" : job.state === "ready" ? "✓" : "";
  if (tag.textContent !== label) tag.textContent = label;
  tag.hidden = !label;
  const extra = row.querySelector("[data-extra]");
  const links = [];
  if (job.state === "ready" && job.docID) {
    links.push(`<a class="pill acc" href="#/read/${encodeURIComponent(job.docID)}">Open</a>`);
    links.push(`<a class="pill" href="#/book/${encodeURIComponent(job.docID)}">Details</a>`);
  }
  if (job.state === "failed") links.push(`<button type="button" class="up-retry" data-retry="${esc(job.id)}">Retry</button>`);
  const html = links.join("");
  if (extra.innerHTML !== html) extra.innerHTML = html;
  extra.hidden = !html;
}

function paintTray() {
  if (!queue.length && !document.getElementById("upload-tray")) return;
  const tray = trayEl();
  const known = new Set(queue.map((j) => j.id));
  for (const el of [...tray.querySelectorAll("[data-job]")]) if (!known.has(el.dataset.job)) el.remove();
  const head = tray.querySelector(".up-head");
  if (!queue.length) {
    tray.remove();
    return;
  }
  const summary = queueSummary(queue);
  const settled = queue.every((j) => !moving(j));
  let bar = head;
  if (!bar) {
    bar = document.createElement("div");
    bar.className = "up-head";
    tray.prepend(bar);
  }
  bar.innerHTML = `<span class="up-sum">${esc(summary)}</span>
    <span class="up-head-btns">
      <button type="button" class="up-min" aria-expanded="${tray.classList.contains("collapsed") ? "false" : "true"}">${tray.classList.contains("collapsed") ? "Show" : "Hide"}</button>
      ${settled ? `<button type="button" class="up-clear">Clear</button>` : ""}
    </span>`;
  bar.querySelector(".up-min").addEventListener("click", () => {
    tray.classList.toggle("collapsed");
    paintTray();
  });
  bar.querySelector(".up-clear")?.addEventListener("click", () => {
    queue.length = 0;
    paintTray();
  });

  for (const job of queue) {
    if (!rowOf(job.id)) tray.append(rowEl(job));
    paintRow(job);
  }
  const shown = [...tray.querySelectorAll("[data-job]")].map((el) => el.dataset.job);
  const wanted = queue.map((j) => j.id);
  if (shown.join("\u0000") !== wanted.join("\u0000")) for (const id of wanted) tray.append(rowOf(id));
}

/* ---------- the drop veil ---------- */

let veilWired = false;

function wireDropVeil() {
  const veil = document.getElementById("drop-veil");
  if (!veil || veilWired) return;
  veilWired = true;
  let depth = 0;
  const hasFiles = (e) => [...(e.dataTransfer?.types ?? [])].includes("Files");
  const hide = () => {
    depth = 0;
    veil.hidden = true;
  };
  window.addEventListener("dragenter", (e) => {
    if (!hasFiles(e) || !document.body.classList.contains("home") || document.querySelector("dialog[open]")) return;
    depth += 1;
    veil.hidden = false;
  });
  window.addEventListener("dragover", (e) => {
    if (hasFiles(e) && document.body.classList.contains("home")) e.preventDefault();
  });
  window.addEventListener("dragleave", () => {
    depth = Math.max(0, depth - 1);
    if (!depth) veil.hidden = true;
  });
  window.addEventListener("drop", (e) => {
    // the dialog takes its own drops
    if (!hasFiles(e) || !document.body.classList.contains("home") || document.querySelector("dialog[open]")) return;
    e.preventDefault();
    const files = e.dataTransfer?.files;
    hide();
    if (files?.length) addFiles([...files]);
  });
}

if (typeof document !== "undefined") queueMicrotask(wireDropVeil);
