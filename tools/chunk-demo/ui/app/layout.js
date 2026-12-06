// Folio reading layout: the book text around an offset from the app server, and a page measured in the DOM.
const SERVER_PAGE = 8000; // the largest page the app server cuts, so one request fills a screen
const KEEP = 12; // server pages held at once, so a turn there and back does not fetch again
const JOIN_GAP = 1; // a paragraph the server cut resumes after one space; a new one costs a blank line

/** The offsets in `text` just past each word and the spaces that follow it, so a cut there keeps words whole. */
export function splitWords(text) {
  const out = [];
  for (const m of text.matchAll(/\S+\s*/g)) out.push(m.index + m[0].length);
  return out;
}

export class TextSource {
  #fetch;
  #path;
  #pages = new Map(); // server page index -> page, the only book text this holds
  #length = 0;
  #total = null;
  #known = false;
  #inflight = new Map();

  constructor(fetchJson, bookPath) {
    this.#fetch = fetchJson;
    this.#path = bookPath;
  }

  /** The book's length in characters, as the last pages response reported it. */
  get length() {
    return this.#length;
  }

  /** Server pages held now; the tests read it to check eviction. */
  get loaded() {
    return this.#pages.size;
  }

  /** Loads the page holding `offset` with both neighbours, so the next page turn is rarely a fetch. */
  async ensure(offset) {
    const at = this.#clamp(offset);
    const index = this.#pageAt(at) ?? (await this.#locate(at));
    const want = [index - 1, index, index + 1].filter(
      (k) => k >= 0 && (this.#total === null || k < this.#total) && !this.#pages.has(k),
    );
    if (want.length) {
      const from = want[0];
      const count = want[want.length - 1] - from + 1;
      let run = this.#inflight.get(index);
      if (!run) {
        // Keyed by target page, so a second read of the same screen waits instead of fetching twice.
        run = this.#load(from, count).finally(() => this.#inflight.delete(index));
        this.#inflight.set(index, run);
      }
      await run;
    }
    this.#evict(at);
  }

  /** The text from `offset` on as blocks, up to `maxChars`, with `more` telling whether the book runs on. */
  blocksFrom(offset, maxChars) {
    const from = Math.max(0, Math.round(Number(offset) || 0));
    const limit = Math.max(0, Math.round(Number(maxChars) || 0));
    const pieces = this.#pieces();
    const blocks = [];
    let chars = 0;
    for (let i = this.#pieceAt(pieces, from); i < pieces.length && chars < limit; i++) {
      const piece = pieces[i];
      let start = piece.start;
      let text = piece.text;
      if (start < from) {
        text = text.slice(from - start); // the page starts mid-paragraph, so the block starts exactly at the offset
        start = from;
      }
      if (!text) continue;
      if (text.length > limit - chars) {
        // A cut piece is the last one, or the next block would start past a gap.
        const cut = this.#cut(text, limit - chars);
        if (cut) {
          blocks.push({ start, text: cut, heading: piece.heading });
          chars += cut.length;
        }
        break;
      }
      blocks.push({ start, text, heading: piece.heading });
      chars += text.length;
    }
    const last = blocks[blocks.length - 1];
    const end = last ? last.start + last.text.length : from;
    return { blocks, more: this.#known ? end < this.#length : true };
  }

  /** Where the paragraph holding `offset` starts, or the one before when `offset` is already a paragraph start. */
  paragraphStartBefore(offset) {
    const at = Math.max(0, Math.round(Number(offset) || 0));
    let prev = null;
    for (const piece of this.#pieces()) {
      const end = piece.start + piece.text.length;
      if (piece.start === at) return prev ? prev.start : piece.start;
      if (piece.start < at && at < end) return piece.start;
      if (piece.start > at) return prev ? prev.start : piece.start; // a hole or a gap: the paragraph before
      prev = piece;
    }
    return prev ? prev.start : at;
  }

  /** Loaded pages in reading order, with the pieces the server split joined back into one paragraph. */
  #pieces() {
    const pages = [...this.#pages.values()].sort((a, b) => a.index - b.index);
    const out = [];
    let prevPage = null;
    for (const page of pages) {
      const heads = new Set(page.headings ?? []);
      const hole = prevPage !== null && page.index !== prevPage + 1;
      page.paragraphs.forEach((text, k) => {
        if (!text) return;
        const start = page.offsets[k];
        const prev = out[out.length - 1];
        const gap = prev ? start - (prev.start + prev.text.length) : JOIN_GAP + 1;
        const joins = prev && (k > 0 || !hole) && gap >= 0 && gap <= JOIN_GAP;
        if (joins) {
          // The server cut this paragraph, so the space it skipped is put back to keep offsets exact.
          prev.text += (gap ? " " : "") + text;
          return;
        }
        out.push({ start, text, heading: heads.has(k) });
      });
      prevPage = page.index;
    }
    return out;
  }

  /** The index of the first piece that reaches past `offset`. */
  #pieceAt(pieces, offset) {
    let i = 0;
    while (i < pieces.length && pieces[i].start + pieces[i].text.length <= offset) i++;
    return i;
  }

  /** The longest word prefix of `text` within `room`, or a hard cut when one word alone is too long. */
  #cut(text, room) {
    let best = 0;
    for (const k of splitWords(text)) {
      if (k > room) break;
      best = k;
    }
    return text.slice(0, best || room);
  }

