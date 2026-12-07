import { test } from "node:test";
import assert from "node:assert/strict";
import { chapterTimes, counted, saveLine } from "../ui/app/book.js";
import { minutesFor } from "../ui/app/store.js";

test("a chapter runs to the next heading, so its characters are the gap between them", () => {
  const out = chapterTimes(
    [
      { title: "One", offset: 0 },
      { title: "Two", offset: 1000 },
      { title: "Three", offset: 2500 },
    ],
    4000,
  );
  assert.deepEqual(out.map((c) => c.chars), [1000, 1500, 1500]);
  assert.deepEqual(out.map((c) => c.title), ["One", "Two", "Three"]);
});

test("the last chapter runs to the end of the book", () => {
  const out = chapterTimes([{ title: "Only", offset: 250 }], 1250);
  assert.equal(out.length, 1);
  assert.equal(out[0].chars, 1000);
});

test("chapters come back in offset order however they arrive, so a gap is never negative", () => {
  const out = chapterTimes(
    [
      { title: "B", offset: 900 },
      { title: "A", offset: 100 },
    ],
    1200,
  );
  assert.deepEqual(out.map((c) => c.title), ["A", "B"]);
  assert.deepEqual(out.map((c) => c.offset), [100, 900]);
  assert.deepEqual(out.map((c) => c.chars), [800, 300]);
});

test("two headings at one offset leave the first empty rather than the second before it", () => {
  const out = chapterTimes(
    [
      { title: "Heading", offset: 500 },
      { title: "Same heading", offset: 500 },
    ],
    900,
  );
  assert.deepEqual(out.map((c) => c.chars), [0, 400]);
});

test("a heading past the end of a rewritten body is empty, not negative", () => {
  const out = chapterTimes([{ title: "Gone", offset: 5000 }], 1000);
  assert.equal(out[0].chars, 0);
});

test("a book with no chapters has no rows, and junk in the fields is read as zero", () => {
  assert.deepEqual(chapterTimes([], 1000), []);
  assert.deepEqual(chapterTimes(null, 1000), []);
  assert.deepEqual(chapterTimes(undefined, 0), []);
  const out = chapterTimes([{ title: null, offset: "nonsense" }], "nonsense");
  assert.deepEqual(out, [{ title: "", offset: 0, chars: 0, minutes: 0 }]);
});

test("a chapter's time is the shared reading pace applied to its characters", () => {
  const out = chapterTimes([{ title: "Long", offset: 0 }], 14250);
  assert.equal(out[0].minutes, minutesFor(14250));
  // 14250 characters is 2500 words, which is ten minutes at the pace the whole app uses.
  assert.equal(Math.round(out[0].minutes), 10);
});

/* ---------- what a save says it did ---------- */

/** A save as the server replies to one: the counts the panel shows and the time the whole edit took. */
const saved = (chunks: Record<string, unknown> = {}, over: Record<string, unknown> = {}) => ({
  chunks: { total: 606, before: 606, created: 1, kept: 605, deleted: 0, vectorsRecomputed: 1, vectorsPending: 0, ...chunks },
  totalMs: 1484,
  ...over,
});

test("a save names every count it has, so a reader never has to add two numbers up", () => {
  assert.equal(saveLine(saved()), "1 chunk cut anew, 605 kept, 606 chunks in the book, 1 vector recomputed, 1,484 ms");
});

test("a count of one is said in the singular, and of more in the plural", () => {
  assert.match(counted(1, "chunk cut anew", "chunks cut anew"), /^1 chunk cut anew$/);
  assert.match(counted(2, "chunk cut anew", "chunks cut anew"), /^2 chunks cut anew$/);
  assert.match(counted(0, "vector recomputed", "vectors recomputed"), /^0 vectors recomputed$/);
  assert.match(counted(1200, "chunk in the book", "chunks in the book"), /^1,200 chunks in the book$/);
});

test("a save that cut several chunks says so, and a still-waiting vector is admitted", () => {
  assert.equal(
    saveLine(saved({ created: 3, kept: 604, vectorsRecomputed: 2, vectorsPending: 1 })),
    "3 chunks cut anew, 604 kept, 606 chunks in the book, 2 vectors recomputed, 1 still waiting, 1,484 ms",
  );
});

test("a node with no embedding model reports no vector count rather than zero vectors", () => {
  const line = saveLine(saved({ vectorsRecomputed: null, vectorsPending: null }));
  assert.match(line, /no embedding on this node/);
  assert.doesNotMatch(line, /0 vectors recomputed/);
  // a reply written before the field existed reads the same way
  assert.equal(saveLine(saved({ vectorsRecomputed: undefined, vectorsPending: undefined })), line);
});

test("a save line survives a reply that is missing its counts, instead of printing NaN", () => {
  const line = saveLine({});
  assert.match(line, /^0 chunks cut anew, 0 kept, 0 chunks in the book/);
  assert.match(line, /0 ms$/);
  assert.doesNotMatch(line, /NaN|undefined|null/);
});
