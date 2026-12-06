import { gqlData } from "./defra.ts";
import { embed } from "./ollama.ts";
import { cacheGet, cacheSet, locate, paginate, type PageSize } from "./pages.ts";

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

export async function progressOf(url: string, docID: string) {
  const [d, p] = await Promise.all([
    gqlData(url, `query ($id: String) { Reading(filter: {bookID: {_eq: $id}}, limit: 1) { _docID offset updatedAt } }`, { id: docID }),
    paginatedBook(url, docID, "m"),
  ]);
  const row = d.Reading?.[0];
  const offset = row?.offset ?? 0;
  const { pages } = p.paginated;
  const at = Math.min(Math.max(offset, 0), Math.max(0, p.body.length - 1));
  return {
    offset,
    page: pages.length ? pages[locate(pages, at)].index : 0,
    total: pages.length,
    updatedAt: row?.updatedAt ?? null,
  };
}

export async function saveProgress(url: string, docID: string, offset: number) {
  // Metadata only: the body is not needed to store a position, and this runs on every scroll.
  await bookMeta(url, docID);
  const found = await gqlData(
    url,
    `query ($id: String) { Reading(filter: {bookID: {_eq: $id}}, limit: 1) { _docID } }`,
    { id: docID },
  );
  const at = Math.max(0, Math.round(offset));
  const now = new Date().toISOString();
  const existing = found.Reading?.[0];
  // No upsert here: a first save adds the row and every later save updates it.
  await gqlData(
    url,
    existing
      ? `mutation ($docID: [ID!], $offset: Int, $at: DateTime) {\n  update_Reading(docID: $docID, input: {offset: $offset, updatedAt: $at}) { _docID }\n}`
      : `mutation ($id: String, $offset: Int, $at: DateTime) {\n  add_Reading(input: {bookID: $id, offset: $offset, updatedAt: $at}) { _docID }\n}`,
    existing ? { docID: [existing._docID], offset: at, at: now } : { id: docID, offset: at, at: now },
  );
  return progressOf(url, docID);
}

export interface ReadingRow {
  _docID: string;
  bookID: string;
  offset: number;
  updatedAt: string;
}

export async function readingRows(url: string): Promise<ReadingRow[]> {
  const d = await gqlData(url, `query { Reading { _docID bookID offset updatedAt } }`);
  return (d.Reading ?? []).map((r: any) => ({ ...r, offset: r.offset ?? 0 }));
}

/** Book metadata for a set of rows, one query, so a shelf row never reads a body per book. */
async function metaByBook(url: string) {
  const d = await gqlData(url, `query { Book { _docID title author body } }`);
  return new Map<string, { title: string; author: string; length: number }>(
    (d.Book ?? []).map((b: any) => [b._docID, { title: b.title ?? "", author: b.author ?? "", length: (b.body ?? "").length }]),
  );
}

export async function readingList(url: string) {
  const rows = await readingRows(url);
  if (!rows.length) return [];
  const books = await metaByBook(url);
  return rows
    // Rows an older run left behind name a book that is gone, and would show as an untitled row.
    .filter((r) => books.has(r.bookID))
    .sort((a, b) => String(b.updatedAt).localeCompare(String(a.updatedAt)))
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
      };
    });
}

