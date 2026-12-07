// Folio state: the chosen node, small preference stores, and a thin wrapper over core.js `api`.
import { api as core } from "../js/core.js";

const NODE_KEY = "folio-node";
const SIZE_KEY = "folio-size";
const THEME_KEY = "folio-theme";
const FONT_KEY = "folio-font";
const BOOKS_KEY = "folio-books";
const PASSAGES_KEY = "folio-passages";
const GROUPED_KEY = "folio-grouped";
const PLAIN_KEY = "folio-passages-plain";
const MODE_KEY = "folio-ask-mode";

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

// The reading faces a reader can pick, with the label the Aa panel shows for each.
export const FONTS = [["serif", "Serif"], ["sans", "Sans"], ["readable", "Readable"]];

export const getFont = () => {
  const f = read(FONT_KEY, "serif");
  return FONTS.some(([name]) => name === f) ? f : "serif";
};
export const setFontPref = (f) => write(FONT_KEY, f);

// How much an ask returns: books on the page, and passages shown from each, or passages across the library.
export const BOOKS_MAX = 20;
export const PASSAGES_MAX = 10;
export const PLAIN_MAX = 50;
const ASK_DEFAULTS = { books: 5, passages: 3, plain: 10 };

const askCount = (raw, fallback, max) => {
  if (raw === undefined || raw === null || raw === "") return fallback;
  const n = Math.round(Number(raw));
  return Number.isFinite(n) ? Math.min(max, Math.max(1, n)) : fallback;
};

// "off" is the only value that turns grouping off, so a fresh reader sees the grouped answer.
export const getGrouped = () => read(GROUPED_KEY, "on") !== "off";
export const setGroupedPref = (on) => write(GROUPED_KEY, on ? "on" : "off");

export const getAskCounts = () => ({
  books: askCount(read(BOOKS_KEY, ""), ASK_DEFAULTS.books, BOOKS_MAX),
  passages: askCount(read(PASSAGES_KEY, ""), ASK_DEFAULTS.passages, PASSAGES_MAX),
  plain: askCount(read(PLAIN_KEY, ""), ASK_DEFAULTS.plain, PLAIN_MAX),
});
export function setAskCounts(counts) {
  write(BOOKS_KEY, String(askCount(counts?.books, ASK_DEFAULTS.books, BOOKS_MAX)));
  write(PASSAGES_KEY, String(askCount(counts?.passages, ASK_DEFAULTS.passages, PASSAGES_MAX)));
  write(PLAIN_KEY, String(askCount(counts?.plain, ASK_DEFAULTS.plain, PLAIN_MAX)));
}

// How an ask finds its passages: by meaning, by exact words, or a fusion of both.
export const ASK_MODES = ["meaning", "keyword", "blended"];
export const ASK_MODE_DEFAULT = "meaning";

export const getAskMode = () => {
  const m = read(MODE_KEY, "");
  return ASK_MODES.includes(m) ? m : ASK_MODE_DEFAULT;
};
export function setAskMode(m) {
  write(MODE_KEY, ASK_MODES.includes(m) ? m : ASK_MODE_DEFAULT);
}

export const getTheme = () => read(THEME_KEY, "");
export const setThemePref = (t) => write(THEME_KEY, t);
export function syncTheme() {
  const t = getTheme();
  if (t) document.documentElement.dataset.theme = t;
  else delete document.documentElement.dataset.theme;
}

// A word is about 5.7 characters and a reader takes 250 a minute, which is enough to say how long is left.
const CHARS_PER_WORD = 5.7;
const WORDS_PER_MINUTE = 250;

/** Minutes a run of characters takes to read at that pace. */
export const minutesFor = (chars) => Math.max(0, Number(chars) || 0) / CHARS_PER_WORD / WORDS_PER_MINUTE;

/** A length of reading time in words: "less than a minute", "12 min", "3 h 40 min". */
export function timeLabel(minutes) {
  if (!(minutes >= 1)) return "less than a minute";
  const m = Math.round(minutes);
  if (m < 60) return `${m} min`;
  const h = Math.floor(m / 60);
  const rest = m % 60;
  return rest ? `${h} h ${rest} min` : `${h} h`;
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
