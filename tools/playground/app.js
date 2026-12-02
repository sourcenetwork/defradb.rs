const STORAGE = {
  mode: "defradb.playground.mode",
  endpoint: "defradb.playground.endpoint",
  schema: "defradb.playground.schema",
  query: "defradb.playground.query",
  variables: "defradb.playground.variables",
};

const EXAMPLE_SCHEMA = `type Book {
  title: String
  author: String
  year: Int
  rating: Float
  tags: [String!]
}`;

const EXAMPLE_QUERY = `mutation AddBooks {
  add_Book(input: [
    {title: "The Left Hand of Darkness", author: "Ursula K. Le Guin", year: 1969, rating: 4.8, tags: ["science fiction", "classic"]}
    {title: "Piranesi", author: "Susanna Clarke", year: 2020, rating: 4.5, tags: ["fantasy", "mystery"]}
  ]) {
    _docID
    title
    author
  }
}`;

const els = {
  modeButtons: [...document.querySelectorAll(".mode-button")],
  endpoint: document.querySelector("#endpoint"),
  connect: document.querySelector("#connect"),
  connectionState: document.querySelector("#connection-state"),
  connectionLabel: document.querySelector("#connection-label"),
  schemaEditor: document.querySelector("#schema-editor"),
  applySchema: document.querySelector("#apply-schema"),
  schemaStatus: document.querySelector("#schema-status"),
  loadExample: document.querySelector("#load-example"),
  collections: document.querySelector("#collections"),
  refreshCollections: document.querySelector("#refresh-collections"),
  queryEditor: document.querySelector("#query-editor"),
  variablesEditor: document.querySelector("#variables-editor"),
  queryPosition: document.querySelector("#query-position"),
  formatQuery: document.querySelector("#format-query"),
  runQuery: document.querySelector("#run-query"),
  result: document.querySelector("#result"),
  resultMeta: document.querySelector("#result-meta"),
  copyResult: document.querySelector("#copy-result"),
  history: document.querySelector("#history"),
  activity: document.querySelector("#activity-log"),
  clearActivity: document.querySelector("#clear-activity"),
  footerMode: document.querySelector("#footer-mode"),
  footerTarget: document.querySelector("#footer-target"),
  footerVersion: document.querySelector("#footer-version"),
  busy: document.querySelector("#busy-indicator"),
};

const state = {
  mode: localStorage.getItem(STORAGE.mode) || "remote",
  endpoint: localStorage.getItem(STORAGE.endpoint) || els.endpoint.value,
  wasmClient: null,
  wasmLoading: null,
  busy: false,
  lastResult: "",
  history: [],
};

function saveEditors() {
  try {
    localStorage.setItem(STORAGE.schema, els.schemaEditor.value);
    localStorage.setItem(STORAGE.query, els.queryEditor.value);
    localStorage.setItem(STORAGE.variables, els.variablesEditor.value);
  } catch (error) {
    log(`Could not save the editors: ${messageOf(error)}`, "error");
  }
}

function restoreEditors() {
  els.schemaEditor.value = localStorage.getItem(STORAGE.schema) || EXAMPLE_SCHEMA;
  els.queryEditor.value = localStorage.getItem(STORAGE.query) || EXAMPLE_QUERY;
  els.variablesEditor.value = localStorage.getItem(STORAGE.variables) || "{}";
  els.endpoint.value = state.endpoint;
}

function setConnection(kind, label) {
  els.connectionState.dataset.state = kind;
  els.connectionLabel.textContent = label;
}

function setBusy(busy, label = "Working") {
  state.busy = busy;
  els.busy.hidden = !busy;
  els.busy.textContent = label;
  els.runQuery.disabled = busy;
  els.applySchema.disabled = busy;
  els.connect.disabled = busy;
}

