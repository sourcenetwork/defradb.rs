import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { ARTICLE_SDL, BOOK_MAX_CHARS, ARTICLE_MAX_CHARS, COVER_SDL, DefraError, HIGHLIGHT_SDL, PLACE_SDL, READING_DAY_SDL, READING_SDL, SHELF_ENTRY_SDL, SHELF_SDL, SHARE_FIELD, bookSdl, ensureAddedAt, gql, gqlData, isRetiredID, q, rest } from "./lib/defra.ts";
import { BINARY, NodeManager, type DemoNode } from "./lib/nodes.ts";
import { checkOllama, type EmbedStatus } from "./lib/ollama.ts";
import { CATALOG, cleanGutenberg, fetchGutenberg } from "./lib/gutenberg.ts";
import { addBook, chunkVector, editDoc, getBook, listBooks, search } from "./lib/books.ts";
import { snapshot } from "./lib/storage.ts";
import { chunkListQuery, chunkVectorQuery, editPassage, passagesOf, snapshotOf } from "./lib/passage.ts";
import { ARTICLE_TEXT, articleOn, createArticle, saveArticle } from "./lib/article.ts";
import { parseUpload, type Upload } from "./lib/upload.ts";
import { cacheForget, pageSize } from "./lib/pages.ts";
import {
  addHighlight,
  allHighlights,
  ask,
  deleteHighlight,
  editHighlight,
  forgetBook,
  highlightsOf,
  locateOffset,
  pagesOf,
  progressByBook,
  progressOf,
  readingList,
  saveProgress,
} from "./lib/reader.ts";
import { activitySummaryOf, dayOf, isDay, readToday, recordActivity } from "./lib/activity.ts";
import { askCounts } from "./lib/grouped.ts";
import { askMode, needsEmbedding } from "./lib/modes.ts";
import { SimilarError, explainFacts, moreLikeThis, similarLimit, similarOtherBooks, withExplain } from "./lib/similar.ts";
import { addToShelf, createShelf, deleteShelf, forgetShelfEntries, listShelves, removeFromShelf } from "./lib/shelves.ts";
import { authorized, exposed, localAddresses, makeToken, presented, shareUrls, tokenCookie, TOKEN_PARAM } from "./lib/auth.ts";
import { qrLines, qrMatrix, qrSvg } from "./lib/qr.ts";
import { SHARED_COLLECTIONS, ShareError, bookStamps, deviceShare, filteredKeys, leftBehind, replicatorFor, replaceReplicator, shelfShares, shelvesHeld, shareKeyOf, staleBooks, unstampedBooks } from "./lib/shelf-share.ts";
import { openCollections, type Wanted } from "./lib/open.ts";

const PORT = Number(process.env.CHUNK_DEMO_PORT ?? 7700);
// Loopback keeps the demo to this machine; 0.0.0.0 puts it on the Wi-Fi, where the token below guards it.
// An empty value would listen everywhere with no token, so it falls back to loopback.
const HOST = process.env.CHUNK_DEMO_HOST?.trim() || "127.0.0.1";
const TOKEN = exposed(HOST) ? makeToken() : "";
const UI = join(import.meta.dirname, "ui");
const MAX_NODES = 4;
const MAX_UPLOAD = 64 * 1024 * 1024;
// A position replicates per device, so two devices never write the same document.
const REPLICATED = ["Article", "Book", "Reading", "Place", "Highlight", "Cover", "Shelf", "ShelfEntry", "ReadingDay"];

const nodes = new NodeManager();
let embedding: EmbedStatus = { ok: false, model: "", dimensions: 0, reason: "not checked yet" };
let articleID = "";
let collections: Wanted[] = [];
const schemasOf = (held: Wanted[]) => held.filter((c) => c.name !== "Book").map((c) => c.sdl).join("\n\n");
let schemas = "";

class HttpError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** A reply of bytes; images cannot travel through `send`, which encodes JSON. */
class Raw {
  body: Buffer;
  type: string;
  headers: Record<string, string>;
  constructor(body: Buffer, type: string, headers: Record<string, string> = {}) {
    this.body = body;
    this.type = type;
    this.headers = headers;
  }
}

/** The books that have a cover, in one query; the shelf asks per book otherwise. */
async function coveredBooks(url: string): Promise<Set<string>> {
  const d = await gqlData(url, `query { Cover { book { _docID } } }`);
  return new Set((d.Cover ?? []).map((c: any) => String(c.book?._docID ?? "")));
}

