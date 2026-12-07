import { randomUUID } from "node:crypto";
import { SHARE_FIELD, gqlData, rest } from "./defra.ts";

/** The collections a shelf's replicator carries: the book, its chunks, and everything read from it. */
export const SHARED_COLLECTIONS = ["Book", "Reading", "Place", "Highlight", "Cover"];

export class ShareError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

export const mergeKeys = (...sets: string[][]) => [...new Set(sets.flat().filter(Boolean))].sort();

export const sameKeys = (a: string[], b: string[]) => mergeKeys(a).join(",") === mergeKeys(b).join(",");

/**
 * One key per book, minted when the book is written rather than when it is shelved: a book joins a
 * shelf long after its document exists, and an @immutable stamp can no longer be set at that point.
 * A shelf is the set of its books' keys, and changing that set replaces the shelf's replicator.
 */
export function newShareKey(): string {
  return `book-${randomUUID()}`;
}

/** Every stamped collection is filtered by the same predicate, so it is built once per replicator. */
export function shareConditions(keys: string[]) {
  return { Conditions: { [SHARE_FIELD]: { _in: mergeKeys(keys) } } };
}

/** The body `POST /p2p/replicators` takes, carrying the book, its chunks and its reading data together. */
export function replicatorBody(addresses: string[], keys: string[]) {
  const condition = shareConditions(keys);
  return {
    Collections: [...SHARED_COLLECTIONS],
    Addresses: [...addresses],
    Filters: Object.fromEntries(SHARED_COLLECTIONS.map((name) => [name, condition])),
  };
}

/** The replicator a node pushes to one device, or null when it has none for that peer. */
export function replicatorFor(reps: unknown, peerId: string): { ID?: string; Filters?: unknown } | null {
  return ((Array.isArray(reps) ? reps : []) as { ID?: string }[]).find((r) => r.ID === peerId) ?? null;
}

/**
 * A replicator's filters as the key list they hold, so a device can be compared with its shelf. The map is
 * keyed by collection ID rather than name, and every collection carries the same predicate.
 */
export function filteredKeys(filters: unknown): string[] {
  const first = Object.values((filters ?? {}) as Record<string, any>)[0];
  const held = first?.Conditions?.[SHARE_FIELD]?._in;
  return Array.isArray(held) ? held.map(String) : [];
}

/**
 * Each shelf book's stamp, plus the books from before the stamp existed: an immutable field cannot be
 * filled in later, so those are reported rather than silently left behind.
 */
export async function bookStamps(url: string, bookIDs: string[]): Promise<{ keys: string[]; unstamped: string[] }> {
  if (!bookIDs.length) return { keys: [], unstamped: [] };
  const d = await gqlData(url, `query ($ids: [ID!]) { Book(docID: $ids) { _docID ${SHARE_FIELD} } }`, { ids: bookIDs });
  return stampSplit((d.Book ?? []) as BookStampRow[]);
}

/** The split `bookStamps` reads off the node: the keys it can carry, and the books it never can. */
export function stampSplit(rows: BookStampRow[]): { keys: string[]; unstamped: string[] } {
  return {
    keys: mergeKeys(rows.map((b) => String(b[SHARE_FIELD] ?? ""))),
    unstamped: rows.filter((b) => !b[SHARE_FIELD]).map((b) => String(b._docID)),
  };
}

/** One book as the stamp is read off it: its ID, and a key it only has if it was written after the stamp. */
export interface BookStampRow {
  _docID?: string;
  shareKey?: string | null;
}

/** The key each book on a shelf carries, in the order the shelf lists them. */
export async function shelfKeys(url: string, bookIDs: string[]): Promise<string[]> {
  return (await bookStamps(url, bookIDs)).keys;
}

/** Which keys each shelf asks for, in name order, so the device view reads like the shelf tabs. */
export async function shelfShares(url: string, shelves: { name: string; books: string[] }[]) {
  const held = await Promise.all(
    shelves.map(async (s) => ({ name: s.name, keys: await shelfKeys(url, s.books ?? []).catch(() => []) })),
  );
  return held.filter((s) => s.keys.length > 0).sort((a, b) => a.name.localeCompare(b.name));
}

/** Patches `shareKey` into a collection an older run made without it; existing documents keep a null stamp. */
export function shareKeyPatch(collections: { Name?: string; Fields?: { Name?: string }[] }[], name: string): unknown[] | null {
  const held = collections.find((c) => c.Name === name);
  if (!held || (held.Fields ?? []).some((f) => f.Name === SHARE_FIELD)) return null;
  // Kind 11 is a nillable String, which is what the SDL makes of `shareKey: String`; immutable, or no filter may name it.
  return [{ op: "add", path: `/${name}/Fields/-`, value: { Name: SHARE_FIELD, Kind: 11, Typ: 1, Immutable: true } }];
}