export async function progressByBook(url: string, lengths?: Map<string, number>): Promise<Map<string, { percent: number; updatedAt: string }>> {
  const rows = await readingRows(url);
  if (!rows.length) return new Map();
  const sized = lengths ?? new Map([...(await metaByBook(url))].map(([id, b]) => [id, b.length]));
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

const HIGHLIGHT_FIELDS = "_docID bookID start end text note color createdAt";

export async function highlightsOf(url: string, docID: string): Promise<HighlightRow[]> {
  const d = await gqlData(
    url,
    `query ($id: String) { Highlight(filter: {bookID: {_eq: $id}}, order: {start: ASC}) { ${HIGHLIGHT_FIELDS} } }`,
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
    `mutation ($bookID: String, $start: Int, $end: Int, $text: String, $note: String, $color: String, $at: DateTime) {
  add_Highlight(input: {bookID: $bookID, start: $start, end: $end, text: $text, note: $note, color: $color, createdAt: $at}) { ${HIGHLIGHT_FIELDS} }
}`,
    {
      bookID: docID,
      start: h.start,
      end: h.end,
      text: h.text,
      note: h.note ?? "",
      color: h.color ?? "yellow",
      at: new Date().toISOString(),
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
  const [r, h] = await Promise.all([
    gqlData(url, `query ($id: String) { Reading(filter: {bookID: {_eq: $id}}) { _docID } }`, { id: docID }),
    gqlData(url, `query ($id: String) { Highlight(filter: {bookID: {_eq: $id}}) { _docID } }`, { id: docID }),
  ]);
  const idsOf = (rows: any[] | undefined) => (rows ?? []).map((x: any) => x._docID as string);
  const readings = idsOf(r.Reading);
  const highlights = idsOf(h.Highlight);
  if (readings.length) {
    await gqlData(url, `mutation ($ids: [ID!]) { delete_Reading(docID: $ids) { _docID } }`, { ids: readings });
  }
  if (highlights.length) {
    await gqlData(url, `mutation ($ids: [ID!]) { delete_Highlight(docID: $ids) { _docID } }`, { ids: highlights });
  }
  return { readings: readings.length, highlights: highlights.length };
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

/** Every highlight, newest first, with the book it belongs to; the join is in memory. */
export async function allHighlights(url: string) {
  const [d, b] = await Promise.all([
    gqlData(url, `query { Highlight { ${HIGHLIGHT_FIELDS} } }`),
    gqlData(url, `query { Book { _docID title author } }`),
  ]);
  const books = new Map<string, { title: string; author: string }>(
    (b.Book ?? []).map((x: any) => [x._docID, { title: x.title ?? "", author: x.author ?? "" }]),
  );
  return (d.Highlight ?? [])
    // A mark whose book is gone can no longer be opened, so it never reaches the list.
    .filter((h: HighlightRow) => books.has(h.bookID))
    .sort((x: HighlightRow, y: HighlightRow) => String(y.createdAt).localeCompare(String(x.createdAt)))
    .map((h: HighlightRow) => ({ ...h, title: books.get(h.bookID)?.title ?? "", author: books.get(h.bookID)?.author ?? "" }));
}

const vecLiteral = (v: number[]) => `[${v.map((x) => x.toFixed(6)).join(", ")}]`;

export interface AskResult {
  chunkID: string;
  bookID: string;
  title: string;
  author: string;
  sim: number;
  text: string;
  chapter: string;
  offset: number;
  page: number;
}

/** Passage search that answers a reader's question with where in the book to read. */
export async function ask(url: string, text: string, limit: number, bookID: string) {
  const t0 = performance.now();
  const v = await embed(text);
  const embedMs = Math.round(performance.now() - t0);
  const filter = bookID ? `, filter: {_sourceID: {_eq: $id}}` : "";
  const t1 = performance.now();
  const d = await gqlData(
    url,
    `query${bookID ? " ($id: String)" : ""} {
  Book__body_chunk(order: {_alias: {sim: DESC}}, limit: ${limit}${filter}) {
    _docID text _sourceID
    sim: SIMILARITY(body_v: {vector: ${vecLiteral(v)}})
    source { _docID title author }
  }
}`,
    bookID ? { id: bookID } : undefined,
  );
  const ms = Math.round(performance.now() - t1);
  const rows: any[] = d.Book__body_chunk ?? [];
  const books = new Map<string, { body: string; title: string; author: string; pages: ReturnType<typeof paginate>["pages"] }>();
  for (const id of new Set(rows.map((r) => r._sourceID as string))) {
    const book = await paginatedBook(url, id, "m").catch(() => null);
    if (!book) continue;
    books.set(id, { body: book.body, title: book.meta.title, author: book.meta.author, pages: book.paginated.pages });
  }
  const results: AskResult[] = rows.map((r) => {
    const book = books.get(r._sourceID);
    const at = book ? book.body.indexOf(r.text) : -1;
    const offset = at < 0 ? 0 : at;
    const page = book?.pages.length ? book.pages[locate(book.pages, offset)] : null;
    return {
      chunkID: r._docID,
      bookID: r._sourceID,
      title: r.source?.title ?? book?.title ?? "",
      author: r.source?.author ?? book?.author ?? "",
      sim: r.sim,
      text: r.text,
      chapter: page?.chapter ?? "Opening",
      offset,
      page: page?.index ?? 0,
    };
  });
  return { embedMs, ms, results };
}
