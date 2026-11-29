import { $, $$, S, api, currentView, esc, fly, hueOf, short, toast, registerView } from "./core.js";

const N = {
  timer: null,
  last: new Map(),
  logs: new Map(),
  drafts: new Map(),
  saver: null,
  busy: false,
};
let onNodesChanged = () => {};

const log = (name, line) => {
  const l = N.logs.get(name) ?? [];
  l.unshift(`${new Date().toLocaleTimeString()} ${line}`);
  N.logs.set(name, l.slice(0, 8));
};

function column(n) {
  return `<div class="card node" data-n="${n.name}">
    <div class="card-h"><span style="display:grid;gap:2px"><b>${n.name}</b><span class="who" data-k="who"></span></span>
      <span style="display:flex;gap:6px;align-items:center;flex-wrap:wrap"><span class="pill" data-k="status"></span><button class="ghost small" data-act="toggle"></button>${n.name === "db0" ? "" : '<button class="ghost small" data-act="stop" title="Stop this node">Remove</button>'}</span></div>
    <div class="card-b" style="display:grid;gap:10px">
      <textarea data-act="text" aria-label="Article on ${n.name}"></textarea>
      <div style="display:flex;gap:8px;flex-wrap:wrap;align-items:center"><button class="primary" data-act="save">Save on ${n.name}</button><button class="ghost small" data-act="discard" hidden>Discard draft</button><span data-k="draft"></span></div>
      <div class="head" data-k="head"></div>
      <div class="chunks" data-k="chunks"></div>
      <div class="log" data-k="log"></div>
    </div></div>`;
}

function update(el, n, st) {
  const off = !n.connected;
  if (n.port) el.querySelector('[data-k="who"]').textContent = `:${n.port} · peer ${n.peerId ? short(n.peerId, 10) : "starting…"}`;
  el.classList.toggle("off", off);
  el.querySelector('[data-k="status"]').className = `pill ${off ? "gone" : "keep"}`;
  el.querySelector('[data-k="status"]').innerHTML = `<span class="status-dot ${off ? "off" : ""}"></span>${n.exited ? esc(n.exited) : off ? "disconnected" : "replicating"}`;
  el.querySelector('[data-act="toggle"]').textContent = off ? "Connect" : "Disconnect";
  const ta = el.querySelector("textarea");
  const draft = N.drafts.get(n.name);
  if (st?.error) {
    el.querySelector('[data-k="head"]').innerHTML = `<span class="err">${esc(st.error)}</span>`;
    return;
  }
  if (!st?.docID) {
    if (draft == null) ta.value = "";
    ta.placeholder = "No article here yet. It arrives once a replicator sends it.";
    el.querySelector('[data-k="head"]').textContent = "no document yet";
    el.querySelector('[data-k="chunks"]').innerHTML = "";
  } else {
    if (draft == null && document.activeElement !== ta) ta.value = st.body;
    const heads = st.heads.map((h) => `<code title="${esc(h)}">${esc(short(h, 14))}</code>`).join(" ");
    el.querySelector('[data-k="head"]').innerHTML = `${st.heads.length > 1 ? "heads" : "head"} ${heads} <span class="pill">${st.commits} commits</span><span class="pill">${st.chunks.length} chunks</span>`;
    const fresh = N.last.get(n.name)?.fresh ?? new Set();
    el.querySelector('[data-k="chunks"]').innerHTML = st.chunks
      .map((c) => `<span class="${fresh.has(c._docID) ? "is-new" : ""}" style="--h:${hueOf(c.hash)}" title="${esc(c.text)}\n\nhash ${esc(c.hash)}\nsourceCID ${esc(c.sourceCID)}">${esc(short(c._docID, 12))}</span>`)
      .join("");
  }
  el.querySelector('[data-k="draft"]').innerHTML = draft != null ? '<span class="pill new">unsaved draft</span>' : "";
  el.querySelector('[data-act="discard"]').hidden = draft == null;
  el.querySelector('[data-k="log"]').innerHTML = (N.logs.get(n.name) ?? []).map((l) => `<span>${esc(l)}</span>`).join("");
}