function now() {
  return new Date().toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

function log(message, kind = "info") {
  const item = document.createElement("li");
  item.className = "activity-entry";
  item.dataset.kind = kind;
  const time = document.createElement("time");
  time.textContent = now();
  const text = document.createElement("span");
  text.textContent = message;
  item.append(time, text);
  els.activity.prepend(item);
  while (els.activity.children.length > 40) els.activity.lastElementChild.remove();
}

function say(message, isError = false) {
  els.schemaStatus.textContent = message;
  els.schemaStatus.style.color = isError ? "var(--danger)" : "var(--muted)";
}

function modeLabel() {
  return state.mode === "wasm" ? "Browser WASM" : "Remote node";
}

function endpointBase(endpoint = els.endpoint.value) {
  let value = endpoint.trim();
  if (!value) value = "http://localhost:9181";
  if (!/^https?:\/\//i.test(value)) value = `http://${value}`;
  value = value.replace(/\/+$/, "");
  value = value.replace(/\/api\/v0\/graphql$/i, "");
  return value;
}

function graphQLEndpoint() {
  const raw = els.endpoint.value.trim();
  if (/\/api\/v0\/graphql$/i.test(raw)) return raw;
  return `${endpointBase(raw)}/api/v0/graphql`;
}

function updateChrome() {
  const wasm = state.mode === "wasm";
  for (const button of els.modeButtons) {
    const active = button.dataset.mode === state.mode;
    button.classList.toggle("is-active", active);
    button.setAttribute("aria-pressed", String(active));
  }
  els.endpoint.disabled = wasm;
  els.connect.textContent = wasm ? "Restart local DB" : "Connect";
  els.footerMode.textContent = `${modeLabel()} mode`;
  els.footerTarget.textContent = wasm ? "Origin Private File System" : endpointBase().replace(/^https?:\/\//, "");
  if (wasm && state.wasmClient) setConnection("online", "Local database ready");
  if (!wasm && !state.busy) setConnection("idle", "Not connected");
}

function selectedQuery() {
  const textarea = els.queryEditor;
  if (textarea.selectionStart !== textarea.selectionEnd) {
    const value = textarea.value.slice(textarea.selectionStart, textarea.selectionEnd).trim();
    if (value) return value;
  }
  return textarea.value.trim();
}

function updatePosition() {
  const before = els.queryEditor.value.slice(0, els.queryEditor.selectionStart);
  const lines = before.split("\n");
  els.queryPosition.textContent = `Ln ${lines.length}, Col ${lines.at(-1).length + 1}`;
}

function renderResult(value, error = false) {
  state.lastResult = typeof value === "string" ? value : JSON.stringify(value, null, 2);
  els.result.classList.toggle("is-error", error);
  els.result.replaceChildren();
  const pre = document.createElement("pre");
  pre.textContent = state.lastResult;
  els.result.append(pre);
}

function addHistory(query) {
  const compact = query.replace(/\s+/g, " ").slice(0, 96);
  const duplicate = state.history.findIndex((item) => item.query === query);
  if (duplicate >= 0) state.history.splice(duplicate, 1);
  state.history.unshift({ query, label: compact || "Untitled operation" });
  state.history = state.history.slice(0, 8);
  els.history.replaceChildren();
  for (const item of state.history) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "history-item";
    button.textContent = item.label;
    button.title = item.label;
    button.addEventListener("click", () => {
      els.queryEditor.value = item.query;
      updatePosition();
      saveEditors();
    });
    els.history.append(button);
  }
}

function parseVariables() {
  const value = els.variablesEditor.value.trim();
  if (!value) return null;
  return JSON.parse(value);
}

async function remoteJSON(path, options = {}) {
  const response = await fetch(`${endpointBase()}${path}`, options);
  const body = await response.text();
  if (!response.ok) throw new Error(body || `HTTP ${response.status}`);
  if (!body) return null;
  try { return JSON.parse(body); } catch { return body; }
}

async function connectRemote() {
  localStorage.setItem(STORAGE.endpoint, els.endpoint.value.trim());
  setBusy(true, "Connecting");
  setConnection("busy", "Connecting");
  try {
    await remoteJSON("/health-check");
    setConnection("online", "Node reachable");
    log(`Connected to ${endpointBase()}`, "success");
    await refreshCollections();
  } catch (error) {
    setConnection("error", "Connection failed");
    log(`Connection failed: ${messageOf(error)}`, "error");
  } finally {
    setBusy(false);
  }
}

// defra-wasm rejects with plain strings, not `Error`s.
function messageOf(error) {
  return error?.message ?? String(error);
}

// defra-wasm hands back JSON objects as `Map`s, which JSON.stringify writes as `{}`.
function plain(value) {
  if (value === undefined) return undefined;
  return JSON.parse(JSON.stringify(value, (_, item) => (item instanceof Map ? Object.fromEntries(item) : item)));
}

// The request has already committed when the OPFS flush runs, so a failed
// flush is reported on its own: the page shows data a reload would lose.
async function persistWasm(client = state.wasmClient) {
  if (!client) return;
  try {
    await client.persist();
  } catch (error) {
    log(`Could not save the browser database; a reload will lose recent changes: ${messageOf(error)}`, "error");
  }
}

async function loadWasm() {
  if (state.wasmClient) return state.wasmClient;
  if (state.wasmLoading) return state.wasmLoading;
  state.wasmLoading = (async () => {
    setConnection("busy", "Loading WASM");
    const module = await import("../../pkg/wasm/defra_wasm.js");
    await module.default();
    const client = await module.DefraClient.create({ dbName: "defradb-playground" });
    state.wasmClient = client;
    els.footerVersion.textContent = `defra-wasm ${module.version()}`;
    setConnection("online", "Local database ready");
    log("Opened the browser database", "success");
    const collections = await collectionsForWasm();
    if (!collections.length && els.schemaEditor.value.trim()) {
      await applyWasmSchema();
      renderCollections(await collectionsForWasm());
    } else {
      renderCollections(collections);
    }
    return client;
  })();
  try {
    return await state.wasmLoading;
  } finally {
    state.wasmLoading = null;
  }
}

async function restartWasm() {
  if (state.wasmClient) {
    await persistWasm();
    try {
      await state.wasmClient.close();
    } catch (error) {
      log(`Could not close the browser database: ${messageOf(error)}`, "error");
    }
  }
  state.wasmClient = null;
  await loadWasm();
}

async function collectionsForWasm() {
  if (!state.wasmClient) return [];
  const value = plain(await state.wasmClient.getCollections());
  return Array.isArray(value) ? value : [];
}

async function refreshCollections() {
  try {
    const collections = state.mode === "wasm"
      ? await collectionsForWasm()
      : await remoteJSON("/api/v0/collections");
    renderCollections(Array.isArray(collections) ? collections : []);
  } catch (error) {
    renderCollections([]);
    log(`Could not load collections: ${messageOf(error)}`, "error");
  }
}

function collectionName(item) {
  return item?.Name || item?.name || item?.collectionName || item?.CollectionName || String(item || "Unnamed");
}

function renderCollections(collections) {
  els.collections.replaceChildren();
  if (!collections.length) {
    const empty = document.createElement("li");
    empty.className = "empty-row";
    empty.textContent = "No collections loaded";
    els.collections.append(empty);
    return;
  }
  for (const collection of collections) {
    const name = collectionName(collection);
    const item = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    button.className = "collection-item";
    button.textContent = name;
    button.title = `Query ${name}`;
    button.addEventListener("click", () => {
      els.queryEditor.value = `query {\n  ${name} {\n    _docID\n  }\n}`;
      updatePosition();
      saveEditors();
      els.queryEditor.focus();
    });
    item.append(button);
    els.collections.append(item);
  }
}

async function applyRemoteSchema() {
  const sdl = els.schemaEditor.value.trim();
  if (!sdl) throw new Error("Schema is empty");
  await remoteJSON("/api/v0/collections", {
    method: "POST",
    headers: { "content-type": "text/plain" },
    body: sdl,
  });
}

async function applyWasmSchema() {
  const client = await loadWasm();
  const result = plain(await client.addCollection(els.schemaEditor.value.trim()));
  await persistWasm(client);
  return result;
}

async function applySchema() {
  if (state.busy) return;
  setBusy(true, "Applying schema");
  say("Applying...");
  const started = performance.now();
  try {
    if (state.mode === "wasm") await applyWasmSchema();
    else await applyRemoteSchema();
    const ms = Math.round(performance.now() - started);
    say(`Applied in ${ms} ms`);
    log(`Schema applied in ${ms} ms`, "success");
    await refreshCollections();
  } catch (error) {
    say(messageOf(error), true);
    log(`Schema failed: ${messageOf(error)}`, "error");
    renderResult({ errors: [{ message: messageOf(error) }] }, true);
  } finally {
    setBusy(false);
  }
}

async function executeRemote(query, variables) {
  const response = await fetch(graphQLEndpoint(), {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ query, variables }),
  });
  const text = await response.text();
  if (!response.ok) throw new Error(text || `HTTP ${response.status}`);
  return JSON.parse(text);
}

