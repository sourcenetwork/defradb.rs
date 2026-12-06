// Folio state: the chosen node, small preference stores, and a thin wrapper over core.js `api`.
import { api as core } from "../js/core.js";

const NODE_KEY = "folio-node";
const SIZE_KEY = "folio-size";
const THEME_KEY = "folio-theme";

const read = (k, d) => {
  try {
    return localStorage.getItem(k) || d;
  } catch {
    return d;
  }
};
const write = (k, v) => {
  try {
    if (v) localStorage.setItem(k, v);
    else localStorage.removeItem(k);
  } catch {}
};

let node = read(NODE_KEY, "db0");
export const getNode = () => node;
export function setNode(n) {
  node = n || "db0";
  write(NODE_KEY, node);
}

// Devices in the order the app starts them: db0 is this machine, the rest are readers' own copies.
const DEVICE_NAMES = ["This computer", "Phone", "Tablet", "Laptop"];

/** A reader-facing name for a node; the node name stays the identity underneath. */
export const deviceName = (name) => {
  const i = Number(String(name ?? "").replace(/^db/, ""));
  return DEVICE_NAMES[i] ?? String(name ?? "");
};

export const getSize = () => {
  const s = read(SIZE_KEY, "m");
  return ["s", "m", "l"].includes(s) ? s : "m";
};
export const setSizePref = (s) => write(SIZE_KEY, s);

export const getTheme = () => read(THEME_KEY, "");
export const setThemePref = (t) => write(THEME_KEY, t);
export function syncTheme() {
  const t = getTheme();
  if (t) document.documentElement.dataset.theme = t;
  else delete document.documentElement.dataset.theme;
}

/** Node-scoped request; every route goes through here so the node select applies to all of them. */
export const call = (path, opts) => core(`/api/${encodeURIComponent(node)}${path}`, opts);
export const app = (path, opts) => core(path, opts);

let statePromise = null;
export async function getState(force = false) {
  if (force || !statePromise) {
    statePromise = app("/api/state").catch((e) => {
      statePromise = null;
      throw e;
    });
  }
  return statePromise;
}

export const bookPath = (id, tail = "") => `/books/${encodeURIComponent(id)}${tail}`;
export const calm = (e) => String(e?.message ?? e ?? "Something went wrong.");
