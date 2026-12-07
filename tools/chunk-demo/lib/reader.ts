import { gql, gqlData } from "./defra.ts";
import { embed } from "./ollama.ts";
import { shareKeyOf } from "./shelf-share.ts";
import { MAX_PAGE, cacheGet, cacheSet, locate, paginate, type PageSize } from "./pages.ts";
import {
  ASK_DEFAULTS,
  askCounts,
  groupedPassages,
  groupedQuery,
  groupedRefused,
  passageQuery,
  passageRows,
  plainCount,
  plainQuery,
  plainRows,
  trimPerBook,
  vecLiteral,
  type AskCounts,
  type Passage,
} from "./grouped.ts";
import {
  askMode,
  foundLine,
  keywordPassages,
  keywordQuery,
  keywordTerms,
  needsEmbedding,
  rankedFor,
  ranQueries,
  scoreLabel,
  shownRanking,
  type AskMode,
  type KeywordPassage,
} from "./modes.ts";

export class ReaderError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

interface BookRow {
  _docID: string;
  title: string;
  author: string;
}

/** `docID` takes a list of IDs, which is also the only spelling a variable may bind to. */
export async function readBook(url: string, docID: string): Promise<BookRow & { body: string }> {
  const d = await gqlData(url, `query ($id: [ID!]) { Book(docID: $id) { _docID title author body } }`, { id: [docID] });
  const book = d.Book?.[0];
  if (!book) throw new ReaderError(404, `no book ${docID} on this node`);
  return { _docID: book._docID, title: book.title ?? "", author: book.author ?? "", body: book.body ?? "" };
}

async function bookMeta(url: string, docID: string): Promise<BookRow> {
  const d = await gqlData(url, `query ($id: [ID!]) { Book(docID: $id) { _docID title author } }`, { id: [docID] });
  const book = d.Book?.[0];
  if (!book) throw new ReaderError(404, `no book ${docID} on this node`);
  return { _docID: book._docID, title: book.title ?? "", author: book.author ?? "" };
}

/** One body read serves every page size until the book changes. */
export async function paginatedBook(url: string, docID: string, size: PageSize) {
  const hit = cacheGet(url, docID, size);
  if (hit) return { meta: await bookMeta(url, docID), body: hit.body, paginated: hit.paginated };
  const book = await readBook(url, docID);
  const paginated = paginate(book.body, size);
  cacheSet(url, docID, size, book.body, paginated);
  return { meta: book, body: book.body, paginated };
}

/** The reader asks for one page at a time; a `from` past the end clamps to the last page. */
export async function pagesOf(url: string, docID: string, from: number, count: number, size: PageSize) {
  const { meta, body, paginated } = await paginatedBook(url, docID, size);
  const total = paginated.pages.length;
  const first = Math.max(0, Math.min(Math.round(from), Math.max(0, total - 1)));
  return {
    docID,
    title: meta.title,
    author: meta.author,
    size,
    total,
    length: body.length,
    pages: paginated.pages.slice(first, first + Math.max(1, count)),
    chapters: paginated.chapters,
  };
}

export async function locateOffset(url: string, docID: string, offset: number, size: PageSize) {
  const { body, paginated } = await paginatedBook(url, docID, size);
  const at = Math.max(0, Math.min(Math.round(offset), Math.max(0, body.length - 1)));
  const page = paginated.pages[locate(paginated.pages, at)];
  return { page: page?.index ?? 0, start: page?.start ?? 0, end: page?.end ?? 0 };
}

export function percentOf(offset: number, length: number): number {
  if (length <= 0) return 0;
  return Math.round((Math.min(Math.max(offset, 0), length) / length) * 1000) / 10;
}

export interface ReadingRow {
  _docID: string;
  bookID: string;
  offset: number;
  updatedAt: string;
  device: string;
}

/** A position as the database holds it, where an unset field is absent rather than empty. */
export interface StoredPosition {
  _docID?: string;
  bookID?: string;
  offset?: number | null;
  updatedAt?: string | null;
  device?: string | null;
}

/** A DateTime as a number; a row without one is older than every row that has one. */
const time = (at: string | null | undefined): number => {
  const ms = Date.parse(String(at ?? ""));
  return Number.isNaN(ms) ? Number.NEGATIVE_INFINITY : ms;
};

const newerFirst = (a: ReadingRow, b: ReadingRow) => (time(a.updatedAt) < time(b.updatedAt) ? 1 : time(a.updatedAt) > time(b.updatedAt) ? -1 : 0);