function banner(list) {
  const c = $("#conv");
  const with_ = list.filter((n) => n.state?.docID);
  const sig = (n) => [n.state.body, n.state.heads.join(), n.state.chunks.map((x) => x._docID).sort().join()];
  if (with_.length < list.length) {
    c.className = "banner warn";
    c.innerHTML = `<div><b>Not converged yet.</b> <span class="muted">${list.length - with_.length} node(s) have no copy of the article yet.</span></div>`;
    return;
  }
  const s0 = sig(with_[0]);
  const diff = with_.filter((n) => sig(n).some((v, i) => v !== s0[i]));
  if (!diff.length) {
    c.className = "banner ok";
    const st = with_[0].state;
    c.innerHTML = `<div><b>Converged.</b> <span class="muted">All ${list.length} nodes hold the same text, the same head <code>${esc(short(st.heads[0], 16))}</code>, and the same ${st.chunks.length} chunk <code>_docID</code>s.</span></div>`;
  } else {
    const parts = [];
    const bodies = new Set(with_.map((n) => n.state.body)).size;
    const heads = new Set(with_.map((n) => n.state.heads.join())).size;
    const ids = new Set(with_.map((n) => n.state.chunks.map((x) => x._docID).sort().join())).size;
    if (bodies > 1) parts.push(`${bodies} different texts`);
    if (heads > 1) parts.push(`${heads} different head sets`);
    if (ids > 1) parts.push(`${ids} different chunk ID sets`);
    c.className = "banner warn";
    c.innerHTML = `<div><b>Not converged yet.</b> <span class="muted">${esc(parts.join(", "))}. Connect the nodes, or wait for the merge.</span></div>`;
  }
}

async function poll() {
  if (N.busy) return;
  N.busy = true;
  try {
    const d = await api("/api/article");
    const box = $("#nodes");
    const names = d.nodes.map((n) => n.name);
    $$(".node", box).forEach((el) => !names.includes(el.dataset.n) && el.remove());
    for (const n of d.nodes) {
      let el = box.querySelector(`.node[data-n="${n.name}"]`);
      if (!el) {
        box.insertAdjacentHTML("beforeend", column(n));
        el = box.querySelector(`.node[data-n="${n.name}"]`);
      }
      const st = n.state;
      const prev = N.last.get(n.name);
      const now = st?.docID ? { heads: st.heads.join(), ids: new Set(st.chunks.map((c) => c._docID)) } : null;
      if (now && prev?.heads && prev.heads !== now.heads) {
        const created = [...now.ids].filter((x) => !prev.ids.has(x));
        const deleted = [...prev.ids].filter((x) => !now.ids.has(x));
        now.fresh = new Set(created);
        if (N.saver && N.saver.name !== n.name && Date.now() - N.saver.at < 15000) {
          const from = box.querySelector(`.node[data-n="${N.saver.name}"]`);
          fly(from, el);
          el.classList.remove("flash-in");
          void el.offsetWidth;
          el.classList.add("flash-in");
          log(n.name, `merged ${N.saver.name}'s change: +${created.length} −${deleted.length} chunks`);
        } else if (!N.saver || N.saver.name !== n.name) {
          log(n.name, `head moved: +${created.length} −${deleted.length} chunks`);
        }
      } else if (now && prev && !prev.heads) {
        now.fresh = now.ids;
        log(n.name, `received the article: ${now.ids.size} chunks`);
      }
      if (now) N.last.set(n.name, now);
      update(el, n, st);
    }
    banner(d.nodes);
    if (names.length !== (S.state?.nodes?.length ?? 0)) onNodesChanged();
  } catch (e) {
    $("#conv").className = "banner warn";
    $("#conv").textContent = `Could not read the nodes: ${e.message}`;
  } finally {
    N.busy = false;
  }
}

function schedule() {
  clearTimeout(N.timer);
  if (currentView() !== "nodes") return;
  N.timer = setTimeout(async () => {
    await poll();
    schedule();
  }, 1500);
}

