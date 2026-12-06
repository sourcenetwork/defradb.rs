// Adding books: the dialog (file upload or Gutenberg classics), per-file XHR progress in a tray, and the drop veil.
import { esc, fmt, toast } from "../js/core.js";
import { call, calm, getState, getNode } from "./store.js";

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

let onChange = () => {};
let queue = Promise.resolve(); // files upload one at a time, in the order they were dropped

export function initUpload(opts = {}) {
  onChange = opts.onChange ?? onChange;
  wireDropVeil();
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

/* ---------- the dialog ---------- */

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
        <div class="drop" id="add-drop">
          <div class="big">Drop your books here</div>
          <div class="small">TXT, Markdown, HTML or EPUB · up to 64 MiB each</div>
          <button type="button" class="primary" id="add-pick">Choose files</button>
          <input type="file" id="add-input" multiple accept="${ACCEPT.join(",")}">
        </div>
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
  document.getElementById("add-pick").addEventListener("click", () => input.click());
  input.addEventListener("change", () => {
    addFiles([...input.files]);
    input.value = "";
  });
  const drop = document.getElementById("add-drop");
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

/* ---------- uploads ---------- */

export function addFiles(files) {
  const ok = [...files].filter((f) => f && f.size >= 0);
  if (!ok.length) return;
  document.getElementById("add-dlg")?.close();
  let tray = document.getElementById("tray");
  if (!tray) {
    tray = document.createElement("div");
    tray.id = "tray";
    tray.className = "tray";
    tray.setAttribute("aria-live", "polite");
    document.body.append(tray);
  }
  for (const f of ok) {
    const row = fileRow(f.name);
    tray.append(row.el);
    queue = queue.then(() => uploadOne(f, row)).then(() => onChange()).catch(() => {});
  }
}

function fileRow(name) {
  const el = document.createElement("div");
  el.className = "tray-row";
  el.innerHTML = `<div class="name">${esc(name)}</div>
    <div class="bar"><i style="width:0"></i></div>
    <div class="state">Uploading 0%</div>`;
  const bar = el.querySelector(".bar > i");
  const state = el.querySelector(".state");
  const say = (text, pct) => {
    state.textContent = text;
    if (pct != null) bar.style.width = `${Math.min(100, pct)}%`;
  };
  const done = (ok) => {
    bar.style.width = "100%";
    setTimeout(() => el.remove(), ok ? 2600 : 9000);
  };
  return { el, say, done };
}

function uploadOne(file, row) {
  return new Promise((resolve) => {
    const ext = `.${(file.name.split(".").pop() ?? "").toLowerCase()}`;
    if (!ACCEPT.includes(ext)) {
      row.el.classList.add("failed");
      row.say(`Unsupported file type: ${ext}`, 0);
      row.done(false);
      return resolve();
    }
    if (file.size > 64 * 1024 * 1024) {
      row.el.classList.add("failed");
      row.say("The file is larger than 64 MiB", 0);
      row.done(false);
      return resolve();
    }
    const xhr = new XMLHttpRequest();
    xhr.open("POST", `/api/${encodeURIComponent(getNode())}/upload`);
    xhr.setRequestHeader("x-filename", encodeURIComponent(file.name));
    xhr.upload.addEventListener("progress", (e) => {
      if (e.lengthComputable) row.say(`Uploading ${Math.round((e.loaded / e.total) * 100)}%`, (e.loaded / e.total) * 100);
    });
    xhr.upload.addEventListener("load", () => {
      row.say("Saving and cutting into passages…", 100);
    });
    xhr.addEventListener("error", () => {
      row.el.classList.add("failed");
      row.say("The connection dropped. Is the server still running?", 0);
      row.done(false);
      resolve();
    });
    xhr.addEventListener("load", () => {
      let data = {};
      try {
        data = JSON.parse(xhr.responseText || "{}");
      } catch {}
      if (xhr.status >= 200 && xhr.status < 300 && !data.error) {
        row.say(`Added · ${fmt(data.chunks ?? 0)} passages`, 100);
        row.done(true);
        toast(`"${data.title ?? file.name}" is on your shelf`);
      } else {
        row.el.classList.add("failed");
        row.say(data.error || `The server said no (HTTP ${xhr.status})`, 0);
        row.done(false);
      }
      resolve();
    });
    xhr.setRequestHeader("content-type", file.type || "application/octet-stream");
    xhr.send(file);
  });
}

/* ---------- the drop veil on the home page ---------- */

function wireDropVeil() {
  const veil = document.getElementById("drop-veil");
  if (!veil) return;
  let depth = 0;
  const hasFiles = (e) => [...(e.dataTransfer?.types ?? [])].includes("Files");
  const hide = () => {
    depth = 0;
    veil.hidden = true;
  };
  window.addEventListener("dragenter", (e) => {
    if (!hasFiles(e) || !document.body.classList.contains("home")) return;
    depth += 1;
    veil.hidden = false;
  });
  window.addEventListener("dragover", (e) => {
    if (hasFiles(e)) e.preventDefault();
  });
  window.addEventListener("dragleave", () => {
    depth = Math.max(0, depth - 1);
    if (!depth) veil.hidden = true;
  });
  window.addEventListener("drop", (e) => {
    // the dialog takes its own drops
    if (!document.body.classList.contains("home") || document.querySelector("dialog[open]")) return;
    e.preventDefault();
    const files = e.dataTransfer?.files;
    hide();
    if (files?.length) addFiles([...files]);
  });
}
