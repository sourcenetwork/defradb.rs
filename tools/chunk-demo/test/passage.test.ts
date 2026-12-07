import { test } from "node:test";
import assert from "node:assert/strict";
import {
  VECTOR_POLL_MS,
  VECTOR_POLL_TRIES,
  chunksInSpan,
  diffSnapshot,
  passagesOf,
  replacePassage,
  vectorsAwaited,
  type ChunkSnapshot,
} from "../lib/passage.ts";

const chunk = (text: string, id = `bae-${text}`) => ({ _docID: id, hash: `h-${text}`, sourceCID: "cid", text });

const snap = (chunks: ReturnType<typeof chunk>[], withVector: string[] | null = null): ChunkSnapshot => ({
  chunks,
  withVector: withVector ? new Set(withVector) : null,
});

test("the passages of a book are its paragraphs, each at the offset its text really starts at", () => {
  const body = "# One\n\nFirst paragraph.\n\n  Indented second  \n\nThird.";
  const out = passagesOf(body);
  assert.deepEqual(out.map((p) => p.text), ["First paragraph.", "Indented second", "Third."]);
  for (const p of out) assert.equal(body.slice(p.at, p.at + p.chars), p.text);
});

test("a heading is not a passage, since editing one changes the table of contents", () => {
  const out = passagesOf("# Chapter one\n\nOnly prose here.");
  assert.equal(out.length, 1);
  assert.equal(out[0].text, "Only prose here.");
});

test("a body with no paragraphs has no passages, and blank lines change nothing", () => {
  assert.deepEqual(passagesOf(""), []);
  assert.deepEqual(passagesOf("\n\n\n"), []);
  assert.deepEqual(passagesOf("# Only a heading"), []);
});

test("a passage swapped for new text replaces exactly its own characters", () => {
  const body = "One.\n\nTwo.\n\nThree.";
  const ask = { at: 6, old: "Two.", text: "Two, rewritten." };
  const out = replacePassage(body, ask);
  assert.equal(out.at, 6);
  assert.equal(out.body, "One.\n\nTwo, rewritten.\n\nThree.");
  assert.equal(out.old, "Two.");
  assert.equal(out.text, "Two, rewritten.");
});

test("a passage whose offset is stale is still found by its text, so a page open a while still saves", () => {
  const body = "One.\n\nTwo.";
  const out = replacePassage(body, { at: 0, old: "Two.", text: "Second." });
  assert.equal(out.at, 6);
  assert.equal(out.body, "One.\n\nSecond.");
});

test("a passage no longer in the book is refused rather than written somewhere else", () => {
  assert.throws(() => replacePassage("One.\n\nTwo.", { at: 0, old: "Gone.", text: "x" }), /no longer in the book/);
  assert.throws(() => replacePassage("", { at: 0, old: "x", text: "y" }), /no body/);
  assert.throws(() => replacePassage("One.", { at: 0, old: "One.", text: "   " }), /new text is empty/);
  assert.throws(() => replacePassage("One.", { at: 0, old: "", text: "x" }), /own text/);
});

test("a passage carrying CRLF line endings is written as the book stores lines", () => {
  const out = replacePassage("One.", { at: 0, old: "One.", text: "a\r\nb" });
  assert.equal(out.text, "a\nb");
});

test("the diff counts what survived by hash, what was cut anew and what was dropped", () => {
  const before = snap([chunk("a"), chunk("b")]);
  const after = snap([chunk("a"), chunk("c")]);
  const out = diffSnapshot(before, after);
  assert.equal(out.before, 2);
  assert.equal(out.total, 2);
  assert.equal(out.kept, 1);
  assert.equal(out.created, 1);
  assert.equal(out.deleted, 1);
  assert.deepEqual(out.createdChunks.map((c) => c.text), ["c"]);
  assert.deepEqual(out.deletedChunks.map((c) => c.text), ["b"]);
});