async function save(name, body) {
  N.saver = { name, at: Date.now() };
  const r = await api(`/api/article/${name}/save`, { body: { body } });
  log(name, `saved: +${r.created.length} −${r.deleted.length} chunks, ${r.kept.length} kept (${r.ms} ms)`);
  N.drafts.delete(name);
  return r;
}

export function initNodes(changed) {
  onNodesChanged = changed;
  registerView("nodes", async () => {
    await poll();
    schedule();
  });
  $("#nodes").addEventListener("input", (e) => {
    const el = e.target.closest(".node");
    if (el && e.target.matches("textarea")) {
      N.drafts.set(el.dataset.n, e.target.value);
      update(el, { name: el.dataset.n, connected: !el.classList.contains("off"), exited: "" }, null);
    }
  });
  $("#nodes").addEventListener("click", async (e) => {
    const btn = e.target.closest("button[data-act]");
    if (!btn) return;
    const el = btn.closest(".node");
    const name = el.dataset.n;
    btn.disabled = true;
    try {
      if (btn.dataset.act === "save") {
        const text = el.querySelector("textarea").value.trim();
        if (!N.drafts.has(name)) toast(`Nothing changed on ${name}`);
        else await save(name, text);
      } else if (btn.dataset.act === "discard") {
        N.drafts.delete(name);
        el.querySelector("textarea").blur();
      } else if (btn.dataset.act === "toggle") {
        const on = el.classList.contains("off");
        await api(`/api/nodes/${name}/${on ? "connect" : "disconnect"}`, { body: {} });
        log(name, on ? "connected: replicators added both ways, missed writes replay" : "disconnected: replicators removed both ways");
        onNodesChanged();
      } else if (btn.dataset.act === "stop") {
        await api(`/api/nodes/${name}/stop`, { body: {} });
        N.last.delete(name);
        toast(`${name} stopped`);
        onNodesChanged();
      }
    } catch (err) {
      toast(`${name}: ${err.message}`, 8000);
    } finally {
      btn.disabled = false;
      poll();
    }
  });
  $("#add-node").onclick = async (e) => {
    const b = e.currentTarget;
    b.disabled = true;
    b.innerHTML = '<span class="spin"></span> Starting a node…';
    try {
      const n = await api("/api/nodes", { body: {} });
      log(n.name, "started, schema added, replicators added both ways with every connected node");
      N.saver = { name: "db0", at: Date.now() };
      toast(`${n.name} is up at ${n.url}; the article replays to it`);
      onNodesChanged();
    } catch (err) {
      toast(err.message, 8000);
    } finally {
      b.disabled = false;
      b.textContent = "Add a node";
      poll();
    }
  };
  $("#race").onclick = async () => {
    const live = [...N.last.keys()].filter((n) => !$(`.node[data-n="${n}"]`)?.classList.contains("off"));
    if (live.length < 2) return toast("Start a second node and connect both first");
    const [a, b] = live;
    const body = $(`.node[data-n="${a}"] textarea`).value.trim();
    const stamp = new Date().toLocaleTimeString();
    const textA = `${body}\n\nA note written on ${a} at ${stamp}.`;
    const textB = `${body}\n\nA different note written on ${b} at ${stamp}, at the same moment.`;
    N.saver = null;
    const r = await api("/api/article/race", { body: { a, b, textA, textB } });
    for (const [n, x] of [[a, r.a], [b, r.b]]) log(n, x.error ? `edit failed: ${x.error}` : `concurrent edit: +${x.created.length} −${x.deleted.length} chunks`);
    toast(`Both nodes wrote at once. Watch them merge: body is last-writer-wins, so one note survives on both.`, 7000);
    poll();
  };
  $("#reset-nodes").onclick = async () => {
    N.saver = { name: "db0", at: Date.now() };
    const r = await api("/api/article/reset", { body: {} });
    log("db0", `reset the text: +${r.created.length} −${r.deleted.length} chunks`);
    poll();
  };
}

