// The page map: where every page of a book starts in one layout, so a page number never depends on how the reader got there.
const PREFIX = "folio.map.";
const KEEP_MAPS = 24;
const SLICE_MS = 12;

/** The index of the page holding `offset`: the last start at or before it. */
export function pageIndex(starts, offset) {
  let lo = 0;
  let hi = starts.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (starts[mid] <= offset) lo = mid;
    else hi = mid - 1;
  }
  return Math.max(0, lo);
}

/** The left page of the spread holding page `index`: spreads start on even pages. */
export function alignLeft(index, count) {
  const n = Math.max(1, count);
  return index - (index % n);
}

/** One layout: the book, the type, and the exact size of the text box. */
export function layoutKey(bookId, size, font, width, height) {
  return `${PREFIX}${bookId}.${size}.${font}.${Math.round(width)}x${Math.round(height)}`;
}

/** The starts in a stored map, or null when it is not for a book of this length. */
export function parseMap(raw, length) {
  let got;
  try {
    got = JSON.parse(raw);
  } catch {
    return null;
  }
  const starts = got?.starts;
  if (!got || got.length !== length || !Array.isArray(starts) || !starts.length) return null;
  if (starts[0] !== 0 || starts[starts.length - 1] >= length) return null;
  for (let i = 0; i < starts.length; i++) {
    if (!Number.isInteger(starts[i]) || (i && starts[i] <= starts[i - 1])) return null;
  }
  return starts;
}

export function readMap(storage, key, length) {
  try {
    const raw = storage.getItem(key);
    return raw ? parseMap(raw, length) : null;
  } catch {
    return null;
  }
}

export function forgetMap(storage, key) {
  try {
    storage.removeItem(key);
  } catch {
    // nothing stored is the same as forgotten
  }
}

/** Stores a finished map, dropping the oldest ones so layouts of old windows do not pile up. */
export function writeMap(storage, key, starts, length, now = Date.now()) {
  try {
    storage.setItem(key, JSON.stringify({ length, at: now, starts }));
    const all = [];
    for (let i = 0; i < storage.length; i++) {
      const k = storage.key(i);
      if (k?.startsWith(PREFIX)) all.push(k);
    }
    if (all.length <= KEEP_MAPS) return;
    const aged = all.map((k) => {
      let at = 0;
      try {
        at = Number(JSON.parse(storage.getItem(k))?.at) || 0;
      } catch {
        // an unreadable entry counts as the oldest
      }
      return { k, at };
    });
    aged.sort((a, b) => a.at - b.at);
    for (const { k } of aged.slice(0, all.length - KEEP_MAPS)) if (k !== key) storage.removeItem(k);
  } catch {
    // a full store only means the map is counted again next time
  }
}

const later = () => new Promise((resolve) => setTimeout(resolve, 0));

export class Pager {
  #starts;
  #done;
  #layout;
  #length;
  #onProgress;
  #onDone;
  #yield;
  #now;
  #run = 0;

  /** `layout(from)` lays one page out and returns where the next begins. */
  constructor({ length, layout, onProgress, onDone, yieldNow = later, now = () => performance.now(), starts = null }) {
    this.#length = length;
    this.#layout = layout;
    this.#onProgress = onProgress;
    this.#onDone = onDone;
    this.#yield = yieldNow;
    this.#now = now;
    this.#starts = starts ? [...starts] : [];
    this.#done = !!starts;
  }

  /** A pager whose map is already known. */
  static ready(starts, length) {
    return new Pager({ length, starts });
  }

  get done() {
    return this.#done;
  }

  get starts() {
    return this.#starts;
  }

  get progress() {
    if (this.#done) return 1;
    const last = this.#starts[this.#starts.length - 1] ?? 0;
    return this.#length ? Math.min(1, last / this.#length) : 0;
  }

  pageOf(offset) {
    return pageIndex(this.#starts, offset);
  }

  cancel() {
    this.#run++;
  }

  /** Lays the whole book out in slices; never rejects, a failed layout just leaves the map unfinished. */
  async start(wait = null) {
    if (this.#done) return;
    const run = ++this.#run;
    try {
      if (wait) await wait;
      if (run !== this.#run) return;
      const starts = [];
      let from = 0;
      let sliceStart = this.#now();
      while (from < this.#length) {
        starts.push(from);
        const end = await this.#layout(from);
        if (run !== this.#run) return;
        from = Math.max(from + 1, Math.round(end) || 0);
        if (this.#now() - sliceStart >= SLICE_MS) {
          this.#starts = starts;
          this.#onProgress?.(this);
          await this.#yield();
          if (run !== this.#run) return;
          sliceStart = this.#now();
        }
      }
      this.#starts = starts;
      this.#done = true;
      this.#onDone?.(this);
    } catch {
      // the reader keeps its estimate
    }
  }
}
