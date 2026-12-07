import { test } from "node:test";
import assert from "node:assert/strict";
import { collectionNames, restorePlan, shelfNameOf, shelfNames } from "../lib/restore.ts";
import { BUILT_IN_SHELVES } from "../lib/shelves.ts";

/** A dump as it was written before the relations: a book by its ID, a shelf entry by name. */
const dump = {
  collections: ["Article", "Book", "Cover", "Highlight", "Place", "Reading", "ReadingDay", "Shelf", "ShelfEntry"],
  docs: {
    Book: [
      { _docID: "bae-book-1", title: "Alice", author: "Lewis Carroll", body: "Down the rabbit hole", addedAt: null },
      { _docID: "bae-book-2", title: "Tides", author: "you", body: "Twice a day", addedAt: "2026-01-01T00:00:00Z" },
    ],
    Shelf: [{ _docID: "bae-shelf-1", name: "To read" }],
    ShelfEntry: [
      { _docID: "bae-entry-1", shelf: "To read", bookID: "bae-book-1" },
      { _docID: "bae-entry-2", shelf: "Winter", bookID: "bae-book-2" },
      { _docID: "bae-entry-3", shelf: "To read", bookID: "bae-gone" },
    ],
    Reading: [{ _docID: "bae-read-1", bookID: "bae-book-1", offset: 20, updatedAt: "2026-01-02T00:00:00Z" }],
    Place: [
      { _docID: "bae-place-1", bookID: "bae-book-1", device: "db0", offset: 20, updatedAt: "2026-01-02T00:00:00Z" },
      { _docID: "bae-place-2", bookID: "bae-missing", device: "db0", offset: 1, updatedAt: "2026-01-02T00:00:00Z" },
    ],
    Highlight: [{ _docID: "bae-mark-1", bookID: "bae-book-1", start: 10, end: 14, text: "cats", color: "yellow" }],
    Cover: [{ _docID: "bae-cover-1", bookID: "bae-book-2", mime: "image/jpeg", data: "/9j/4AAQ" }],
    ReadingDay: [
      { _docID: "bae-day-1", device: "db0", day: "2026-01-02", seconds: 60, pages: 2, books: "bae-book-1,bae-gone" },
    ],
    Article: [{ _docID: "bae-art-1", title: "Tides", body: "Twice a day" }],
  },
};

const shelves = new Map([
  ["To read", "bae-shelf-1"],
  ["Winter", "bae-shelf-winter"],
]);

test("the dump's collections are read whether they are names or objects", () => {
  assert.equal(collectionNames(dump).length, 9);
  assert.deepEqual(collectionNames({ collections: [{ Name: "Book" }, { name: "Shelf" }] }), ["Book", "Shelf"]);
  assert.deepEqual(collectionNames({}), []);
});

test("every book is planned first, with the fields it was created with so its ID can come back", () => {
  const plan = restorePlan(dump, shelves);
  assert.deepEqual(plan.books.map((b) => b.docID), ["bae-book-1", "bae-book-2"]);
  const { shareKey, ...fields } = plan.books[0].input as Record<string, unknown>;
  assert.deepEqual(fields, { title: "Alice", author: "Lewis Carroll", body: "Down the rabbit hole", addedAt: null });
  // A dump from before the stamp carries none, and an immutable field could never be filled in later.
  assert.match(String(shareKey), /^book-[0-9a-f-]{36}$/);
  assert.equal(plan.counts.Book, 2);
});

test("a dump's own stamps are kept, so a restored book still shares like it did", () => {
  const stamped = {
    collections: ["Book", "Highlight"],
    docs: {
      Book: [{ _docID: "bae-book-1", title: "Alice", body: "x", shareKey: "book-kept" }],
      Highlight: [{ _docID: "bae-mark-1", bookID: "bae-book-1", text: "cats", shareKey: "book-stale" }],
    },
  };
  const plan = restorePlan(stamped, shelves);
  assert.equal(plan.books[0].input.shareKey, "book-kept");
  // A row travels with its book, so the book's stamp wins over the one the dump's row carried.
  assert.equal(plan.others.find((r) => r.collection === "Highlight")!.input.shareKey, "book-kept");
});

test("two books with no stamp in the dump do not share one", () => {
  const plan = restorePlan(dump, shelves);
  assert.notEqual(plan.books[0].input.shareKey, plan.books[1].input.shareKey);
});

test("a book's rows point at the book's ID, not the old bookID string", () => {
  const plan = restorePlan(dump, shelves);
  const reading = plan.others.find((r) => r.collection === "Reading")!;
  assert.equal(reading.input.book, "bae-book-1");
  assert.equal(reading.input.bookID, undefined);
  assert.equal(reading.input.offset, 20);
  const mark = plan.others.find((r) => r.collection === "Highlight")!;
  assert.equal(mark.input.book, "bae-book-1");
  assert.equal(mark.input.text, "cats");
});

test("a shelf entry points at the shelf's document ID, and a shelf the dump never made is dropped", () => {
  const plan = restorePlan(dump, shelves);
  const entries = plan.others.filter((r) => r.collection === "ShelfEntry");
  assert.deepEqual(entries.map((e) => e.input), [
    { shelf: "bae-shelf-1", book: "bae-book-1" },
    { shelf: "bae-shelf-winter", book: "bae-book-2" },
  ]);
  assert.deepEqual(
    plan.dropped.filter((d) => d.collection === "ShelfEntry").map((d) => d.docID),
    ["bae-entry-3"],
  );
  assert.ok(plan.dropped.some((d) => d.docID === "bae-entry-3" && /bae-gone/.test(d.why)));
});

test("a row whose book is not in the dump is dropped rather than written against nothing", () => {
  const plan = restorePlan(dump, shelves);
  assert.ok(!plan.others.some((r) => r.docID === "bae-place-2"));
  assert.ok(plan.dropped.some((d) => d.collection === "Place" && d.docID === "bae-place-2" && /not in the dump/.test(d.why)));
});

test("a day keeps only the books that came back, and an article is carried whole", () => {
  const plan = restorePlan(dump, shelves);
  const day = plan.others.find((r) => r.collection === "ReadingDay")!;
  assert.equal(day.input.books, "bae-book-1");
  const article = plan.others.find((r) => r.collection === "Article")!;
  assert.deepEqual(article.input, { title: "Tides", body: "Twice a day" });
});

test("the shelves to make are the built-ins plus every name the dump uses", () => {
  assert.deepEqual(shelfNames(dump, BUILT_IN_SHELVES).sort(), ["Favorites", "To read", "Winter"]);
});

test("a membership row's shelf name is read from either shape", () => {
  assert.equal(shelfNameOf({ shelf: " To read " }), "To read");
  assert.equal(shelfNameOf({ shelf: { _docID: "x", name: "Winter" } }), "Winter");
  assert.equal(shelfNameOf({}), "");
});

test("an empty dump plans nothing and drops nothing", () => {
  const plan = restorePlan({}, shelves);
  assert.deepEqual(plan.books, []);
  assert.deepEqual(plan.others, []);
  assert.deepEqual(plan.dropped, []);
  assert.equal(plan.counts.Book, 0);
});
