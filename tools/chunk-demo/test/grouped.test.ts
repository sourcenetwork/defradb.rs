import { test } from "node:test";
import assert from "node:assert/strict";
import {
  ASK_DEFAULTS,
  BOOKS_MAX,
  PASSAGES_MAX,
  PLAIN_DEFAULT,
  PLAIN_MAX,
  askCounts,
  groupedPassages,
  groupedQuery,
  groupedRefused,
  groupedUsable,
  passageQuery,
  passageRows,
  plainCount,
  plainQuery,
  plainRows,
  trimPerBook,
  vecLiteral,
} from "../lib/grouped.ts";

const VEC = [0.125, -0.5, 1];
const SHOWN = "[0.125000, -0.500000, 1.000000]";

const row = (bookID: string, n: number, sim = 0.5) => ({
  chunkID: `${bookID}-c${n}`,
  bookID,
  sim,
  text: `text ${bookID} ${n}`,
});

test("askCounts keeps books and passages inside what the page offers", () => {
  assert.deepEqual(askCounts(), ASK_DEFAULTS);
  assert.deepEqual(askCounts("2", 4), { books: 2, passages: 4 });
  assert.deepEqual(askCounts(0, 0), { books: 1, passages: 1 });
  assert.deepEqual(askCounts(BOOKS_MAX + 5, PASSAGES_MAX + 5), { books: BOOKS_MAX, passages: PASSAGES_MAX });
  assert.deepEqual(askCounts(2.6, 3.4), { books: 3, passages: 3 });
  assert.deepEqual(askCounts("", null), ASK_DEFAULTS);
  assert.deepEqual(askCounts("nonsense", undefined), ASK_DEFAULTS);
});

test("the grouped query groups books and limits the passages inside each", () => {
  const q = groupedQuery(vecLiteral(VEC), { books: 4, passages: 2 });
  assert.match(q, /groupBy: \[_sourceID\]/);
  assert.match(q, /limit: 4/);
  assert.match(q, /passages: GROUP\(limit: 2, order: \{_alias: \{score: DESC\}\}\)/);
  assert.match(q, /book: _sourceID/);
  assert.match(q, /score: SIMILARITY\(body_v: \{vector: \[0\.125000, -0\.500000, 1\.000000\]\}\)/);
  assert.match(q, /_docID text/);
});

test("the passage query reads one book only when it is named", () => {
  const wide = passageQuery(vecLiteral(VEC), 40);
  assert.match(wide, /order: \{_alias: \{sim: DESC\}\}, limit: 40\)/);
  assert.match(wide, /source \{ _docID title author \}/);
  assert.doesNotMatch(wide, /filter/);
  assert.doesNotMatch(wide, /\(\$id: String\)/);
  const one = passageQuery(vecLiteral(VEC), 10, "b1");
  assert.match(one, /query \(\$id: String\)/);
  assert.match(one, /filter: \{_sourceID: \{_eq: \$id\}\}/);
  assert.match(one, /limit: 10/);
});

test("a grouped reply flattens to its passages, in the order the node ranked the books", () => {
  const rows = groupedPassages({
    Book__body_chunk: [
      { book: "b1", passages: [{ _docID: "c1", text: "first", score: 0.9 }, { _docID: "c2", text: "second", score: 0.4 }] },
      // an unaliased GROUP comes back under its own name
      { _sourceID: "b2", GROUP: [{ _docID: "c3", text: "third", score: null }] },
      // a book the node grouped but could not fill
      { book: "b3", passages: [] },
      // a passage with no text can never be shown
      { book: "b4", passages: [{ _docID: "c5", score: 0.2 }] },
    ],
  });
  assert.deepEqual(rows.map((r) => r.chunkID), ["c1", "c2", "c3"]);
  assert.deepEqual(rows.map((r) => r.bookID), ["b1", "b1", "b2"]);
  assert.deepEqual(rows.map((r) => r.sim), [0.9, 0.4, null]);
  assert.deepEqual(rows.map((r) => r.text), ["first", "second", "third"]);
  assert.deepEqual(groupedPassages({}), []);
  assert.deepEqual(groupedPassages({ Book__body_chunk: [] }), []);
});

test("a passage reply keeps the book each passage came from", () => {
  const rows = passageRows({
    Book__body_chunk: [
      { _docID: "c1", text: "kept", _sourceID: "b1", sim: 0.75, source: { title: "One", author: "Ann" } },
      { _docID: "c2", text: "", _sourceID: "b2", sim: 0.5, source: { title: "Two", author: "Bo" } },
      // a book with no body still scores null rather than being dropped
      { _docID: "c3", text: "half", _sourceID: "b3", sim: null, source: null },
    ],
  });
  assert.deepEqual(rows, [
    { chunkID: "c1", bookID: "b1", title: "One", author: "Ann", sim: 0.75, text: "kept" },
    { chunkID: "c3", bookID: "b3", title: "", author: "", sim: null, text: "half" },
  ]);
});

