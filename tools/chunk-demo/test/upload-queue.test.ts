import { test } from "node:test";
import assert from "node:assert/strict";
import { extOf, nextToUpload, progressPct, queueSummary, requeue, statusText } from "../ui/app/upload.js";

const job = (over = {}) => ({ id: "a", name: "book.epub", size: 1000, state: "waiting", chunks: 0, waiting: 0, loaded: 0, total: 0, ...over });

test("statusText names each step of one book", () => {
  assert.equal(statusText(job({ state: "waiting" })), "Waiting…");
  assert.equal(statusText(job({ state: "uploading", loaded: 250, total: 1000 })), "Uploading 25% · 0.3 KB of 1.0 KB");
  assert.equal(statusText(job({ state: "saving" })), "Saving the file on the server…");
  assert.equal(statusText(job({ state: "cutting" })), "Cutting the book into passages…");
  assert.equal(statusText(job({ state: "cut", chunks: 933 })), "Cut into 933 passages by the database");
  assert.equal(statusText(job({ state: "embedding", chunks: 933, waiting: 521 })), "Embedding 412 of 933 passages");
  assert.equal(statusText(job({ state: "ready", chunks: 933 })), "Ready");
});

test("statusText says what failed, and never an empty line", () => {
  assert.equal(statusText(job({ state: "failed", error: "This file is larger than 64 MiB." })), "This file is larger than 64 MiB.");
  assert.equal(statusText(job({ state: "failed", error: "" })), "Something went wrong.");
  assert.equal(statusText(undefined), "");
});

test("statusText reports bytes when the browser hides the total", () => {
  assert.equal(statusText(job({ state: "uploading", loaded: 4096, total: 0 })), "Uploading 4.1 KB");
});

test("progressPct rises with the work and lands on 100 when ready", () => {
  assert.equal(progressPct(job({ state: "waiting" })), 0);
  assert.equal(progressPct(job({ state: "uploading", loaded: 500, total: 1000 })), 50);
  assert.equal(progressPct(job({ state: "saving" })), 100);
  assert.equal(progressPct(job({ state: "cut", chunks: 10, waiting: 10 })), 60);
  assert.equal(progressPct(job({ state: "cut", chunks: 10, waiting: 0 })), 98);
  assert.equal(progressPct(job({ state: "ready" })), 100);
  assert.equal(progressPct(job({ state: "failed" })), 0);
  const cut = progressPct(job({ state: "cut", chunks: 10, waiting: 4 }));
  const more = progressPct(job({ state: "embedding", chunks: 10, waiting: 1 }));
  assert.ok(more > cut, "fewer passages waiting is further along");
});

test("queueSummary counts what is left and what failed", () => {
  assert.equal(queueSummary([]), "");
  assert.equal(queueSummary([job({ state: "ready" })]), "1 book added");
  assert.equal(queueSummary([job({ state: "ready" }), job()]), "1 book on the way · 2 in all");
  assert.equal(
    queueSummary([job({ state: "uploading" }), job({ state: "waiting" }), job({ id: "b", state: "failed" })]),
    "2 books on the way · 1 failed · 3 in all",
  );
  assert.equal(queueSummary([job({ id: "1", state: "ready" }), job({ id: "2", state: "ready" })]), "All 2 books added");
});

test("nextToUpload keeps the order the files were dropped in", () => {
  const q = [job({ id: "1" }), job({ id: "2" }), job({ id: "3" })];
  assert.equal(nextToUpload(q).id, "1");
  q[0].state = "uploading";
  assert.equal(nextToUpload(q).id, "2");
  q[1].state = "ready";
  q[2].state = "failed";
  assert.equal(nextToUpload(q), null);
  assert.equal(nextToUpload([]), null);
});

test("requeue sends a failed row to the back and leaves the rest alone", () => {
  const q = [job({ id: "1", state: "failed", error: "no" }), job({ id: "2" }), job({ id: "3", state: "ready" })];
  const next = requeue(q, "1");
  assert.deepEqual(next.map((j) => j.id), ["2", "3", "1"]);
  assert.equal(next[2].state, "waiting");
  assert.equal(next[2].error, "");
  assert.equal(q[0].id, "1", "the given list is not changed");
  assert.equal(requeue(q, "missing"), q);
});

test("extOf lowercases the extension, and unknown names get none of these", () => {
  assert.equal(extOf("Book.EPUB"), ".epub");
  assert.equal(extOf("notes.md"), ".md");
  assert.equal(extOf("no-extension"), ".no-extension");
  assert.equal(extOf(""), ".");
});
