export type PageSize = "s" | "m" | "l" | number;

export const PAGE_SIZES: Record<"s" | "m" | "l", number> = { s: 1400, m: 2200, l: 3200 };

// The reader fits a page to the screen in characters; these bound what it may ask for.
export const MIN_PAGE = 400;
export const MAX_PAGE = 8000;

export interface Page {
  index: number;
  start: number;
  end: number;
  chapter: string;
  paragraphs: string[];
  offsets: number[];
  headings: number[];
}

export interface ChapterRef {
  title: string;
  page: number;
  offset: number;
}

export interface Paginated {
  pages: Page[];
  chapters: ChapterRef[];
}

interface Piece {
  text: string;
  offset: number;
  heading: boolean;
}

const clampPage = (n: number) => Math.min(MAX_PAGE, Math.max(MIN_PAGE, Math.round(n)));

/** A letter size, else a whole character count clamped to what a screen can fit; anything else is `m`. */
export const pageSize = (raw: string | null | undefined): PageSize => {
  const value = (raw ?? "").trim();
  if (value === "s" || value === "l") return value;
  if (!/^\d+$/.test(value)) return "m";
  return clampPage(Number(value));
};

/** The characters per page a parsed size stands for. */
export const pageLimit = (size: PageSize): number =>
  typeof size === "number" ? clampPage(size) : PAGE_SIZES[size];

/** Paragraph blocks of a body, with the true offsets their text starts at. */
function piecesOf(body: string): Piece[] {
  const out: Piece[] = [];
  const take = (start: number, end: number) => {
    const raw = body.slice(start, end);
    const lead = raw.length - raw.trimStart().length;
    const text = raw.trim();
    if (!text) return;
    const at = start + lead;
    if (!text.startsWith("# ")) {
      out.push({ text, offset: at, heading: false });
      return;
    }
    const after = text.slice(2);
    out.push({ text: after.trim(), offset: at + 2 + (after.length - after.trimStart().length), heading: true });
  };
  let from = 0;
  for (const m of body.matchAll(/\n[ \t]*\n/g)) {
    take(from, m.index);
    from = m.index + m[0].length;
  }
  take(from, body.length);
  return out;
}

/** Cuts a piece longer than a page at a sentence end, else a space, else hard, so slices stay true. */
function splitLong(piece: Piece, limit: number): Piece[] {
  if (piece.text.length <= limit) return [piece];
  const text = piece.text;
  const out: Piece[] = [];
  let at = 0;
  while (text.length - at > limit) {
    const window = text.slice(at, at + limit);
    let cut = -1;
    let next = -1;
    for (let i = window.length - 1; i >= 0; i--) {
      if (/[.!?]/.test(window[i]) && i + 1 < text.length && /\s/.test(text[at + i + 1])) {
        cut = at + i + 1;
        next = cut + 1;
        break;
      }
    }
    if (cut < 0) {
      const space = window.lastIndexOf(" ");
      if (space > 0) {
        cut = at + space;
        next = cut + 1;
      } else {
        cut = at + limit;
        next = cut;
      }
    }
    out.push({ text: text.slice(at, cut), offset: piece.offset + at, heading: false });
    at = next;
  }
  if (at < text.length) out.push({ text: text.slice(at), offset: piece.offset + at, heading: false });
  if (out.length) out[0].heading = piece.heading;
  return out;
}

export function paginate(body: string, size: PageSize): Paginated {
  const limit = pageLimit(size);
  const pieces = piecesOf(body).flatMap((p) => splitLong(p, limit));
  const pages: Page[] = [];
  let open: { paragraphs: string[]; offsets: number[]; headings: number[]; start: number; end: number } | null = null;
  const close = () => {
    if (!open) return;
    pages.push({ index: pages.length, ...open, chapter: "" });
    open = null;
  };
  for (const p of pieces) {
    const end = p.offset + p.text.length;
    if (open && end - open.start > limit) close();
    if (!open) open = { paragraphs: [], offsets: [], headings: [], start: p.offset, end };
    if (p.heading) open.headings.push(open.paragraphs.length);
    open.paragraphs.push(p.text);
    open.offsets.push(p.offset);
    open.end = end;
  }
  close();
  const heads = pieces.filter((p) => p.heading);
  for (const page of pages) {
    let title = "Opening";
    for (const h of heads) {
      if (h.offset > page.start) break;
      title = h.text;
    }
    page.chapter = title;
  }
  const chapters = heads.map((h) => ({ title: h.text, page: locate(pages, h.offset), offset: h.offset }));
  return { pages, chapters };
}

/** The page holding an offset: the last page that starts at or before it. */
export function locate(pages: Page[], offset: number): number {
  if (!pages.length) return 0;
  let lo = 0;
  let hi = pages.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (pages[mid].start <= offset) lo = mid;
    else hi = mid - 1;
  }
  return lo;
}

// The database hands back a whole body per read, and the reader asks for pages on every scroll.
const MAX_CACHED = 16;
const cache = new Map<string, { body: string; paginated: Paginated }>();
const key = (url: string, docID: string, size: PageSize) => `${url}|${docID}|${pageLimit(size)}`;
const prefix = (url: string, docID: string) => `${url}|${docID}|`;

export function cacheGet(url: string, docID: string, size: PageSize) {
  const k = key(url, docID, size);
  const hit = cache.get(k);
  if (!hit) return null;
  cache.delete(k);
  cache.set(k, hit);
  return hit;
}

export function cacheSet(url: string, docID: string, size: PageSize, body: string, paginated: Paginated) {
  cache.delete(key(url, docID, size));
  cache.set(key(url, docID, size), { body, paginated });
  for (const k of cache.keys()) {
    if (cache.size <= MAX_CACHED) break;
    cache.delete(k);
  }
}

export function cacheForget(url: string, docID: string) {
  for (const k of [...cache.keys()]) if (k.startsWith(prefix(url, docID))) cache.delete(k);
}
