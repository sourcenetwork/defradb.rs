import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { toMarkdownish } from "../lib/gutenberg.ts";
import { dayOf } from "../lib/activity.ts";

const PORT = 7790 + Math.floor(Math.random() * 100);
const BASE = `http://127.0.0.1:${PORT}`;
let server: ChildProcess;
const DATA = mkdtempSync(join(tmpdir(), "chunk-demo-test-"));

const BOOK = `# Rivers

Rivers start as threads of rain that the ground cannot hold. A spring on a hillside feeds the first channel.

# The sea

Where a river meets the sea it slows and drops the sand it carried, and over years the sand builds a delta.`;

async function call(path: string, body?: unknown) {
  const res = await fetch(BASE + path, body === undefined ? {} : {
    method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(body),
  });
  const data = await res.json();
  assert.ok(res.ok, `${path}: ${data.error}`);
  return data;
}

async function callWith(method: string, path: string, body?: unknown) {
  const res = await fetch(BASE + path, {
    method, headers: body === undefined ? {} : { "content-type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json();
  assert.ok(res.ok, `${method} ${path}: ${data.error}`);
  return data;
}

/** The upload route reads raw bytes and names the file in a header. */
async function upload(path: string, name: string, text: string) {
  const res = await fetch(BASE + path, {
    method: "POST", headers: { "content-type": "application/octet-stream", "x-filename": encodeURIComponent(name) }, body: text,
  });
  const data = await res.json();
  assert.ok(res.ok, `upload ${name}: ${data.error}`);
  return data;
}

before(async () => {
  server = spawn(process.execPath, [join(import.meta.dirname, "..", "server.ts")], {
    // Its own data dir, so a demo already running on .cache/data doesn't hold the lock.
    env: { ...process.env, CHUNK_DEMO_PORT: String(PORT), CHUNK_DEMO_DATA: DATA },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let out = "";
  await new Promise<void>((ok, fail) => {
    const t = setTimeout(() => fail(new Error(`server did not start:\n${out}`)), 40000);
    const see = (b: Buffer) => {
      out += b.toString();
      if (out.includes("chunk demo on")) (clearTimeout(t), ok());
      if (out.includes("failed to start")) (clearTimeout(t), fail(new Error(out)));
    };
    server.stdout!.on("data", see);
    server.stderr!.on("data", see);
  });
});

after(async () => {
  server.kill("SIGTERM");
  await new Promise((r) => server.once("exit", r));
  rmSync(DATA, { recursive: true, force: true });
});

test("chapter lines become headings and a table of contents does not", () => {
  const out = toMarkdownish("CONTENTS\n\nCHAPTER I.\n\nCHAPTER II.\n\nCHAPTER III.\n\nCHAPTER I.\n\nIt was a\nwrapped line.");
  assert.equal(out, "CONTENTS\n\nCHAPTER I.\n\nCHAPTER II.\n\nCHAPTER III.\n\n# CHAPTER I.\n\nIt was a wrapped line.");
});

test("one node starts with the schema and the article", async () => {
  const s = await call("/api/state");
  assert.equal(s.nodes.length, 1);
  assert.match(s.schemas, /@chunk/);
  assert.match(s.schemas, /type Reading/);
  assert.match(s.schemas, /type Highlight/);
  assert.match(s.schemas, /type Shelf/);
  assert.match(s.schemas, /type ShelfEntry/);
  // A day's reading replicates too, or each device would count only its own time.
  assert.match(s.schemas, /type ReadingDay/);
  assert.ok(s.replicated.includes("ReadingDay"));
  // A shelf's membership replicates, or two devices would keep separate shelves.
  assert.ok(s.replicated.includes("Shelf") && s.replicated.includes("ShelfEntry"));
  assert.ok(s.articleID.startsWith("bae-"));
});

test("a small book gets its chunks, an edit swaps one, and search finds it", async () => {
  const added = await call("/api/db0/books", { title: "Rivers", author: "test", text: BOOK });
  const cols = await call(`/api/db0/collections?docID=${added.docID}`);
  assert.equal(cols.total, added.chunks);
  assert.ok(added.chunks >= 1);
  const book = await call(`/api/db0/books/${added.docID}`);
  const edited = await call(`/api/db0/books/${added.docID}/edit`, { body: book.body.replace("drops the sand", "drops the silt") });
  assert.equal(edited.created.length, edited.deleted.length);
  const s = await call("/api/state");
  if (!s.embedding.ok) return;
  for (let i = 0; i < 120; i++) {
    const books = await call("/api/db0/books");
    if (books.every((b: any) => b.unembedded === 0)) break;
    await new Promise((r) => setTimeout(r, 500));
  }
  const r = await call("/api/db0/search", { q: "how a delta forms", mode: "passages", k: 1 });
  assert.equal(r.rows[0]._sourceID, added.docID);
});

test("the same file uploaded again after a delete is a new book", async () => {
  const text = "# Again\n\nA small file that is read, deleted and uploaded a second time.\n";
  const first = await upload("/api/db0/upload", "again.md", text);
  await callWith("DELETE", `/api/db0/books/${first.docID}`);
  const second = await upload("/api/db0/upload", "again.md", text);
  assert.notEqual(second.docID, first.docID);
  const listed = (await call("/api/db0/books")).find((b: any) => b.docID === second.docID);
  assert.ok(listed.addedAt);
});

test("an uploaded markdown file lands as a book with pages", async () => {
  const up = await upload("/api/db0/upload", "rivers.md", "# Rivers\n\nRivers start as threads of rain.\n\nA spring feeds the first channel.\n");
  assert.equal(up.title, "Rivers");
  assert.equal(up.author, "unknown");
  assert.ok(up.size > 0);
  assert.ok(up.chunks >= 1);
  const paged = await call(`/api/db0/books/${up.docID}/pages?size=s&count=1`);
  assert.equal(paged.total >= 1, true);
  assert.equal(paged.pages[0].index, 0);
  assert.equal(paged.pages[0].chapter, "Rivers");
  const at = await call(`/api/db0/books/${up.docID}/locate?offset=${paged.pages[0].start}&size=s`);
  assert.equal(at.page, 0);
});

test("progress saves, reads back and reaches the shelf", async () => {
  const added = await call("/api/db0/books", { title: "Progress", author: "test", text: BOOK });
  const saved = await callWith("PUT", `/api/db0/books/${added.docID}/progress`, { offset: 20 });
  assert.equal(saved.offset, 20);
  assert.equal(saved.page, 0);
  // The row belongs to the device the call came in on.
  assert.equal(saved.device, "db0");
  const again = await callWith("PUT", `/api/db0/books/${added.docID}/progress`, { offset: 40 });
  assert.equal(again.offset, 40);
  const read = await call(`/api/db0/books/${added.docID}/progress`);
  assert.equal(read.offset, 40);
  assert.ok(read.total >= 1);
  const shelf = await call("/api/db0/books");
  const row = shelf.find((b: any) => b.docID === added.docID);
  assert.ok(row.percent > 0);
  const reading = await call("/api/db0/reading");
  assert.ok(reading.some((r: any) => r.docID === added.docID));
});

test("reading time adds up over a day, across books, and a second device is a second row", async () => {
  const today = dayOf();
  const one = await call("/api/db0/books", { title: "Minutes", author: "test", text: BOOK });
  const first = await callWith("PUT", "/api/db0/activity", { day: today, seconds: 60, pages: 2, book: one.docID });
  assert.equal(first.created, true);
  assert.equal(first.device, "db0");
  assert.equal(first.seconds, 60);
  // The same device and day adds to the one row it already has.
  const second = await callWith("PUT", "/api/db0/activity", { day: today, seconds: 30, pages: 1, book: one.docID });
  assert.equal(second.created, false);
  assert.equal(second._docID, first._docID);
  assert.equal(second.seconds, 90);
  assert.equal(second.pages, 3);
  // One book read twice in a day is named once.
  assert.equal(second.books, one.docID);
  const summary = await call(`/api/db0/activity?days=7&today=${today}`);
  assert.equal(summary.today, today);
  assert.equal(summary.todaySeconds, 90);
  assert.equal(summary.todayPages, 3);
  assert.equal(summary.streak, 1);
  assert.equal(summary.days.length, 7);
  assert.equal(summary.days[6].day, today);
  assert.deepEqual(summary.days[6].devices, [{ device: "db0", seconds: 90, pages: 3 }]);
  // A device's own line is its own row, not the total.
  const mine = await call(`/api/db0/activity?days=7&today=${today}&device=db0`);
  assert.equal(mine.deviceSeconds, 90);
  const stats = await call(`/api/db0/stats?today=${today}`);
  assert.equal(stats.todaySeconds, 90);
  // A day that cannot name a day is refused rather than written as garbage.
  const bad = await fetch(`${BASE}/api/db0/activity`, {
    method: "PUT", headers: { "content-type": "application/json" }, body: JSON.stringify({ day: "today", seconds: 60 }),
  });
  assert.equal(bad.status, 400);
  const empty = await fetch(`${BASE}/api/db0/activity`, {
    method: "PUT", headers: { "content-type": "application/json" }, body: JSON.stringify({ day: today, seconds: 0, pages: 0 }),
  });
  assert.equal(empty.status, 400);
  // A device cannot write another device's row, so a day is never added to by two writers.
  const wrong = await fetch(`${BASE}/api/db0/activity`, {
    method: "PUT", headers: { "content-type": "application/json" },
    body: JSON.stringify({ device: "phone", day: today, seconds: 60 }),
  });
  assert.equal(wrong.status, 400);
});

test("a highlight is added, edited, listed and deleted", async () => {
  const added = await call("/api/db0/books", { title: "Marks", author: "test", text: BOOK });
  const made = await call(`/api/db0/books/${added.docID}/highlights`, { start: 0, end: 8, text: "# Rivers" });
  assert.equal(made.start, 0);
  assert.equal(made.note, "");
  assert.equal(made.color, "yellow");
  const edited = await callWith("PATCH", `/api/db0/highlights/${made._docID}`, { note: "a start" });
  assert.equal(edited.note, "a start");
  assert.equal(edited.color, "yellow");
  const inBook = await call(`/api/db0/books/${added.docID}/highlights`);
  assert.equal(inBook.length, 1);
  assert.equal(inBook[0]._docID, made._docID);
  const every = await call("/api/db0/highlights");
  const row = every.find((h: any) => h._docID === made._docID);
  assert.equal(row.title, "Marks");
  assert.equal(row.author, "test");
  await callWith("DELETE", `/api/db0/highlights/${made._docID}`);
  assert.deepEqual(await call(`/api/db0/books/${added.docID}/highlights`), []);
});

test("a book added to \"To read\" twice is listed once, comes off, and the tab is always there", async () => {
  // Both built-ins are listed before anything has been added to either.
  const before = await call("/api/db0/shelves");
  assert.deepEqual(before.map((s: any) => s.name).slice(0, 2), ["To read", "Favorites"]);
  const added = await call("/api/db0/books", { title: "Shelved", author: "test", text: BOOK });
  const path = `/api/db0/shelves/${encodeURIComponent("To read")}/books/${added.docID}`;
  assert.equal((await callWith("PUT", path)).added, true);
  // A second add of the same book finds the row and writes nothing.
  assert.equal((await callWith("PUT", path)).added, false);
  const mine = async () => (await call("/api/db0/shelves")).find((s: any) => s.name === "To read").books;
  assert.deepEqual((await mine()).filter((id: string) => id === added.docID), [added.docID]);
  assert.equal((await callWith("DELETE", path)).removed, 1);
  assert.deepEqual((await mine()).filter((id: string) => id === added.docID), []);
  // A shelf the reader names is created by adding to it and removed with its entries.
  const custom = await call("/api/db0/shelves", { name: "Winter" });
  assert.equal(custom.name, "Winter");
  const clash = await fetch(`${BASE}/api/db0/shelves`, {
    method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ name: "Winter" }),
  });
  assert.equal(clash.status, 409);
  const empty = await fetch(`${BASE}/api/db0/shelves`, {
    method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ name: "   " }),
  });
  assert.equal(empty.status, 400);
  const winter = `/api/db0/shelves/Winter/books/${added.docID}`;
  await callWith("PUT", winter);
  await callWith("PUT", `/api/db0/shelves/Favorites/books/${added.docID}`);
  assert.ok((await call("/api/db0/shelves")).find((s: any) => s.name === "Winter").books.includes(added.docID));
  assert.deepEqual((await callWith("DELETE", "/api/db0/shelves/Winter")).entries, 1);
  assert.ok(!(await call("/api/db0/shelves")).some((s: any) => s.name === "Winter"));
  // A deleted book leaves no membership behind to fill a shelf slot with nothing.
  await callWith("DELETE", `/api/db0/books/${added.docID}`);
  assert.ok(!(await call("/api/db0/shelves")).some((s: any) => s.books.includes(added.docID)));
  // The built-ins cannot be deleted.
  assert.equal((await fetch(`${BASE}/api/db0/shelves/Favorites`, { method: "DELETE" })).status, 400);
});

test("deleting a book takes its progress and highlights with it", async () => {
  const added = await call("/api/db0/books", { title: "Leaving", author: "test", text: BOOK });
  await callWith("PUT", `/api/db0/books/${added.docID}/progress`, { offset: 30 });
  const made = await call(`/api/db0/books/${added.docID}/highlights`, { start: 0, end: 8, text: "# Rivers" });
  assert.ok((await call("/api/db0/reading")).some((r: any) => r.docID === added.docID));
  assert.ok((await call("/api/db0/highlights")).some((h: any) => h._docID === made._docID));
  const deleted = await callWith("DELETE", `/api/db0/books/${added.docID}`);
  // A save writes this device's Place row, so the cascade reports that row and no Reading row.
  assert.equal(deleted.places, 1);
  assert.equal(deleted.readings, 0);
  assert.equal(deleted.highlights, 1);
  assert.ok(!(await call("/api/db0/reading")).some((r: any) => r.docID === added.docID));
  assert.ok(!(await call("/api/db0/highlights")).some((h: any) => h.bookID === added.docID));
  assert.deepEqual(await call(`/api/db0/books/${added.docID}/highlights`), []);
});

test("a storage snapshot reads db0's chunk collections from a copy", async () => {
  const snap = await call("/api/storage");
  const names = Object.values(snap.stats.collections).flatMap((c: any) => c.names ?? []);
  assert.ok(names.includes("Book__body_chunk"));
  assert.ok(snap.chunkCounts.Book__body_chunk >= 1);
});
