import { $, S, api, currentView, esc, show } from "./core.js";
import { initLibrary } from "./library.js";
import { initBook } from "./book.js";
import { initCollections } from "./collections.js";
import { initSearch } from "./search.js";
import { initNodes } from "./nodes.js";
import { initStorage } from "./storage.js";

async function refreshState() {
  S.state = await api("/api/state");
  const sel = $("#node-sel");
  if (!S.state.nodes.some((n) => n.name === S.node)) S.node = "db0";
  sel.innerHTML = S.state.nodes.map((n) => `<option value="${n.name}" ${n.name === S.node ? "selected" : ""}>${n.name} · :${n.port}</option>`).join("");
  $("#mc-pill").textContent = `maxChars ${S.state.maxChars}`;
  const e = S.state.embedding;
  $("#emb-pill").className = `pill ${e.ok ? "keep" : "gone"}`;
  $("#emb-pill").textContent = e.ok ? `${e.model} · ${e.dimensions}-d` : "no embeddings";
  const banner = $("#emb-banner");
  banner.hidden = e.ok;
  banner.innerHTML = e.ok ? "" : `<div><b>Search is off.</b> <span class="muted">${esc(e.reason)} The schema was added without <code>@embedding</code>, so everything else works. Restart the demo once Ollama is up.</span></div>`;
}

$("#tabs").addEventListener("click", (e) => {
  const b = e.target.closest("button[data-v]");
  if (b) show(b.dataset.v);
});
$("#node-sel").addEventListener("change", (e) => {
  S.node = e.target.value;
  S.cur = null;
  S.book = null;
  S.lastDiff = null;
  show(currentView());
});

(async () => {
  try {
    await refreshState();
  } catch (e) {
    document.querySelector(".shell").insertAdjacentHTML("beforeend", `<div class="banner warn">The demo server is not answering: ${esc(e.message)}</div>`);
    return;
  }
  initLibrary();
  initBook();
  initCollections();
  initSearch();
  initNodes(refreshState);
  initStorage();
  let tab = "library";
  try {
    tab = localStorage.getItem("cl-tab") || "library";
  } catch {}
  show(["library", "book", "collections", "search", "nodes", "storage"].includes(tab) ? tab : "library");
})();
