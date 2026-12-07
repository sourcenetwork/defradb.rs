import { $, api, busy, errBox, esc, fmt, registerView } from "./core.js";

const STORES = [
  ["blockstore", "Blockstore", "the commit history: every version of every field, as blocks", "var(--accent)"],
  ["datastore", "Datastore", "the current document values, plus indexes", "var(--keep)"],
  ["headstore", "Headstore", "the DAG heads: where each document's history ends now", "var(--new)"],
  ["systemstore", "Systemstore", "schema and index metadata", "var(--mute)"],
];
const PARTS = [
  ["documents", "documents", "var(--keep)"],
  ["versions", "versions", "var(--new)"],
  ["indexes", "indexes", "hsl(35 80% 50%)"],
  ["blocks", "blocks", "var(--accent)"],
];

let loaded = false;
let running = false;

/** A run that has written nothing yet has no db0 folder; say where it looked instead of echoing ENOENT. */
function emptyStore(e) {
  if (e?.code !== "no-data-folder") return null;
  return `<div class="banner"><div><b>There is no data folder to read yet.</b> <span class="muted">${esc(e.message)}</span></div></div>`;
}

const bytes = (n) => {
  n = Number(n) || 0;
  if (n >= 1e6) return `${(n / 1e6).toFixed(2)} MB`;
  if (n >= 1e3) return `${(n / 1e3).toFixed(1)} KB`;
  return `${fmt(n)} B`;
};
const size = (o) => (o?.key_bytes ?? 0) + (o?.value_bytes ?? 0);

function bar(parts, total) {
  return `<div class="sbar">${parts
    .filter((p) => p.n > 0)
    .map((p) => `<i style="width:${(100 * p.n) / (total || 1)}%;background:${p.color}" title="${esc(p.label)}: ${bytes(p.n)}"></i>`)
    .join("")}</div>`;
}

function legend(parts, total) {
  return `<div class="slegend">${parts
    .map(
      (p) => `<div class="sl"><span class="sw" style="background:${p.color}"></span><div><b>${esc(p.label)}</b> <span class="mono">${bytes(p.n)}</span> <span class="small muted">${total ? Math.round((100 * p.n) / total) : 0}%</span>${
        p.note ? `<div class="small muted">${esc(p.note)}</div>` : ""
      }</div></div>`,
    )
    .join("")}</div>`;
}

function totals(st) {
  const total = size(st.total);
  const parts = STORES.map(([k, label, note, color]) => ({ label, note, color, n: size(st.stores?.[k]) }));
  return `<div class="card"><div class="card-h"><h3>Everything on disk</h3><span class="pill acc">${fmt(st.total?.keys ?? 0)} keys</span></div><div class="card-b" style="display:grid;gap:12px">
    <div class="stats"><div class="stat"><b>${bytes(total)}</b><span>keys + values</span></div><div class="stat"><b>${fmt(st.total?.keys ?? 0)}</b><span>keys</span></div><div class="stat"><b>${bytes(st.total?.key_bytes)}</b><span>in keys</span></div><div class="stat"><b>${bytes(st.total?.value_bytes)}</b><span>in values</span></div></div>
    ${bar(parts, total)}${legend(parts, total)}</div></div>`;
}

function collection(c, counts) {
  const name = c.names?.[0] ?? "(unnamed)";
  const kinds = c.datastore_by_kind ?? {};
  const sizes = {
    documents: size(kinds.documents),
    versions: size(kinds.versions),
    indexes: size(kinds.indexes ?? c.indexes),
    blocks: size(c.blocks),
  };
  const sum = Object.values(sizes).reduce((a, b) => a + b, 0);
  const inDatastore = sizes.documents + sizes.versions + (kinds.indexes ? sizes.indexes : 0);
  const other = Math.max(0, size(c.datastore) - inDatastore);
  const total = sum + other;
  const parts = PARTS.map(([k, label, color]) => ({ label, color, n: sizes[k] }));
  if (other > 0) parts.push({ label: "other", color: "var(--mute)", n: other });
  const fields = Object.entries(c.fields ?? {}).sort((a, b) => size(b[1].blocks) - size(a[1].blocks));
  const count = counts[name];
  let cost = "";
  if (count !== undefined) {
    const vec = c.fields?.body_v ? size(c.fields.body_v.blocks) : 0;
    cost = count
      ? `<div class="banner ok"><div><b>One chunk costs about ${bytes(total / count)}.</b> <span class="muted">${bytes(total)} over ${fmt(count)} chunks.${
          vec ? ` The embedding (<code>body_v</code> blocks) is ${bytes(vec / count)} of it, ${Math.round((100 * vec) / (total || 1))}%; the text and the other fields are the rest.` : ""
        }</span></div></div>`
      : `<div class="banner"><div><span class="muted">No chunks in ${esc(name)} yet.</span></div></div>`;
  }
  const rows = fields
    .map(([f, v]) => `<tr><td class="mono">${esc(f)}</td><td class="mono">${bytes(size(v.blocks))}</td><td class="mono">${fmt(v.documents ?? 0)}</td><td class="mono">${fmt(v.versions ?? 0)}</td><td class="mono">${fmt(v.max_versions_per_document ?? 0)}</td></tr>`)
    .join("");
  return `<div class="card"><div class="card-h"><h3>${esc(name)}</h3><span class="pill new">${bytes(total)}</span></div><div class="card-b" style="display:grid;gap:12px">
    ${cost}${bar(parts, total)}${legend(parts, total)}
    <div class="tbl-wrap"><table class="plain"><thead><tr><th>field</th><th>block bytes</th><th>documents</th><th>versions</th><th>max versions per doc</th></tr></thead><tbody>${rows}</tbody></table></div></div></div>`;
}

async function snapshot() {
  if (running) return;
  running = true;
  $("#st-go").disabled = true;
  $("#st-out").innerHTML = busy("Copying db0 and reading it offline…");
  try {
    const d = await api("/api/storage");
    const cols = Object.values(d.stats?.collections ?? {}).filter((c) => c.names?.length);
    $("#st-when").textContent = `${new Date(d.takenAt).toLocaleTimeString()} · ${d.ms} ms`;
    $("#st-when").title = d.dataDir ?? "";
    $("#st-out").innerHTML = `<div style="display:grid;gap:14px">${totals(d.stats)}${cols.map((c) => collection(c, d.chunkCounts ?? {})).join("")}</div>`;
    loaded = true;
  } catch (e) {
    $("#st-out").innerHTML = emptyStore(e) ?? errBox(e);
  } finally {
    running = false;
    $("#st-go").disabled = false;
  }
}

export function initStorage() {
  registerView("storage", () => {
    if (!loaded) snapshot();
  });
  $("#st-go").addEventListener("click", snapshot);
}