/** One position per book, the newest write of any device; a Reading row only answers for a book with no Place. */
export function newestPerBook(places: StoredPosition[], readings: StoredPosition[] = []): ReadingRow[] {
  const newestOf = (rows: StoredPosition[]) => {
    const chosen = new Map<string, StoredPosition>();
    for (const row of rows) {
      const bookID = row.bookID ?? "";
      if (!bookID) continue;
      const held = chosen.get(bookID);
      // A tie keeps the row seen first, so the same input always gives the same position.
      if (!held || time(row.updatedAt) > time(held.updatedAt)) chosen.set(bookID, row);
    }
    return chosen;
  };
  const chosen = newestOf(readings);
  // Any Place row for a book is a whole per-device position, so it outranks the old shared row.
  for (const [bookID, row] of newestOf(places)) chosen.set(bookID, row);
  return [...chosen.values()].map((row) => ({
    _docID: row._docID ?? "",
    bookID: row.bookID ?? "",
    offset: Math.max(0, Math.round(Number(row.offset ?? 0) || 0)),
    updatedAt: row.updatedAt ?? "",
    device: row.device ?? "",
  }));
}

/** The one position for a book, read the same way as the whole list. */
async function positionOf(url: string, docID: string): Promise<ReadingRow | null> {
  const [p, r] = await Promise.all([
    gqlData(url, `query ($id: ID) { Place(filter: {_bookID: {_eq: $id}}) { _docID bookID: _bookID device offset updatedAt } }`, { id: docID }),
    gqlData(url, `query ($id: ID) { Reading(filter: {_bookID: {_eq: $id}}) { _docID bookID: _bookID offset updatedAt } }`, { id: docID }),
  ]);
  return newestPerBook(p.Place ?? [], r.Reading ?? [])[0] ?? null;
}

export async function progressOf(url: string, docID: string) {
  const [row, p] = await Promise.all([positionOf(url, docID), paginatedBook(url, docID, "m")]);
  const offset = row?.offset ?? 0;
  const { pages } = p.paginated;
  const at = Math.min(Math.max(offset, 0), Math.max(0, p.body.length - 1));
  return {
    offset,
    page: pages.length ? pages[locate(pages, at)].index : 0,
    total: pages.length,
    updatedAt: row?.updatedAt || null,
    device: row?.device ?? "",
  };
}

/** A position belongs to the device that wrote it, so two devices never write one document. */
export async function saveProgress(url: string, docID: string, offset: number, device: string) {
  // Metadata only: the body is not needed to store a position, and this runs on every scroll.
  await bookMeta(url, docID);
  const found = await gqlData(
    url,
    `query ($id: ID, $device: String) { Place(filter: {_bookID: {_eq: $id}, device: {_eq: $device}}, limit: 1) { _docID } }`,
    { id: docID, device },
  );
  const at = Math.max(0, Math.round(offset));
  const now = new Date().toISOString();
  const existing = found.Place?.[0];
  // No upsert here: a first save adds this device's row and every later save updates it.
  await gqlData(
    url,
    existing
      ? `mutation ($docID: [ID!], $offset: Int, $at: DateTime) {\n  update_Place(docID: $docID, input: {offset: $offset, updatedAt: $at}) { _docID }\n}`
      : `mutation ($id: ID, $device: String, $offset: Int, $at: DateTime, $shareKey: String) {\n  add_Place(input: {book: $id, device: $device, offset: $offset, updatedAt: $at, shareKey: $shareKey}) { _docID }\n}`,
    existing
      ? { docID: [existing._docID], offset: at, at: now }
      // The row is stamped with its book's key, so it travels to a device that holds that book.
      : { id: docID, device, offset: at, at: now, shareKey: await shareKeyOf(url, docID) },
  );
  return progressOf(url, docID);
}

/** Every book's position, one per book, from the Place rows or the Reading rows an older run left. */
export async function readingRows(url: string): Promise<ReadingRow[]> {
  const [p, r] = await Promise.all([
    gqlData(url, `query { Place { _docID bookID: _bookID device offset updatedAt } }`),
    gqlData(url, `query { Reading { _docID bookID: _bookID offset updatedAt } }`),
  ]);
  return newestPerBook(p.Place ?? [], r.Reading ?? []);
}

/** A body length the page cache already holds, so a book just read costs no second read. */
function cachedLength(url: string, docID: string): number | null {
  for (const size of ["s", "m", "l", MAX_PAGE] as PageSize[]) {
    const hit = cacheGet(url, docID, size);
    if (hit) return hit.body.length;
  }
  return null;
}