async function executeWasm(query, variables) {
  const client = await loadWasm();
  const result = plain(await client.execRequest(query, { variables }));
  await persistWasm(client);
  return result?.gql ?? result;
}

async function runQuery() {
  if (state.busy) return;
  const query = selectedQuery();
  if (!query) {
    renderResult({ errors: [{ message: "The operation is empty." }] }, true);
    return;
  }
  let variables;
  try {
    variables = parseVariables();
  } catch (error) {
    renderResult({ errors: [{ message: `Variables are not valid JSON: ${messageOf(error)}` }] }, true);
    els.variablesEditor.focus();
    return;
  }

  setBusy(true, "Running");
  els.resultMeta.textContent = "Running";
  const started = performance.now();
  try {
    const result = state.mode === "wasm"
      ? await executeWasm(query, variables)
      : await executeRemote(query, variables);
    const ms = Math.round(performance.now() - started);
    const hasErrors = Array.isArray(result?.errors) && result.errors.length > 0;
    renderResult(result, hasErrors);
    els.resultMeta.textContent = `${ms} ms`;
    log(`Operation completed in ${ms} ms`, hasErrors ? "error" : "success");
    addHistory(query);
    saveEditors();
    await refreshCollections();
  } catch (error) {
    const ms = Math.round(performance.now() - started);
    renderResult({ errors: [{ message: messageOf(error) }] }, true);
    els.resultMeta.textContent = `Failed after ${ms} ms`;
    log(`Operation failed: ${messageOf(error)}`, "error");
  } finally {
    setBusy(false);
  }
}

