import { test, before, after } from "node:test";
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { toMarkdownish } from "../lib/gutenberg.ts";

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

test("a storage snapshot reads db0's chunk collections from a copy", async () => {
  const snap = await call("/api/storage");
  const names = Object.values(snap.stats.collections).flatMap((c: any) => c.names ?? []);
  assert.ok(names.includes("Book__body_chunk"));
  assert.ok(snap.chunkCounts.Book__body_chunk >= 1);
});