/** Book metadata for a set of books, and a body is read only for a book whose length is not known already. */
async function metaByBook(url: string, ids: string[], lengths?: Map<string, number>) {
  const known = new Map<string, number>();
  const missing: string[] = [];
  for (const id of new Set(ids)) {
    const length = lengths?.get(id) ?? cachedLength(url, id);
    if (length == null) missing.push(id);
    else known.set(id, length);
  }
  const [named, sized] = await Promise.all([
    gqlData(url, `query { Book { _docID title author } }`),
    missing.length ? gqlData(url, `query ($ids: [ID!]) { Book(docID: $ids) { _docID body } }`, { ids: missing }) : null,
  ]);
  for (const b of sized?.Book ?? []) known.set(b._docID, String(b.body ?? "").length);
  return new Map<string, { title: string; author: string; length: number }>(
    (named.Book ?? []).map((b: any) => [b._docID, { title: b.title ?? "", author: b.author ?? "", length: known.get(b._docID) ?? 0 }]),
  );
}

export async function readingList(url: string, lengths?: Map<string, number>) {
  const rows = await readingRows(url);
  if (!rows.length) return [];
  const books = await metaByBook(url, rows.map((r) => r.bookID), lengths);
  return rows
    // Rows an older run left behind name a book that is gone, and would show as an untitled row.
    .filter((r) => books.has(r.bookID))
    .sort(newerFirst)
    .map((r) => {
      const book = books.get(r.bookID);
      return {
        docID: r.bookID,
        title: book?.title ?? "",
        author: book?.author ?? "",
        offset: r.offset,
        length: book?.length ?? 0,
        percent: percentOf(r.offset, book?.length ?? 0),
        updatedAt: r.updatedAt,
        device: r.device,
      };
    });
}

export async function progressByBook(url: string, lengths?: Map<string, number>): Promise<Map<string, { percent: number; updatedAt: string }>> {
  const rows = await readingRows(url);
  if (!rows.length) return new Map();
  const sized = lengths ?? new Map([...(await metaByBook(url, rows.map((r) => r.bookID)))].map(([id, b]) => [id, b.length]));
  return new Map(
    rows.map((r) => [r.bookID, { percent: percentOf(r.offset, sized.get(r.bookID) ?? 0), updatedAt: r.updatedAt }]),
  );
}

export interface HighlightRow {
  _docID: string;
  bookID: string;
  start: number;
  end: number;
  text: string;
  note: string;
  color: string;
  createdAt: string;
}

const HIGHLIGHT_FIELDS = "_docID bookID: _bookID start end text note color createdAt";

export async function highlightsOf(url: string, docID: string): Promise<HighlightRow[]> {
  const d = await gqlData(
    url,
    `query ($id: ID) { Highlight(filter: {_bookID: {_eq: $id}}, order: {start: ASC}) { ${HIGHLIGHT_FIELDS} } }`,
    { id: docID },
  );
  return d.Highlight ?? [];
}

export async function addHighlight(
  url: string,
  docID: string,
  h: { start: number; end: number; text: string; note?: string; color?: string },
) {
  const d = await gqlData(
    url,
    `mutation ($book: ID, $start: Int, $end: Int, $text: String, $note: String, $color: String, $at: DateTime, $shareKey: String) {
  add_Highlight(input: {book: $book, start: $start, end: $end, text: $text, note: $note, color: $color, createdAt: $at, shareKey: $shareKey}) { ${HIGHLIGHT_FIELDS} }
}`,
    {
      book: docID,
      start: h.start,
      end: h.end,
      text: h.text,
      note: h.note ?? "",
      color: h.color ?? "yellow",
      at: new Date().toISOString(),
      // A highlight travels with its book, so it carries that book's key.
      shareKey: await shareKeyOf(url, docID),
    },
  );
  return d.add_Highlight[0];
}

/** Only the named fields go in the input, since a null would clear the other one. */
export async function editHighlight(url: string, hid: string, note?: string, color?: string) {
  const vars: Record<string, unknown> = { docID: [hid] };
  const declared: string[] = ["$docID: [ID!]"];
  const fields: string[] = [];
  if (note !== undefined) {
    vars.note = note;
    fields.push("note: $note");
    declared.push("$note: String");
  }
  if (color !== undefined) {
    vars.color = color;
    fields.push("color: $color");
    declared.push("$color: String");
  }
  if (!fields.length) throw new ReaderError(400, "send a note or a color");
  const d = await gqlData(
    url,
    `mutation (${declared.join(", ")}) {
  update_Highlight(docID: $docID, input: {${fields.join(", ")}}) { ${HIGHLIGHT_FIELDS} }
}`,
    vars,
  );
  const row = d.update_Highlight?.[0];
  if (!row) throw new ReaderError(404, `no highlight ${hid}`);
  return row;
}

