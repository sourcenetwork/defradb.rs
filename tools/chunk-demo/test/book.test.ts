import { test } from "node:test";
import assert from "node:assert/strict";
import { chapterTimes } from "../ui/app/book.js";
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