test("a node that refuses the grouped plan is told apart from one that answers it", () => {
  assert.equal(groupedUsable({ Book__body_chunk: [{ book: "b1", passages: [] }] }), true);
  assert.equal(groupedUsable({ Book__body_chunk: [{ _sourceID: "b1", GROUP: [] }] }), true);
  // an empty answer is still a plan that grouped
  assert.equal(groupedUsable({ Book__body_chunk: [] }), true);
  // the old plan returns a flat list, so no row carries a passage list
  assert.equal(groupedUsable({ Book__body_chunk: [{ _docID: "c1", text: "plain" }] }), false);
  assert.equal(groupedUsable({}), false);

  assert.equal(groupedRefused({ data: { Book__body_chunk: [{ book: "b1", passages: [] }] } }), false);
  assert.equal(groupedRefused({ data: { Book__body_chunk: [{ _docID: "c1", text: "plain" }] } }), true);
  assert.equal(groupedRefused({ errors: [{ message: "groupBy is not supported" }] }), true);
  assert.equal(groupedRefused({ errors: [] , data: { Book__body_chunk: [{ book: "b1", passages: [] }] } }), false);
});

test("the flat reply is trimmed to the same books and passages a grouped one gives", () => {
  const rows = [
    row("b1", 0, 0.9),
    row("b1", 1, 0.8),
    row("b1", 2, 0.7),
    row("b1", 3, 0.6),
    row("b2", 0, 0.5),
    row("b2", 1, 0.4),
    row("b3", 0, 0.3),
    row("b4", 0, 0.2),
  ];
  const kept = trimPerBook(rows, { books: 2, passages: 2 });
  // a book with enough passages cannot fill the result by itself, and later books stop at the count
  assert.deepEqual(kept.map((r) => r.chunkID), ["b1-c0", "b1-c1", "b2-c0", "b2-c1"]);
  assert.deepEqual(trimPerBook(rows, { books: 5, passages: 3 }).map((r) => r.chunkID), [
    "b1-c0", "b1-c1", "b1-c2", "b2-c0", "b2-c1", "b3-c0", "b4-c0",
  ]);
  assert.deepEqual(trimPerBook([], { books: 5, passages: 3 }), []);
});

test("vecLiteral writes every value the node is given", () => {
  assert.equal(vecLiteral(VEC), SHOWN);
  assert.equal(vecLiteral([]), "[]");
});

test("plainCount keeps the library-wide passage count inside what the page offers", () => {
  assert.equal(plainCount(), PLAIN_DEFAULT);
  assert.equal(plainCount("7"), 7);
  assert.equal(plainCount(0), 1);
  assert.equal(plainCount(PLAIN_MAX + 20), PLAIN_MAX);
  assert.equal(plainCount(4.6), 5);
  assert.equal(plainCount(""), PLAIN_DEFAULT);
  assert.equal(plainCount(null), PLAIN_DEFAULT);
  assert.equal(plainCount("nonsense"), PLAIN_DEFAULT);
});

test("the ungrouped query ranks the whole library by similarity under one limit", () => {
  const q = plainQuery(vecLiteral(VEC), 12);
  assert.match(q, /Book__body_chunk\(order: \{_alias: \{sim: DESC\}\}, limit: 12\)/);
  assert.match(q, /sim: SIMILARITY\(body_v: \{vector: \[0\.125000, -0\.500000, 1\.000000\]\}\)/);
  // the book each passage belongs to comes from the chunk's source relation
  assert.match(q, /source \{ _docID title author \}/);
  assert.match(q, /_docID text _sourceID/);
  // one query over every book, so nothing narrows it and nothing groups it
  assert.doesNotMatch(q, /groupBy/);
  assert.doesNotMatch(q, /GROUP/);
  assert.doesNotMatch(q, /filter/);
  assert.doesNotMatch(q, /\$id/);
  // the wide read a book-less fallback uses is this same query
  assert.equal(passageQuery(vecLiteral(VEC), 12), q);
});

test("an ungrouped reply keeps the library order and names each passage's book", () => {
  const rows = plainRows({
    Book__body_chunk: [
      { _docID: "c9", text: "closest", _sourceID: "b2", sim: 0.91, source: { title: "Two", author: "Bo" } },
      { _docID: "c1", text: "next", _sourceID: "b1", sim: 0.72, source: { title: "One", author: "Ann" } },
      // the same book can hold neighbouring passages
      { _docID: "c2", text: "again", _sourceID: "b1", sim: 0.4, source: { title: "One", author: "Ann" } },
      // an unembedded passage keeps its place with a null score
      { _docID: "c5", text: "last", _sourceID: "b3", sim: null, source: { title: "Three", author: "Cy" } },
      { _docID: "c6", text: "", _sourceID: "b4", sim: 0.3, source: null },
    ],
  });
  assert.deepEqual(rows, [
    { chunkID: "c9", bookID: "b2", title: "Two", author: "Bo", sim: 0.91, text: "closest" },
    { chunkID: "c1", bookID: "b1", title: "One", author: "Ann", sim: 0.72, text: "next" },
    { chunkID: "c2", bookID: "b1", title: "One", author: "Ann", sim: 0.4, text: "again" },
    { chunkID: "c5", bookID: "b3", title: "Three", author: "Cy", sim: null, text: "last" },
  ]);
  assert.deepEqual(plainRows({}), []);
  assert.deepEqual(plainRows({ Book__body_chunk: [] }), []);
});