/** A deleted book's progress and marks go with it, so neither outlives the book in a list. */
export async function forgetBook(url: string, docID: string) {
  const [r, p, h] = await Promise.all([
    gqlData(url, `query ($id: ID) { Reading(filter: {_bookID: {_eq: $id}}) { _docID } }`, { id: docID }),
    gqlData(url, `query ($id: ID) { Place(filter: {_bookID: {_eq: $id}}) { _docID } }`, { id: docID }),
    gqlData(url, `query ($id: ID) { Highlight(filter: {_bookID: {_eq: $id}}) { _docID } }`, { id: docID }),
  ]);
  const idsOf = (rows: any[] | undefined) => (rows ?? []).map((x: any) => x._docID as string);
  const readings = idsOf(r.Reading);
  // Every device's row for the book, not just this one's, so no copy of the position outlives it.
  const places = idsOf(p.Place);
  const highlights = idsOf(h.Highlight);
  if (readings.length) {
    await gqlData(url, `mutation ($ids: [ID!]) { delete_Reading(docID: $ids) { _docID } }`, { ids: readings });
  }
  if (places.length) {
    await gqlData(url, `mutation ($ids: [ID!]) { delete_Place(docID: $ids) { _docID } }`, { ids: places });
  }
  if (highlights.length) {
    await gqlData(url, `mutation ($ids: [ID!]) { delete_Highlight(docID: $ids) { _docID } }`, { ids: highlights });
  }
  return { readings: readings.length, places: places.length, highlights: highlights.length };
}

export async function deleteHighlight(url: string, hid: string) {
  const d = await gqlData(
    url,
    `mutation ($docID: [ID!]) { delete_Highlight(docID: $docID) { _docID } }`,
    { docID: [hid] },
  );
  if (!d.delete_Highlight?.length) throw new ReaderError(404, `no highlight ${hid}`);
  return { ok: true, docID: hid };
}

export interface HighlightWithBook extends HighlightRow {
  title: string;
  author: string;
}

/** A relation read's rows flattened to the shape the list uses; a mark whose book is gone is dropped. */
export function highlightRows(rows: any[]): HighlightWithBook[] {
  return (rows ?? [])
    .filter((h: any) => h?.book?._docID)
    .sort((x: any, y: any) => String(y.createdAt).localeCompare(String(x.createdAt)))
    .map((h: any) => ({
      _docID: String(h._docID ?? ""),
      bookID: String(h.bookID ?? h.book?._docID ?? ""),
      start: Number(h.start ?? 0),
      end: Number(h.end ?? 0),
      text: String(h.text ?? ""),
      note: String(h.note ?? ""),
      color: String(h.color ?? ""),
      createdAt: String(h.createdAt ?? ""),
      title: String(h.book?.title ?? ""),
      author: String(h.book?.author ?? ""),
    }));
}

/** Every highlight, newest first, with the book it belongs to, read through the relation in one request. */
export async function allHighlights(url: string): Promise<HighlightWithBook[]> {
  const d = await gqlData(url, `query { Highlight { ${HIGHLIGHT_FIELDS} book { _docID title author } } }`);
  return highlightRows(d.Highlight);
}

export interface AskResult {
  chunkID: string;
  bookID: string;
  title: string;
  author: string;
  sim: number | null;
  keyword: number | null;
  score: number;
  foundBy: AskMode[];
  foundByLabel: string;
  scoreLabel: string;
  text: string;
  chapter: string;
  offset: number;
  page: number;
}

/** A node that refuses the grouped plan is asked once more the old way, and not asked to group again. */
const ungrouped = new Set<string>();

/**
 * The meaning read: the grouped plan where the node has it, the per-passage read where it does not, and
 * the library-wide plain read when the page asks for passages rather than books.
 */