  #pageAt(offset) {
    for (const page of this.#pages.values()) {
      if (page.start <= offset && offset <= page.end) return page.index;
    }
    return null;
  }

  async #locate(offset) {
    const got = await this.#fetch(`${this.#path}/locate?offset=${offset}&size=${SERVER_PAGE}`);
    const page = Math.round(Number(got?.page));
    return Number.isFinite(page) ? page : 0;
  }

  async #load(from, count) {
    const got = await this.#fetch(`${this.#path}/pages?from=${from}&count=${count}&size=${SERVER_PAGE}`);
    if (!got || !Array.isArray(got.pages)) return; // a shape the server never sends is not worth a crash
    this.#length = Math.max(0, Math.round(Number(got.length)) || 0);
    this.#known = true;
    if (Number.isFinite(Number(got.total))) this.#total = Math.max(0, Math.round(Number(got.total)));
    for (const page of got.pages) this.#pages.set(page.index, page);
  }

  /** Drops the server pages farthest from `near` until at most KEEP are held. */
  #evict(near) {
    while (this.#pages.size > KEEP) {
      let drop = null;
      for (const index of this.#pages.keys()) {
        const away = Math.abs(index - near);
        // On a tie the earlier page goes, because reading runs forward.
        if (!drop || away > drop.away || (away === drop.away && index < drop.index)) drop = { index, away };
      }
      this.#pages.delete(drop.index);
    }
  }

  #clamp(offset) {
    const n = Math.max(0, Math.round(Number(offset) || 0));
    return this.#length > 0 ? Math.min(n, this.#length - 1) : n;
  }
}

/** Fills `box` with as many blocks as fit, cutting a block at a word, and returns them with the next page's offset. */
export function layoutPage(box, blocks, render) {
  const out = [];
  const placed = []; // the elements kept in the box, so a heading can be taken back off the foot of the page
  const measure = (block, text) => {
    const el = render(block, text);
    box.append(el);
    // A box with no height yet, as before its first layout, would refuse every block and lose its text.
    return { el, ok: box.clientHeight <= 0 || box.scrollHeight <= box.clientHeight };
  };
  for (const block of blocks) {
    const text = typeof block?.text === "string" ? block.text : "";
    if (!text) continue;
    const whole = measure(block, text);
    if (whole.ok) {
      out.push({ start: block.start, text, heading: !!block.heading });
      placed.push(whole.el);
      continue;
    }
    whole.el.remove();
    const words = splitWords(text);
    let lo = 0;
    let hi = words.length; // the whole block is known not to fit, so hi never fits
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      const piece = measure(block, text.slice(0, words[mid - 1]));
      piece.el.remove(); // a probe must not take room while the next probe is measured
      if (piece.ok) lo = mid;
      else hi = mid - 1;
    }
    if (!lo) break; // not even one word fits, so the page ends before this block
    const cut = text.slice(0, words[lo - 1]);
    const el = render(block, cut);
    box.append(el);
    out.push({ start: block.start, text: cut, heading: !!block.heading });
    placed.push(el);
    break; // the block was cut, so the page is full
  }
  // A heading alone at the foot of a page reads as a mistake, so it moves down with its text.
  while (out.length > 1 && out[out.length - 1].heading) {
    out.pop();
    placed.pop().remove();
  }
  const first = blocks.find((b) => b && typeof b.text === "string" && b.text);
  const last = out[out.length - 1];
  return { blocks: out, end: last ? last.start + last.text.length : first ? first.start : 0 };
}