/** Every shared collection, patched if it predates the stamp, so a data folder from an older run still opens. */
export async function ensureShareKeys(url: string): Promise<string[]> {
  const made: string[] = [];
  for (const name of SHARED_COLLECTIONS) {
    try {
      const patch = shareKeyPatch(await rest(url, "GET", `/collections?name=${name}`), name);
      if (!patch) continue;
      await rest(url, "PATCH", "/collections", { Patch: patch });
      made.push(name);
    } catch (e) {
      console.error(`could not add ${name}.${SHARE_FIELD} on ${url}: ${(e as Error).message}`);
    }
  }
  return made;
}

/** The stamp of a book, read at the one moment a child row needs it. */
export async function shareKeyOf(url: string, bookID: string): Promise<string> {
  const d = await gqlData(url, `query ($id: [ID!]) { Book(docID: $id) { ${SHARE_FIELD} } }`, { id: [bookID] });
  if (!d.Book?.length) throw new ShareError(404, `no book ${bookID} on this node`);
  const held = String(d.Book[0][SHARE_FIELD] ?? "");
  // A book written before the stamp existed carries none, and an immutable field cannot be given one now.
  if (!held) throw new ShareError(409, `book ${bookID} was added before this demo tracked shelves, so it cannot be sent to a device`);
  return held;
}

/** Books from before the stamp, which no replicator can carry because the field cannot be filled in later. */
export async function unstampedBooks(url: string): Promise<string[]> {
  const d = await gqlData(url, `query { Book(filter: {${SHARE_FIELD}: {_eq: null}}) { _docID } }`);
  return (d.Book ?? []).map((b: any) => String(b._docID));
}

/** A replicator's filters are fixed when it is created, so a changed shelf replaces the replicator. */
export async function replaceReplicator(url: string, peerId: string, addresses: string[], keys: string[]) {
  const reps = ((await rest(url, "GET", "/p2p/replicators")) ?? []) as { ID: string }[];
  for (const r of reps.filter((r) => r.ID === peerId)) await rest(url, "DELETE", "/p2p/replicators", { ID: r.ID });
  if (!keys.length) return { keys: 0 };
  await rest(url, "POST", "/p2p/replicators", replicatorBody(addresses, keys));
  return { keys: keys.length };
}

/** What the rows a device holds add up to: its books, their chunks, and any passage whose book never arrived. */
export function shareCount(
  books: { _docID?: string; title?: string | null }[],
  chunks: { _sourceID?: string; body_v?: unknown }[],
  highlights: unknown[] = [],
) {
  const held = new Set(books.map((b) => String(b._docID)));
  return {
    books: books.length,
    titles: books.map((b) => String(b.title ?? "Untitled")),
    chunks: chunks.length,
    highlights: highlights.length,
    vectors: chunks.filter((c) => Array.isArray(c.body_v) && c.body_v.length > 0).length,
    // A chunk whose book never arrived is a passage the device cannot open.
    orphanChunks: chunks.filter((c) => !held.has(String(c._sourceID))).length,
  };
}

/** What one device holds, read from the device itself rather than the node that sent the books. */
export async function deviceShare(url: string) {
  const [books, chunks, marks] = await Promise.all([
    gqlData(url, `query { Book { _docID title ${SHARE_FIELD} } }`),
    gqlData(url, `query { Book__body_chunk { _sourceID body_v } }`),
    gqlData(url, `query { Highlight { _docID } }`),
  ]);
  return shareCount(books.Book ?? [], chunks.Book__body_chunk ?? [], marks.Highlight ?? []);
}

/**
 * The books a device holds that its replicator no longer carries. A replicator pushes and never
 * retracts, so emptying a shelf leaves the books behind on the device until they are deleted there.
 */
export function leftBehind(books: { [SHARE_FIELD]?: string | null }[], keys: string[]): number {
  return staleBooks(books, keys).length;
}

/** The IDs of the books a device holds that its replicator no longer carries. */
export function staleBooks(books: { _docID?: string; [SHARE_FIELD]?: string | null }[], keys: string[]): string[] {
  const carried = new Set(keys);
  return books.filter((b) => b[SHARE_FIELD] && !carried.has(String(b[SHARE_FIELD]))).map((b) => String(b._docID));
}

/**
 * The shelves a device's replicator covers: a shelf counts only when every one of its keys is carried,
 * since a half-shared shelf would show a book whose neighbours never arrived.
 */
export function shelvesHeld(shares: { name: string; keys: string[] }[], held: string[]): string[] {
  const have = new Set(held);
  return shares.filter((s) => s.keys.length > 0 && s.keys.every((k) => have.has(k))).map((s) => s.name);
}

/** A book added after the replicator was built still replays; a book joining a shelf needs a new replicator. */
export const needsReplicator = (carried: string[], wanted: string[]) => !sameKeys(carried, wanted);