/** A cover is stored beside its book and follows it to other nodes; a cover write that fails leaves the book usable. */
async function saveCover(url: string, bookID: string, cover: Upload["cover"]): Promise<boolean> {
  if (!cover) return false;
  // A book from before the stamp has no key, and its cover simply never travels.
  const shareKey = await shareKeyOf(url, bookID).catch(() => "");
  const written = await gqlData(
    url,
    `mutation ($book: ID, $mime: String, $data: String, $shareKey: String) {
  add_Cover(input: {book: $book, mime: $mime, data: $data, shareKey: $shareKey}) { _docID }
}`,
    { book: bookID, mime: cover.mime, data: cover.bytes.toString("base64"), shareKey },
  ).catch(() => null);
  return Boolean(written?.add_Cover?.length);
}

/** A deleted book's covers, cleared the same way its reading rows and highlights are. */
async function forgetCover(url: string, bookID: string) {
  const d = await gqlData(url, `query ($id: ID) { Cover(filter: {_bookID: {_eq: $id}}) { _docID } }`, { id: bookID });
  const ids = (d.Cover ?? []).map((c: any) => c._docID as string);
  if (ids.length) await gqlData(url, `mutation ($ids: [ID!]) { delete_Cover(docID: $ids) { _docID } }`, { ids });
  return { covers: ids.length };
}

async function addNode(persist = false, filtered = false): Promise<DemoNode> {
  if (nodes.nodes.length >= MAX_NODES) throw new HttpError(400, `this demo runs at most ${MAX_NODES} nodes`);
  const node = await nodes.start(persist, filtered);
  // The folder's own collections are stamped before any SDL goes in; only what it lacks is added.
  await openCollections((m, p, b, raw) => rest(node.url, m, p, b, raw), collections);
  await ensureAddedAt(node.url);
  // Peers from an earlier run are gone; pushing to them would only retry forever.
  for (const r of await nodes.replicators(node)) await rest(node.url, "DELETE", "/p2p/replicators", { ID: r.ID });
  // A shelf device takes nothing until a shelf is synced to it, so it never joins the blanket links.
  if (filtered) return node;
  for (const other of nodes.nodes) {
    if (other === node || !other.connected || other.filtered) continue;
    await nodes.link(other, node, REPLICATED);
    await nodes.link(node, other, REPLICATED);
  }
  return node;
}

async function setConnected(node: DemoNode, on: boolean) {
  // A shelf device carries one filtered replicator, made by the sync route, so nothing here touches it.
  if (node.filtered) {
    node.connected = on;
    return;
  }
  for (const other of nodes.nodes) {
    if (other === node || other.filtered) continue;
    if (on && other.connected) {
      await nodes.link(other, node, REPLICATED);
      await nodes.link(node, other, REPLICATED);
    } else if (!on) {
      await nodes.unlink(other, node).catch(() => {});
      await nodes.unlink(node, other).catch(() => {});
    }
  }
  node.connected = on;
}

const nodeView = (n: DemoNode) => ({
  name: n.name, url: n.url, port: n.port, peerId: n.peerId, addresses: n.addresses,
  connected: n.connected, exited: n.exited, filtered: n.filtered,
});

/** The keys a device's replicator carries, read off whichever node pushes to it. */
async function carriedKeys(device: DemoNode): Promise<string[]> {
  for (const from of nodes.nodes) {
    if (from === device || from.exited) continue;
    const rep = replicatorFor(await nodes.replicators(from).catch(() => []), device.peerId);
    if (rep) return filteredKeys(rep.Filters);
  }
  return [];
}

/** Every book a device holds, with the stamp its replicator would filter by. */
async function deviceBooks(device: DemoNode): Promise<{ _docID?: string; title?: string | null; [SHARE_FIELD]?: string | null }[]> {
  const d = await gqlData(device.url, `query { Book { _docID title ${SHARE_FIELD} } }`).catch(() => ({ Book: [] }));
  return (d.Book ?? []) as any[];
}

/**
 * A replicator pushes and never retracts, so a book taken off a shelf has to be deleted on the
 * device. Deleting the book cascades to its chunks, but a Highlight or Reading row is its own
 * document and would outlive the book as a passage nobody can open, so those go with it.
 */
async function pruneDevice(device: DemoNode, keys: string[]): Promise<number> {
  const stale = staleBooks(await deviceBooks(device), keys);
  for (const id of stale) {
    await gqlData(device.url, `mutation { delete_Book(docID: ${q(id)}) { _docID } }`);
    await forgetBook(device.url, id).catch(() => null);
    await forgetCover(device.url, id).catch(() => null);
  }
  return stale.length;
}

