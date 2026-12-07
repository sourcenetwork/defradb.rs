export interface AskCounts {
  books: number;
  passages: number;
}

export const BOOKS_MAX = 20;
export const PASSAGES_MAX = 10;

export const ASK_DEFAULTS: AskCounts = { books: 5, passages: 3 };

export const PLAIN_MAX = 50;
export const PLAIN_DEFAULT = 10;

const whole = (raw: unknown, fallback: number, max: number): number => {
  if (raw === undefined || raw === null || raw === "") return fallback;
  const n = Math.round(Number(raw));
  if (!Number.isFinite(n)) return fallback;
  return Math.min(max, Math.max(1, n));
};

/** How many books and how many passages per book a search returns, kept inside what the page offers. */
export const askCounts = (books?: unknown, passages?: unknown): AskCounts => ({
  books: whole(books, ASK_DEFAULTS.books, BOOKS_MAX),
  passages: whole(passages, ASK_DEFAULTS.passages, PASSAGES_MAX),
});

/** How many passages one ungrouped read returns, across the whole library. */
export const plainCount = (raw?: unknown): number => whole(raw, PLAIN_DEFAULT, PLAIN_MAX);

export const vecLiteral = (v: number[]) => `[${v.map((x) => x.toFixed(6)).join(", ")}]`;

export const vecShort = (v: number[]) =>
  v.length > 3 ? `[${v.slice(0, 3).map((x) => x.toFixed(4)).join(", ")}, … ${v.length} values]` : vecLiteral(v);

/** One grouped read: the node sizes the books, then fills each with its best passages. */
export const groupedQuery = (vec: string, counts: AskCounts) =>
  `query {
  Book__body_chunk(groupBy: [_sourceID], limit: ${counts.books}) {
    book: _sourceID
    passages: GROUP(limit: ${counts.passages}, order: {_alias: {score: DESC}}) {
      _docID text
      score: SIMILARITY(body_v: {vector: ${vec}})
    }
  }
}`;

/** The ungrouped read: the closest passages in the library, best first, whatever book they came from. */
export const plainQuery = (vec: string, limit: number) =>
  `query {
  Book__body_chunk(order: {_alias: {sim: DESC}}, limit: ${limit}) {
    _docID text _sourceID
    sim: SIMILARITY(body_v: {vector: ${vec}})
    source { _docID title author }
  }
}`;

/** The per-passage read, for one book or for the fallback path on a node without a grouped plan. */
export const passageQuery = (vec: string, limit: number, bookID = "") =>
  bookID
    ? `query ($id: String) {
  Book__body_chunk(order: {_alias: {sim: DESC}}, limit: ${limit}, filter: {_sourceID: {_eq: $id}}) {
    _docID text _sourceID
    sim: SIMILARITY(body_v: {vector: ${vec}})
    source { _docID title author }
  }
}`
    : plainQuery(vec, limit);

export interface Passage {
  chunkID: string;
  bookID: string;
  title?: string;
  author?: string;
  sim: number | null;
  text: string;
}

const scoreOf = (raw: unknown): number | null => {
  if (raw === undefined || raw === null || raw === "") return null;
  const n = Number(raw);
  return Number.isFinite(n) ? n : null;
};

const usableText = (row: any): row is { text: string } => typeof row?.text === "string" && row.text !== "";

/** The grouped reply flattened, in the order the node ranked it: books by their best passage. */
export function groupedPassages(data: any): Passage[] {
  const rows: any[] = Array.isArray(data?.Book__body_chunk) ? data.Book__body_chunk : [];
  const out: Passage[] = [];
  for (const row of rows) {
    const bookID = String(row?.book ?? row?._sourceID ?? "");
    const list = row?.passages ?? row?.GROUP;
    for (const p of Array.isArray(list) ? list : []) {
      if (!usableText(p)) continue;
      out.push({ chunkID: String(p._docID ?? ""), bookID, sim: scoreOf(p.score), text: p.text });
    }
  }
  return out;
}

/** The per-passage reply flattened; a node that cannot group claims the same shape as the fallback. */
export function passageRows(data: any): Passage[] {
  const rows: any[] = Array.isArray(data?.Book__body_chunk) ? data.Book__body_chunk : [];
  return rows.filter(usableText).map((r) => ({
    chunkID: String(r._docID ?? ""),
    bookID: String(r._sourceID ?? ""),
    title: r.source?.title ?? "",
    author: r.source?.author ?? "",
    sim: scoreOf(r.sim),
    text: r.text,
  }));
}

/** The ungrouped reply flattened in the node's own order, with the book each passage came from. */
export const plainRows = (data: any): Passage[] => passageRows(data);

/** True when every row carries a passage list, which only the grouped plan renders. */
export function groupedUsable(data: any): boolean {
  const rows = data?.Book__body_chunk;
  if (!Array.isArray(rows)) return false;
  return rows.every((row: any) => Array.isArray(row?.passages) || Array.isArray(row?.GROUP));
}

export const groupedRefused = (res: { errors?: { message: string }[]; data?: any }): boolean =>
  Boolean(res?.errors?.length) || !groupedUsable(res?.data);

/** The single-list reply cut down to the same shape: some books, each with its best passages. */
export function trimPerBook<T extends { bookID: string }>(rows: T[], counts: AskCounts): T[] {
  const perBook = new Map<string, number>();
  const out: T[] = [];
  for (const row of rows) {
    const held = perBook.get(row.bookID) ?? 0;
    if (held === 0 && perBook.size >= counts.books) continue;
    if (held >= counts.passages) continue;
    perBook.set(row.bookID, held + 1);
    out.push(row);
  }
  return out;
}