async function meaningRead(
  url: string,
  text: string,
  howMany: AskCounts,
  wide: number,
  bookID: string,
  plainLimit: number | null,
) {
  const t0 = performance.now();
  const v = await embed(text);
  const embedMs = Math.round(performance.now() - t0);
  if (plainLimit !== null) {
    const query = plainQuery(vecLiteral(v), plainLimit);
    const rows = plainRows(await gqlData(url, query));
    return { rows, ran: query, ranVars: undefined, embedMs, grouped: false };
  }
  let rows: Passage[] = [];
  let ran = groupedQuery(vecLiteral(v), howMany);
  let ranVars: Record<string, unknown> | undefined;
  // A single-book read would group to one book, so it goes straight to the per-passage path.
  let fellBack = Boolean(bookID) || ungrouped.has(url);
  if (!fellBack) {
    const res = await gql(url, groupedQuery(vecLiteral(v), howMany));
    if (!groupedRefused(res)) rows = groupedPassages(res.data);
    else {
      ungrouped.add(url);
      fellBack = true;
    }
  }
  if (fellBack) {
    // The old path is read wide enough that a book with many near passages cannot fill every slot itself.
    const query = passageQuery(vecLiteral(v), wide, bookID);
    const d = await gqlData(url, query, bookID ? { id: bookID } : undefined);
    rows = trimPerBook(passageRows(d), bookID ? { books: 1, passages: howMany.passages } : howMany);
    ran = query;
    ranVars = bookID ? { id: bookID } : undefined;
  }
  return { rows, ran, ranVars, embedMs, grouped: !fellBack };
}

/** The keyword read: one pattern match for any of the query's words, scored by BM25 in the app. */
async function keywordRead(url: string, text: string, wide: number, bookID: string) {
  const terms = keywordTerms(text);
  const query = keywordQuery(terms, wide, bookID);
  const ranVars = bookID ? { id: bookID } : undefined;
  if (!terms.length) return { rows: [] as KeywordPassage[], ran: "", ranVars };
  const d = await gqlData(url, query, ranVars);
  return { rows: keywordPassages(d, terms), ran: query, ranVars };
}

/** Passage search that answers a reader's question with where in the book to read. */
export async function ask(
  url: string,
  text: string,
  counts: AskCounts = ASK_DEFAULTS,
  bookID = "",
  grouped = true,
  rawMode: unknown = "",
  plain: unknown = undefined,
) {
  const howMany = askCounts(counts.books, counts.passages);
  const mode = askMode(rawMode);
  const plainLimit = grouped ? null : plainCount(plain);
  // The old path is read wide enough that a book with many near passages cannot fill every slot itself.
  const wide = Math.min(200, howMany.books * howMany.passages * 4);
  const t1 = performance.now();
  const meaning = needsEmbedding(mode) ? await meaningRead(url, text, howMany, wide, bookID, plainLimit) : null;
  const keyword = mode === "meaning" ? null : await keywordRead(url, text, wide, bookID);
  // The embed is reported on its own line, so the read time leaves it out.
  const embedMs = meaning?.embedMs ?? 0;
  const ms = Math.max(0, Math.round(performance.now() - t1 - embedMs));

  const ranked = shownRanking(
    rankedFor(mode, meaning?.rows ?? [], keyword?.rows ?? []),
    bookID ? { books: 1, passages: howMany.passages } : howMany,
    plainLimit,
  );
  // The under-the-hood panel shows every query the answer came from, each explained on its own.
  const runs = ranQueries([
    { mode: "meaning", query: meaning?.ran, variables: meaning?.ranVars },
    { mode: "keyword", query: keyword?.ran, variables: keyword?.ranVars },
  ]);

  const books = new Map<string, { body: string; title: string; author: string; pages: ReturnType<typeof paginate>["pages"] }>();
  for (const id of new Set(ranked.map((r) => r.bookID))) {
    const book = await paginatedBook(url, id, "m").catch(() => null);
    if (!book) continue;
    books.set(id, { body: book.body, title: book.meta.title, author: book.meta.author, pages: book.paginated.pages });
  }
  const results: AskResult[] = ranked.map((r) => {
    const book = books.get(r.bookID);
    const at = book ? book.body.indexOf(r.text) : -1;
    const offset = at < 0 ? 0 : at;
    const page = book?.pages.length ? book.pages[locate(book.pages, offset)] : null;
    return {
      chunkID: r.chunkID,
      bookID: r.bookID,
      title: r.title || book?.title || "",
      author: r.author || book?.author || "",
      sim: r.sim,
      keyword: r.keyword,
      score: r.score,
      foundBy: r.foundBy,
      foundByLabel: foundLine(r.foundBy),
      scoreLabel: scoreLabel(r.score),
      text: r.text,
      chapter: page?.chapter ?? "Opening",
      offset,
      page: page?.index ?? 0,
    };
  });
  return {
    mode,
    embedMs,
    ms,
    results,
    books: howMany.books,
    passages: howMany.passages,
    plain: plainLimit,
    runs,
    // A keyword read has no vector groups, so its books are grouped from the ranked list and always hold.
    grouped: grouped && (meaning ? Boolean(meaning.grouped) : true),
  };
}