async function body(req: IncomingMessage): Promise<any> {
  const parts: Buffer[] = [];
  for await (const c of req) parts.push(c as Buffer);
  const text = Buffer.concat(parts).toString();
  return text ? JSON.parse(text) : {};
}

function send(res: ServerResponse, status: number, data: unknown) {
  res.writeHead(status, { "content-type": "application/json" });
  res.end(JSON.stringify(data));
}

/** A phone that opened the bare address gets one field for the token its terminal printed; nothing else is served. */
function deny(res: ServerResponse, api: boolean) {
  if (api) return send(res, 401, { error: "this server wants the token its terminal printed" });
  res.writeHead(401, { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" });
  res.end(`<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Folio · token</title>
<body style="margin:0;display:grid;place-items:center;min-height:100vh;font:16px/1.6 Georgia,serif;background:#faf7f2;color:#221e19">
<form style="display:grid;gap:12px;width:min(320px,86vw)">
<h1 style="margin:0;font-size:22px">Folio is private</h1>
<p style="margin:0;color:#6b635a">Type the token this server printed, or open the link it printed.</p>
<input name="${TOKEN_PARAM}" autocomplete="off" autocapitalize="off" spellcheck="false" placeholder="token"
 style="font:16px/1 inherit;padding:12px 14px;border:1px solid #d9d2c7;border-radius:10px;background:#fff">
<button style="font:600 16px/1 inherit;padding:12px 14px;border:0;border-radius:10px;background:#0a6f8f;color:#fff">Open</button>
</form></body></html>`);
}

/** The upload route takes raw bytes, so it may not share `body`, which parses JSON. */
async function rawBody(req: IncomingMessage): Promise<Buffer> {
  const declared = Number(req.headers["content-length"] ?? 0);
  if (declared > MAX_UPLOAD) throw new HttpError(413, "the file is larger than 64 MiB");
  const parts: Buffer[] = [];
  let size = 0;
  for await (const chunk of req) {
    size += (chunk as Buffer).length;
    if (size > MAX_UPLOAD) throw new HttpError(413, "the file is larger than 64 MiB");
    parts.push(chunk as Buffer);
  }
  return Buffer.concat(parts);
}

const TYPES: Record<string, string> = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml",
};

async function serveStatic(path: string, res: ServerResponse) {
  const rel = normalize(path === "/" ? "/index.html" : path).replace(/^(\.\.[/\\])+/, "");
  try {
    const data = await readFile(join(UI, rel));
    res.writeHead(200, { "content-type": TYPES[extname(rel)] ?? "application/octet-stream", "cache-control": "no-store" });
    res.end(data);
  } catch {
    send(res, 404, { error: "not found" });
  }
}

type Handler = (m: string[], req: IncomingMessage, url: URL) => Promise<unknown>;
const routes: [string, RegExp, Handler][] = [];
const route = (method: string, pattern: string, h: Handler) =>
  routes.push([method, new RegExp(`^${pattern.replace(/:\w+/g, "([^/]+)")}$`), h]);

route("GET", "/api/state", async () => ({
  binary: BINARY, embedding, articleID, schemas, maxChars: BOOK_MAX_CHARS, articleMaxChars: ARTICLE_MAX_CHARS,
  replicated: REPLICATED, catalog: CATALOG, nodes: nodes.nodes.map(nodeView),
}));

/** How a phone reaches this server: the URLs the terminal printed, and the QR of the first one to scan. */
route("GET", "/api/share", async () => {
  const urls = exposed(HOST) ? shareUrls(HOST, PORT, localAddresses(), TOKEN) : [];
  // The code carries the token, so scanning it is the whole of the visit and nothing is typed on the phone.
  return { urls, qr: urls.length ? qrSvg(qrMatrix(urls[0]), "Open Folio on your phone") : "" };
});

route("POST", "/api/nodes", async (_m, req) => nodeView(await addNode(false, Boolean((await body(req)).filtered))));
/** What a device holds: its own rows, the keys its replicator carries, and which shelves those keys make. */
route("GET", "/api/nodes/:n/shelf", async ([n]) => {
  const device = nodes.get(n);
  const library = nodes.get("db0").url;
  const keys = await carriedKeys(device);
  const shelves = await shelfShares(library, await listShelves(library));
  return {
    device: n,
    filtered: device.filtered,
    keys,
    shelves: shelvesHeld(shelves, keys),
    share: await deviceShare(device.url).catch(() => null),
    // A replicator pushes but never retracts, so a book that left the shelf stays until it is deleted here.
    heldBack: leftBehind(await deviceBooks(device), keys),
    unshareable: await unstampedBooks(library).catch(() => []),
  };
});
route("POST", "/api/nodes/:n/stop", async ([n]) => {
  if (n === "db0") throw new HttpError(400, "db0 holds the library; it stays up");
  await nodes.stop(n);
  return { ok: true };
});
route("POST", "/api/nodes/:n/connect", async ([n]) => (await setConnected(nodes.get(n), true), { ok: true }));
route("POST", "/api/nodes/:n/disconnect", async ([n]) => (await setConnected(nodes.get(n), false), { ok: true }));
route("GET", "/api/nodes/:n/log", async ([n]) => ({ log: nodes.get(n).log }));
route("GET", "/api/nodes/:n/replicators", async ([n]) => nodes.replicators(nodes.get(n)));

route("POST", "/api/:n/gql", async ([n], req) => {
  const b = await body(req);
  return gql(nodes.get(n).url, b.query, b.variables);
});

route("GET", "/api/:n/books", async ([n]) => {
  const url = nodes.get(n).url;
  const books = await listBooks(url, embedding.ok);
  // The shelf already knows every body's length, so progress needs no second read.
  const progress = await progressByBook(url, new Map(books.map((b: any) => [b.docID, b.size as number])));
  const covered = await coveredBooks(url);
  return books.map((b: any) => ({
    ...b,
    percent: progress.get(b.docID)?.percent ?? 0,
    updatedAt: progress.get(b.docID)?.updatedAt ?? null,
    hasCover: covered.has(b.docID),
  }));
});
route("POST", "/api/:n/books", async ([n], req) => {
  const b = await body(req);
  const book = b.gutenberg
    ? await fetchGutenberg(Number(b.gutenberg))
    : b.raw
      ? cleanGutenberg(String(b.text ?? ""), { id: 0, title: b.title || "Untitled", author: b.author || "you", size: "" })
      : { title: b.title || "Untitled", author: b.author || "you", body: String(b.text ?? "").trim() };
  if (!book.body) throw new HttpError(400, "the text is empty");
  return { ...(await addBook(nodes.get(n).url, book.title, book.author, book.body)), title: book.title, size: book.body.length };
});
route("GET", "/api/:n/books/:id", async ([n, id]) => getBook(nodes.get(n).url, id));
route("POST", "/api/:n/books/:id/edit", async ([n, id], req) => {
  const b = await body(req);
  const out = await editDoc(nodes.get(n).url, "Book", id, String(b.body));
  cacheForget(nodes.get(n).url, id);
  return out;
});
route("GET", "/api/:n/books/:id/chunks", async ([n, id], _req, _url) => {
  const snap = await snapshotOf(nodes.get(n).url, id, embedding.ok);
  return {
    docID: id,
    total: snap.chunks.length,
    embedded: snap.withVector ? snap.chunks.filter((c) => snap.withVector?.has(c._docID)).length : null,
    chunks: snap.chunks.map((c) => ({
      _docID: c._docID,
      hash: c.hash,
      text: c.text,
      chars: (c.text ?? "").length,
      hasVector: snap.withVector ? snap.withVector.has(c._docID) : null,
    })),
    query: chunkListQuery(id),
    vectorsQuery: embedding.ok ? chunkVectorQuery(id) : "",
  };
});
/** The passages of a book as the reader may pick one: a paragraph, with the offset its text starts at. */
route("GET", "/api/:n/books/:id/passages", async ([n, id]) => {
  const url = nodes.get(n).url;
  const d = await gqlData(url, `query { Book(docID: ${q(id)}) { _docID title body } }`);
  const book = d.Book?.[0];
  if (!book) throw new HttpError(404, "no such book on this node");
  const body = String(book.body ?? "");
  return { docID: id, title: book.title, length: body.length, passages: passagesOf(body).slice(0, 40) };
});
/** One passage rewritten in the Book body, with the chunk collection read before and after the write. */
route("POST", "/api/:n/books/:id/passage", async ([n, id], req) => {
  const b = await body(req);
  const url = nodes.get(n).url;
  const out = await editPassage(
    url,
    id,
    { at: Number(b.at ?? 0) || 0, old: String(b.old ?? ""), text: String(b.text ?? "") },
    embedding.ok,
  ).catch((e) => {
    if (e instanceof DefraError) throw new HttpError(400, e.message);
    throw e;
  });
  cacheForget(url, id);
  return out;
});
route("GET", "/api/:n/chunks/:id/vector", async ([n, id]) => ({ vector: await chunkVector(nodes.get(n).url, id) }));
route("DELETE", "/api/:n/books/:id", async ([n, id]) => {
  const url = nodes.get(n).url;
  const out = await gqlData(url, `mutation { delete_Book(docID: ${q(id)}) { _docID } }`);
  // A stale Reading or Place row would keep the deleted book on "Continue reading" as an untitled entry.
  const forgotten = await forgetBook(url, id);
  // The cover holds the book's image, so it goes with it or the bytes are never read again.
  const covers = await forgetCover(url, id);
  // A membership outliving the book would keep its slot on a shelf with nothing behind it.
  const shelved = await forgetShelfEntries(url, id);
  cacheForget(url, id);
  return { ...out, ...forgotten, ...covers, ...shelved };
});

/** The book's own cover image, cached for a day since a book's cover never changes. */
route("GET", "/api/:n/books/:id/cover", async ([n, id]) => {
  const d = await gqlData(nodes.get(n).url, `query ($id: ID) { Cover(filter: {_bookID: {_eq: $id}}) { mime data } }`, { id });
  const cover = d.Cover?.[0];
  if (!cover?.data) throw new HttpError(404, "this book has no cover");
  return new Raw(Buffer.from(cover.data, "base64"), cover.mime || "application/octet-stream", { "cache-control": "max-age=86400" });
});

route("POST", "/api/:n/upload", async ([n], req) => {
  const header = String(req.headers["x-filename"] ?? "");
  let name = header;
  try {
    name = decodeURIComponent(header);
  } catch {
    // A header that is not valid percent-encoding is the client's mistake, not a crash.
    throw new HttpError(400, "x-filename is not URI-encoded");
  }
  const bytes = await rawBody(req);
  let file: Upload;
  try {
    file = parseUpload(name, bytes);
  } catch (e) {
    throw new HttpError(400, (e as Error).message);
  }
  if (!file.body.trim()) throw new HttpError(400, "the file has no text");
  const added = await addBook(nodes.get(n).url, file.title, file.author, file.body).catch((e) => {
    if (isRetiredID(e)) throw new HttpError(409, "This book was deleted before and its ID is retired; try again");
    throw e;
  });
  const hasCover = await saveCover(nodes.get(n).url, added.docID, file.cover);
  return { ...added, title: file.title, author: file.author, size: file.body.length, hasCover };
});

route("GET", "/api/:n/books/:id/pages", async ([n, id], _req, url) => {
  const from = Number(url.searchParams.get("from") ?? 0) || 0;
  const count = Math.min(6, Math.max(1, Math.round(Number(url.searchParams.get("count") ?? 2)) || 2));
  return pagesOf(nodes.get(n).url, id, from, count, pageSize(url.searchParams.get("size")));
});
route("GET", "/api/:n/books/:id/locate", async ([n, id], _req, url) =>
  locateOffset(nodes.get(n).url, id, Number(url.searchParams.get("offset") ?? 0) || 0, pageSize(url.searchParams.get("size"))));
route("GET", "/api/:n/books/:id/progress", async ([n, id]) => progressOf(nodes.get(n).url, id));
route("PUT", "/api/:n/books/:id/progress", async ([n, id], req) => {
  const b = await body(req);
  // The node the call came in on is the device that owns the row, so two devices never share one.
  return saveProgress(nodes.get(n).url, id, Number(b.offset ?? 0) || 0, n);
});
route("GET", "/api/:n/reading", async ([n]) => readingList(nodes.get(n).url));
/** The shelf's small strip: per-day reading summed over every device, and the per-device split behind it. */
route("GET", "/api/:n/activity", async ([n], _req, url) => {
  const days = Math.min(366, Math.max(1, Math.round(Number(url.searchParams.get("days") ?? 30)) || 30));
  // The day is the reader's local one, so a browser that is not on the server's clock says which day it is.
  const asked = url.searchParams.get("today") ?? "";
  const summary = await activitySummaryOf(nodes.get(n).url, isDay(asked) ? asked : dayOf(), days);
  const device = url.searchParams.get("device") ?? "";
  return device ? { ...summary, deviceSeconds: await readToday(nodes.get(n).url, device, summary.today) } : summary;
});
/** The node the call came in on is the device that owns the row, so two devices never write one. */
route("PUT", "/api/:n/activity", async ([n], req) => {
  const b = await body(req);
  const day = String(b.day ?? "");
  if (!isDay(day)) throw new HttpError(400, "send the day as YYYY-MM-DD");
  if (!(Number(b.seconds) > 0) && !(Number(b.pages) > 0)) throw new HttpError(400, "send seconds or pages");
  // A row's device is the node the call came in on, so a body naming another device is refused rather than torn.
  const device = String(b.device ?? n);
  if (device !== n) throw new HttpError(400, `this node is ${n}; write its own day`);
  return recordActivity(nodes.get(n).url, {
    device,
    day,
    seconds: Number(b.seconds ?? 0) || 0,
    pages: Number(b.pages ?? 0) || 0,
    book: String(b.book ?? ""),
  });
});
route("GET", "/api/:n/stats", async ([n], _req, url) => {
  const node = nodes.get(n).url;
  // The card's "today" is the reader's day, so a browser in another zone says which one it is.
  const asked = url.searchParams.get("today") ?? "";
  const day = isDay(asked) ? asked : dayOf();
  // The devices page refreshes every device, so one request carries all three counts and the open book.
  const books = await listBooks(node, embedding.ok);
  // The sizes the shelf already has stand in for the bodies, so the reading list reads none.
  const sizes = new Map(books.map((b: any) => [b.docID as string, b.size as number]));
  const [reading, highlights] = await Promise.all([readingList(node, sizes), allHighlights(node)]);
  const top = reading[0];
  return {
    books: books.length,
    passages: books.reduce((sum: number, b: any) => sum + (b.chunks ?? 0), 0),
    highlights: highlights.length,
    reading: top ? { title: top.title, percent: top.percent } : null,
    todaySeconds: await readToday(node, n, day),
  };
});

route("GET", "/api/:n/books/:id/highlights", async ([n, id]) => highlightsOf(nodes.get(n).url, id));
route("POST", "/api/:n/books/:id/highlights", async ([n, id], req) => {
  const b = await body(req);
  const start = Math.max(0, Math.round(Number(b.start ?? 0)) || 0);
  const end = Math.max(start, Math.round(Number(b.end ?? start)) || start);
  if (typeof b.text !== "string" || !b.text) throw new HttpError(400, "send the highlighted text");
  return addHighlight(nodes.get(n).url, id, {
    start,
    end,
    text: b.text,
    note: typeof b.note === "string" ? b.note : undefined,
    color: typeof b.color === "string" ? b.color : undefined,
  });
});
route("PATCH", "/api/:n/highlights/:hid", async ([n, hid], req) => {
  const b = await body(req);
  return editHighlight(
    nodes.get(n).url,
    hid,
    typeof b.note === "string" ? b.note : undefined,
    typeof b.color === "string" ? b.color : undefined,
  );
});
route("DELETE", "/api/:n/highlights/:hid", async ([n, hid]) => deleteHighlight(nodes.get(n).url, hid));
route("GET", "/api/:n/highlights", async ([n]) => allHighlights(nodes.get(n).url));

route("GET", "/api/:n/shelves", async ([n]) => listShelves(nodes.get(n).url));
/** One shelf's books and everything read from them, pushed to one device and to nothing else. */
route("POST", "/api/:n/shelves/:name/sync", async ([n, name], req) => {
  const source = nodes.get(n);
  const named = String((await body(req)).device ?? "");
  if (!nodes.nodes.some((x) => x.name === named)) throw new HttpError(404, `no device ${named}`);
  const device = nodes.get(named);
  if (device === source) throw new HttpError(400, "a shelf is synced to another device");
  if (!device.filtered) throw new HttpError(400, `${device.name} already holds the whole library, so there is no shelf to send`);
  const shelf = (await listShelves(source.url)).find((s) => s.name === name);
  if (!shelf) throw new HttpError(404, `no shelf “${name}” on ${source.name}`);
  const stamps = await bookStamps(source.url, shelf.books ?? []);
  const made = await replaceReplicator(source.url, device.peerId, device.addresses, stamps.keys);
  const removed = await pruneDevice(device, stamps.keys);
  return { shelf: name, device: device.name, books: (shelf.books ?? []).length, keys: made.keys, removed, unshareable: stamps.unstamped };
});
route("POST", "/api/:n/shelves", async ([n], req) => createShelf(nodes.get(n).url, (await body(req)).name));
route("DELETE", "/api/:n/shelves/:name", async ([n, name]) => deleteShelf(nodes.get(n).url, name));
route("PUT", "/api/:n/shelves/:name/books/:id", async ([n, name, id]) => addToShelf(nodes.get(n).url, name, id));
route("DELETE", "/api/:n/shelves/:name/books/:id", async ([n, name, id]) => removeFromShelf(nodes.get(n).url, name, id));

route("POST", "/api/:n/ask", async ([n], req) => {
  const b = await body(req);
  const mode = askMode(b.mode);
  // Only a search that reads meaning needs the model; a keyword search is a pattern match.
  if (needsEmbedding(mode) && !embedding.ok) throw new HttpError(503, `search needs Ollama: ${embedding.reason}`);
  const text = String(b.text ?? "").trim();
  if (!text) throw new HttpError(400, "send a question in text");
  const grouped = !(b.grouped === false || b.grouped === "false" || b.grouped === 0);
  return ask(nodes.get(n).url, text, askCounts(b.books, b.passages), String(b.bookID ?? ""), grouped, mode, b.plain);
});

route("GET", "/api/:n/collections", async ([n], _req, url) => {
  const u = nodes.get(n).url;
  const docID = url.searchParams.get("docID") ?? "";
  const offset = Number(url.searchParams.get("offset") ?? 0);
  const limit = Math.min(200, Number(url.searchParams.get("limit") ?? 50));
  const bookQuery = `query {\n  Book {\n    _docID title author\n  }\n}`;
  const filter = docID ? `filter: {_sourceID: {_eq: ${q(docID)}}}, ` : "";
  const vec = embedding.ok ? " body_v" : "";
  const chunkQuery = `query {\n  Book__body_chunk(${filter}limit: ${limit}, offset: ${offset}) {\n    _docID _sourceID hash sourceCID text${vec}\n  }\n}`;
  const countQuery = `query { Book__body_chunk${docID ? `(filter: {_sourceID: {_eq: ${q(docID)}}})` : ""} { _docID } }`;
  const [books, chunks, all] = await Promise.all([gql(u, bookQuery), gql(u, chunkQuery), gqlData(u, countQuery)]);
  const rows = (chunks.data?.Book__body_chunk ?? []).map((c: any) => ({
    ...c, body_v: undefined, vecPreview: c.body_v?.slice(0, 12) ?? null, dims: c.body_v?.length ?? 0,
  }));
  return {
    books: books.data?.Book ?? [], bookQuery, bookMs: books.ms,
    chunks: rows, chunkQuery, chunkMs: chunks.ms, total: all.Book__body_chunk.length,
    errors: [...(books.errors ?? []), ...(chunks.errors ?? [])],
  };
});

route("POST", "/api/:n/search", async ([n], req) => {
  if (!embedding.ok) throw new HttpError(400, `search is off: ${embedding.reason}`);
  const b = await body(req);
  return search(nodes.get(n).url, String(b.q ?? ""), b.mode === "passages" ? "passages" : "books", Math.min(100, Math.max(1, Math.round(Number(b.k)) || 5)), b.explain !== false);
});

// The search already returned the query it ran; this runs that same text again with execute explain.
route("POST", "/api/:n/explain", async ([n], req) => {
  const b = await body(req);
  const query = String(b.query ?? "");
  if (!query.trim()) throw new HttpError(400, "send the query to explain");
  const explained = withExplain(query);
  // A query the search ran with variables must be re-run with the same ones, or it is a different query.
  const vars = b.variables && typeof b.variables === "object" && !Array.isArray(b.variables) ? (b.variables as Record<string, unknown>) : undefined;
  const res = await gql(nodes.get(n).url, explained, vars);
  const facts = explainFacts(res);
  return { query: explained, ms: res.ms, facts, explain: res.data ?? null, errors: res.errors ?? [], warnings: res.extensions ?? null };
});

// One stored passage's neighbours, across every book unless the reader asked for other books only.
route("POST", "/api/:n/similar", async ([n], req) => {
  const b = await body(req);
  return moreLikeThis(
    nodes.get(n).url,
    { chunkID: b.chunkID ? String(b.chunkID) : "", highlightID: b.highlightID ? String(b.highlightID) : "" },
    similarLimit(b.limit),
    similarOtherBooks(b.otherBooksOnly),
  );
});

route("GET", "/api/article", async () => ({
  docID: articleID,
  nodes: await Promise.all(
    nodes.nodes.map(async (n) => ({ ...nodeView(n), state: await articleOn(n).catch((e) => ({ error: String(e.message) })) })),
  ),
}));
route("POST", "/api/article/:n/save", async ([n], req) => {
  const b = await body(req);
  return saveArticle(nodes.get(n), articleID, String(b.body));
});
route("POST", "/api/article/race", async (_m, req) => {
  const b = await body(req);
  const [x, y] = [nodes.get(b.a), nodes.get(b.b)];
  const [ra, rb] = await Promise.allSettled([saveArticle(x, articleID, b.textA), saveArticle(y, articleID, b.textB)]);
  const out = (r: PromiseSettledResult<any>) => (r.status === "fulfilled" ? r.value : { error: String(r.reason?.message) });
  return { a: out(ra), b: out(rb) };
});
route("GET", "/api/storage", async () => snapshot(nodes.get("db0").url));
route("POST", "/api/article/reset", async () => saveArticle(nodes.get("db0"), articleID, ARTICLE_TEXT));

const server = createServer(async (req, res) => {
  const url = new URL(req.url ?? "/", "http://x");
  const api = url.pathname.startsWith("/api/");
  if (TOKEN && !authorized(presented(url.searchParams, req.headers.cookie), TOKEN)) return deny(res, api);
  // The first visit carries the token in the URL and leaves it in a cookie, so the share link above is not needed again.
  if (TOKEN && url.searchParams.get(TOKEN_PARAM) === TOKEN) res.setHeader("set-cookie", tokenCookie(TOKEN));
  if (!api) return serveStatic(url.pathname, res);
  for (const [method, re, h] of routes) {
    const m = url.pathname.match(re);
    if (!m || method !== req.method) continue;
    try {
      const out = await h(m.slice(1).map(decodeURIComponent), req, url);
      if (out instanceof Raw) {
        res.writeHead(200, { "content-type": out.type, "content-length": String(out.body.length), ...out.headers });
        return res.end(out.body);
      }
      return send(res, 200, out);
    } catch (e) {
      const err = e as (HttpError | ShareError | SimilarError) & { code?: string };
      // A storage error says why in `code`, so the view can explain a missing data folder instead of printing ENOENT.
      return send(res, err.status ?? 500, err.code ? { error: err.message, code: err.code } : { error: err.message });
    }
  }
  send(res, 404, { error: `no route ${req.method} ${url.pathname}` });
});

async function boot() {
  embedding = await checkOllama();
  // A collection a shelf's replicator carries is shared; the one list of those is shelf-share's, so they cannot drift.
  collections = [
    ["Book", bookSdl(embedding.ok ? embedding.dimensions : 0, embedding.model)],
    ["Article", ARTICLE_SDL],
    ["Reading", READING_SDL],
    ["Place", PLACE_SDL],
    ["Highlight", HIGHLIGHT_SDL],
    ["Cover", COVER_SDL],
    ["Shelf", SHELF_SDL],
    ["ShelfEntry", SHELF_ENTRY_SDL],
    ["ReadingDay", READING_DAY_SDL],
  ].map(([name, sdl]) => ({ name: String(name), sdl: String(sdl), shared: SHARED_COLLECTIONS.includes(String(name)) }));
  schemas = schemasOf(collections);
  const db0 = await addNode(true);
  articleID = (await articleOn(db0)).docID ?? (await createArticle(db0));
  await new Promise<void>((ok) => server.listen(PORT, HOST, ok));
  const search = embedding.ok ? "on" : `off: ${embedding.reason}`;
  const urls = shareUrls(HOST, PORT, localAddresses(), TOKEN);
  // A wildcard host names no address of its own, so the URL it prints is the first real one.
  const shown = exposed(HOST) ? (urls[0] ?? `http://${HOST}:${PORT}`) : `http://${HOST}:${PORT}`;
  console.log(`chunk demo on ${shown}  (db0 at ${db0.url}, search ${search})`);
  if (exposed(HOST)) {
    if (!urls.length) console.log("no IPv4 address on this machine, so there is no phone URL to print");
    else {
      for (const u of urls) console.log(`  phone: ${u}`);
      for (const line of qrLines(qrMatrix(urls[0]))) console.log(line);
    }
  }
}

let stopping = false;
async function shutdown() {
  if (stopping) return;
  stopping = true;
  server.close();
  await nodes.stopAll();
  process.exit(0);
}
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);

boot().catch(async (e) => {
  console.error(`chunk demo failed to start: ${e.message}`);
  await nodes.stopAll();
  process.exit(1);
});