function formatVariables() {
  try {
    const value = JSON.parse(els.variablesEditor.value || "{}");
    els.variablesEditor.value = JSON.stringify(value, null, 2);
    saveEditors();
    log("Variables formatted", "success");
  } catch (error) {
    els.resultMeta.textContent = "Variables error";
    renderResult({ errors: [{ message: `Variables are not valid JSON: ${messageOf(error)}` }] }, true);
    els.variablesEditor.focus();
  }
}

async function copyResult() {
  if (!state.lastResult) return;
  try {
    await navigator.clipboard.writeText(state.lastResult);
    const previous = els.copyResult.textContent;
    els.copyResult.textContent = "Copied";
    setTimeout(() => { els.copyResult.textContent = previous; }, 1200);
  } catch (error) {
    log(`Copy failed: ${messageOf(error)}`, "error");
  }
}

async function switchMode(mode, force = false) {
  if (state.busy || (mode === state.mode && !force)) return;
  state.mode = mode;
  localStorage.setItem(STORAGE.mode, mode);
  updateChrome();
  if (mode === "wasm") {
    setBusy(true, "Loading WASM");
    try {
      await loadWasm();
    } catch (error) {
      setConnection("error", "WASM unavailable");
      log(`WASM unavailable: ${messageOf(error)}`, "error");
    } finally {
      setBusy(false);
    }
  } else {
    setConnection("idle", "Not connected");
    els.collections.replaceChildren();
    await refreshCollections().catch(() => {});
  }
}

restoreEditors();
updateChrome();
updatePosition();
state.history = [];
addHistory(EXAMPLE_QUERY);
log("Playground ready");

for (const button of els.modeButtons) {
  button.addEventListener("click", () => switchMode(button.dataset.mode));
}
els.connect.addEventListener("click", () => state.mode === "wasm" ? restartWasm() : connectRemote());
els.applySchema.addEventListener("click", applySchema);
els.runQuery.addEventListener("click", runQuery);
els.formatQuery.addEventListener("click", formatVariables);
els.copyResult.addEventListener("click", copyResult);
els.refreshCollections.addEventListener("click", refreshCollections);
els.loadExample.addEventListener("click", () => {
  els.schemaEditor.value = EXAMPLE_SCHEMA;
  els.queryEditor.value = EXAMPLE_QUERY;
  els.variablesEditor.value = "{}";
  saveEditors();
  updatePosition();
});
els.clearActivity.addEventListener("click", () => els.activity.replaceChildren());
els.queryEditor.addEventListener("input", () => { saveEditors(); updatePosition(); });
els.schemaEditor.addEventListener("input", saveEditors);
els.variablesEditor.addEventListener("input", saveEditors);
for (const property of ["click", "keyup", "select"]) {
  els.queryEditor.addEventListener(property, updatePosition);
}
document.addEventListener("keydown", (event) => {
  const modifier = event.ctrlKey || event.metaKey;
  if (modifier && event.key === "Enter") {
    event.preventDefault();
    runQuery();
  }
  if (modifier && event.key.toLowerCase() === "s") {
    event.preventDefault();
    applySchema();
  }
});
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "hidden" && state.wasmClient) {
    persistWasm();
  }
});
window.addEventListener("beforeunload", () => {
  saveEditors();
  persistWasm();
});

if (state.mode === "wasm") switchMode("wasm", true);
