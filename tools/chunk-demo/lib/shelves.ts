import { gqlData } from "./defra.ts";

export class ShelfError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** Every reader has these two, so a library with no shelves yet still has a place to put a book. */
export const BUILT_IN_SHELVES = ["To read", "Favorites"];

/** The document that says a book is on a shelf; one row per (shelf, book), never a list on one document. */
export interface ShelfEntryRow {
  _docID?: string;
  shelf?: string | null;
  bookID?: string | null;
}

export interface ShelfView {
  name: string;
  books: string[];
}

/** A shelf's name is one line; the trimmed, single-spaced form is what every write and lookup uses. */
export function cleanName(raw: unknown): string {
  return String(raw ?? "").replace(/\s+/g, " ").trim();
}

export const isBuiltIn = (name: unknown): boolean => BUILT_IN_SHELVES.includes(cleanName(name));

/** Entries grouped into shelves, one book per shelf, and the two built-ins always there. */
export function groupShelves(entries: ShelfEntryRow[], shelfDocs: string[] = []): ShelfView[] {
  const books = new Map<string, string[]>();
  for (const entry of entries) {
    const shelf = cleanName(entry.shelf);
    const bookID = String(entry.bookID ?? "");
    if (!shelf || !bookID) continue;
    const held = books.get(shelf) ?? [];
    // Two devices each add their own row for one membership, and it is still one book on the shelf.
    if (!held.includes(bookID)) held.push(bookID);
    books.set(shelf, held);
  }
  // A row whose shelf document has not arrived yet is still a membership, so its name joins the list.
  const named = new Set([...shelfDocs.map(cleanName), ...books.keys()]);
  const custom = [...named].filter((n) => n && !isBuiltIn(n)).sort((a, b) => a.localeCompare(b));
  return [...BUILT_IN_SHELVES, ...custom].map((name) => ({ name, books: books.get(name) ?? [] }));
}

async function findShelf(url: string, name: string) {
  const d = await gqlData(url, `query ($name: String) { Shelf(filter: {name: {_eq: $name}}, limit: 1) { _docID name } }`, { name });
  return d.Shelf?.[0] ?? null;
}

/** A shelf document appears the first time a book joins it; the built-ins need no seeding. */
async function ensureShelf(url: string, name: string) {
  const held = await findShelf(url, name);
  if (held) return held;
  // Two devices may create the same shelf apart; the unique name keeps one row and the loser rereads it.
  await gqlData(url, `mutation ($name: String) { add_Shelf(input: {name: $name}) { _docID } }`, { name }).catch(() => null);
  const row = await findShelf(url, name);
  if (!row) throw new ShelfError(500, `could not create the shelf “${name}”`);
  return row;
}

/** The rows for a shelf, or for one book on it, by document ID. */
async function entryIDs(url: string, shelf: string, bookID?: string): Promise<string[]> {
  const onBook = bookID === undefined ? "" : ", bookID: {_eq: $id}";
  const vars: Record<string, unknown> = bookID === undefined ? { shelf } : { shelf, id: bookID };
  const declared = bookID === undefined ? "$shelf: String" : "$shelf: String, $id: String";
  const d = await gqlData(url, `query (${declared}) { ShelfEntry(filter: {shelf: {_eq: $shelf}${onBook}}) { _docID } }`, vars);
  return (d.ShelfEntry ?? []).map((r: any) => r._docID as string);
}

export async function listShelves(url: string): Promise<ShelfView[]> {
  const [s, e] = await Promise.all([
    gqlData(url, `query { Shelf { name } }`),
    gqlData(url, `query { ShelfEntry { shelf bookID } }`),
  ]);
  return groupShelves(e.ShelfEntry ?? [], (s.Shelf ?? []).map((x: any) => x.name ?? ""));
}

export async function createShelf(url: string, raw: unknown) {
  const name = cleanName(raw);
  if (!name) throw new ShelfError(400, "a shelf needs a name");
  // A built-in shelf always shows in the list, so its name is taken even before its first document.
  if (isBuiltIn(name) || (await findShelf(url, name))) throw new ShelfError(409, `a shelf called “${name}” is already there`);
  await ensureShelf(url, name);
  return { name };
}

export async function deleteShelf(url: string, raw: unknown) {
  const name = cleanName(raw);
  if (!name) throw new ShelfError(400, "a shelf needs a name");
  if (isBuiltIn(name)) throw new ShelfError(400, `“${name}” is built in and stays`);
  const held = await findShelf(url, name);
  const ids = await entryIDs(url, name);
  // The entries go by name, so a membership whose shelf document never synced goes too.
  if (ids.length) await gqlData(url, `mutation ($ids: [ID!]) { delete_ShelfEntry(docID: $ids) { _docID } }`, { ids });
  if (held) await gqlData(url, `mutation ($ids: [ID!]) { delete_Shelf(docID: $ids) { _docID } }`, { ids: [held._docID] });
  else if (!ids.length) throw new ShelfError(404, `no shelf “${name}”`);
  return { name, entries: ids.length };
}

export async function addToShelf(url: string, raw: unknown, bookID: string) {
  const name = cleanName(raw);
  if (!name) throw new ShelfError(400, "a shelf needs a name");
  if (!bookID) throw new ShelfError(400, "send a book");
  const book = await gqlData(url, `query ($id: [ID!]) { Book(docID: $id) { _docID } }`, { id: [bookID] }).catch(() => null);
  if (!book?.Book?.length) throw new ShelfError(404, `no book ${bookID} on this node`);
  await ensureShelf(url, name);
  const held = await entryIDs(url, name, bookID);
  // A membership is its own row, so a second add of one book finds the first and writes nothing.
  if (!held.length) {
    await gqlData(url, `mutation ($shelf: String, $id: String) { add_ShelfEntry(input: {shelf: $shelf, bookID: $id}) { _docID } }`, { shelf: name, id: bookID });
  }
  return { shelf: name, bookID, added: !held.length };
}

export async function removeFromShelf(url: string, raw: unknown, bookID: string) {
  const name = cleanName(raw);
  if (!name) throw new ShelfError(400, "a shelf needs a name");
  if (!bookID) throw new ShelfError(400, "send a book");
  const ids = await entryIDs(url, name, bookID);
  // Two devices may each have added this book while apart, so every matching row goes.
  if (ids.length) await gqlData(url, `mutation ($ids: [ID!]) { delete_ShelfEntry(docID: $ids) { _docID } }`, { ids });
  return { shelf: name, bookID, removed: ids.length };
}

/** A deleted book's memberships would keep showing it on a shelf, so they go with it. */
export async function forgetShelfEntries(url: string, bookID: string) {
  const d = await gqlData(url, `query ($id: String) { ShelfEntry(filter: {bookID: {_eq: $id}}) { _docID } }`, { id: bookID });
  const ids = (d.ShelfEntry ?? []).map((r: any) => r._docID as string);
  if (ids.length) await gqlData(url, `mutation ($ids: [ID!]) { delete_ShelfEntry(docID: $ids) { _docID } }`, { ids });
  return { shelfEntries: ids.length };
}