test("a surviving hash carrying other text is counted as retexted, since hash is the identity", () => {
  const before = snap([chunk("a"), chunk("b")]);
  const after = snap([{ ...chunk("z"), hash: "h-a" }, chunk("b")]);
  const out = diffSnapshot(before, after);
  assert.equal(out.kept, 2);
  assert.equal(out.retexted, 1);
});

test("a chunk cut with the same text is kept, whatever _docID the node allocated for it", () => {
  const before = snap([chunk("a", "bae-1"), chunk("b", "bae-2")]);
  const after = snap([chunk("a", "bae-9"), chunk("b", "bae-2")]);
  const out = diffSnapshot(before, after);
  assert.deepEqual([out.created, out.deleted, out.kept, out.retexted], [0, 0, 2, 0]);
  assert.equal(out.sameDocIDs, 1);
});

test("a chunk rewriting the same text keeps its _docID, and an edit elsewhere leaves it alone", () => {
  const before = snap([chunk("a"), chunk("b")]);
  const after = snap([chunk("a"), chunk("b")]);
  const out = diffSnapshot(before, after);
  assert.deepEqual([out.created, out.deleted, out.kept, out.retexted, out.sameDocIDs], [0, 0, 2, 0, 2]);
});

test("vectors are counted from the chunks the node reported as already embedded", () => {
  const before = snap([chunk("a")], ["bae-a"]);
  const after = snap([chunk("a"), chunk("c"), chunk("d")], ["bae-a", "bae-c"]);
  const out = diffSnapshot(before, after);
  assert.equal(out.created, 2);
  assert.equal(out.vectorsRecomputed, 1);
  assert.equal(out.vectorsPending, 1);
});

test("with no embedding on the node the vector counts are unknown rather than zero", () => {
  const out = diffSnapshot(snap([chunk("a")]), snap([chunk("a"), chunk("c")]));
  assert.equal(out.vectorsRecomputed, null);
  assert.equal(out.vectorsPending, null);
  assert.equal(out.created, 1);
});

test("the chunks holding a span are the ones whose text overlaps it", () => {
  const body = "aaa bbb ccc ddd";
  const chunks = [chunk("aaa bbb", "1"), chunk("ccc ddd", "2")];
  assert.deepEqual(chunksInSpan(chunks, body, 0, 3), ["1"]);
  assert.deepEqual(chunksInSpan(chunks, body, 8, 7), ["2"]);
  assert.deepEqual(chunksInSpan(chunks, body, 0, body.length), ["1", "2"]);
});

test("a chunk whose text only nearly matches is not claimed for the span", () => {
  const body = "the quick brown fox";
  const chunks = [chunk("slow green", "1"), chunk("brown", "2")];
  assert.deepEqual(chunksInSpan(chunks, body, 0, 9), []);
  assert.deepEqual(chunksInSpan(chunks, body, 10, 5), ["2"]);
});

/* ---------- the vectors an edit waits a moment for ---------- */

test("the chunks an edit still waits on are the ones without a vector", () => {
  const chunks = [chunk("a", "1"), chunk("b", "2"), chunk("c", "3")];
  assert.deepEqual(vectorsAwaited(chunks, new Set(["1", "3"])), ["2"]);
  assert.deepEqual(vectorsAwaited(chunks, new Set(["1", "2", "3"])), []);
  assert.deepEqual(vectorsAwaited(chunks, new Set()), ["1", "2", "3"]);
});

test("a node without an embedding model waits for nothing at all", () => {
  // withVector is null there, so no count of vectors is known and nothing is polled for.
  assert.deepEqual(vectorsAwaited([chunk("a", "1")], null), []);
  assert.deepEqual(vectorsAwaited([], new Set()), []);
});

test("an edit waits a bounded while, so a node that never embeds still answers", () => {
  assert.ok(VECTOR_POLL_TRIES > 0 && VECTOR_POLL_TRIES <= 20);
  assert.ok(VECTOR_POLL_MS > 0 && VECTOR_POLL_TRIES * VECTOR_POLL_MS <= 5000);
});
