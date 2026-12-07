import { request } from "node:http";
export const BOOK_MAX_CHARS = Number(process.env.CHUNK_DEMO_MAX_CHARS ?? 1200);
export const ARTICLE_MAX_CHARS = 240;

/** `shareKey` is how one shelf's books are told apart for replication; see lib/shelf-share.ts. */
export const SHARE_FIELD = "shareKey";

/** The stamp every replicated row carries, filtered by a replicator and so never updated after creation. */
const SHARE_SDL = `\n  ${SHARE_FIELD}: String @immutable @index`;

export function bookSdl(dimensions: number, model: string): string {
  const embedding = dimensions
    ? `\n  body_v: [Float32!] @embedding(fields: ["body"], provider: "ollama", model: "${model}") @index(vector: {dimensions: ${dimensions}, alg: DISKANN})`
    : "";
  return `type Book {${SHARE_SDL}
  title: String
  author: String
  body: String @chunk(maxChars: ${BOOK_MAX_CHARS})${embedding}
  addedAt: DateTime
}`;
}

export const ARTICLE_SDL = `type Article {
  title: String
  body: String @chunk(maxChars: ${ARTICLE_MAX_CHARS})
}`;

/** One position per book, so the relation to the book is unique; the index sits on its `_bookID`. */
export const READING_SDL = `type Reading {${SHARE_SDL}
  book: Book @index(unique: true)
  offset: Int
  updatedAt: DateTime
}`;

/** One row per device per book, so two devices never write the same document. */
export const PLACE_SDL = `type Place {${SHARE_SDL}
  book: Book @index
  device: String
  offset: Int
  updatedAt: DateTime
}`;

/** One row per device per local day: a day is only ever added to by the device that read it. */
export const READING_DAY_SDL = `type ReadingDay {
  device: String @index
  day: String @index
  seconds: Int
  pages: Int
  books: String
  updatedAt: DateTime
}`;

export const HIGHLIGHT_SDL = `type Highlight {${SHARE_SDL}
  book: Book @index
  start: Int
  end: Int
  text: String
  note: String
  color: String
  createdAt: DateTime
}`;

/** A reader's shelf, and one row per (shelf, book): two devices adding apart merge as two rows, not one overwritten list. */
export const SHELF_SDL = `type Shelf {
  name: String @index(unique: true)
}`;

export const SHELF_ENTRY_SDL = `type ShelfEntry {
  shelf: Shelf @index
  book: Book @index
}`;

/** A book's cover image, base64 in `data`, so it replicates with the book rather than the file system. */
export const COVER_SDL = `type Cover {${SHARE_SDL}
  book: Book @index
  mime: String
  data: String
}`;

export interface GqlResult {
  data?: any;
  errors?: { message: string }[];
  extensions?: any;
  ms: number;
}

export class DefraError extends Error {}

/** fetch gives up on a reply after 5 minutes, and a big book's add takes longer. */
function postJson(url: string, body: string): Promise<{ status: number; text: string }> {
  return new Promise((ok, fail) => {
    const req = request(url, { method: "POST", headers: { "content-type": "application/json" } }, (res) => {
      let text = "";
      res.setEncoding("utf8");
      res.on("data", (part) => (text += part));
      res.on("end", () => ok({ status: res.statusCode ?? 0, text }));
      res.on("error", fail);
    });
    req.on("error", fail);
    req.end(body);
  });
}

export async function gql(url: string, query: string, variables?: Record<string, unknown>): Promise<GqlResult> {
  const t0 = performance.now();
  const res = await postJson(`${url}/api/v0/graphql`, JSON.stringify(variables ? { query, variables } : { query }));
  const text = res.text;
  const ms = Math.round(performance.now() - t0);
  let out: GqlResult;
  try {
    out = { ...JSON.parse(text), ms };
  } catch {
    out = { errors: [{ message: `HTTP ${res.status}: ${text.slice(0, 400)}` }], ms };
  }
  return out;
}

/** Like gql, but throws the node's first error. */
export async function gqlData(url: string, query: string, variables?: Record<string, unknown>): Promise<any> {
  const r = await gql(url, query, variables);
  if (r.errors?.length) throw new DefraError(r.errors.map((e) => e.message).join("; "));
  return r.data;
}

export async function rest(url: string, method: string, path: string, body?: unknown, raw = false): Promise<any> {
  const res = await fetch(`${url}/api/v0${path}`, {
    method,
    headers: body === undefined ? {} : { "content-type": raw ? "text/plain" : "application/json" },
    body: body === undefined ? undefined : raw ? String(body) : JSON.stringify(body),
  });
  const text = await res.text();
  if (!res.ok) throw new DefraError(`${method} ${path} answered ${res.status}: ${text.slice(0, 400)}`);
  try {
    return text ? JSON.parse(text) : null;
  } catch {
    return text;
  }
}

export const q = (s: string) => JSON.stringify(s);

/** The patch that adds `addedAt` to a Book collection that lacks it, or null when there is nothing to add. */
export function addedAtPatch(collections: { Name?: string; Fields?: { Name?: string }[] }[]): unknown[] | null {
  const book = collections.find((c) => c.Name === "Book");
  if (!book || (book.Fields ?? []).some((f) => f.Name === "addedAt")) return null;
  // Kind 10 is a nillable DateTime, which is what `addedAt: DateTime` makes once patched.
  return [{ op: "add", path: "/Book/Fields/-", value: { Name: "addedAt", Kind: 10 } }];
}

/** Every schema call here is if-missing, so a node that already has Book keeps it and ensureAddedAt patches the field in. */
export async function ensureAddedAt(url: string): Promise<void> {
  try {
    const patch = addedAtPatch(await rest(url, "GET", "/collections?name=Book"));
    if (patch) await rest(url, "PATCH", "/collections", { Patch: patch });
  } catch (e) {
    console.error(`could not add Book.addedAt on ${url}: ${(e as Error).message}`);
  }
}

/** A deleted document's ID is retired for good, and the same bytes always make the same ID. */
export const isRetiredID = (e: unknown) => /has been deleted/.test((e as Error)?.message ?? "");
