import { test } from "node:test";
import assert from "node:assert/strict";
import { newestPerBook, type StoredPosition } from "../lib/reader.ts";

const at = (iso: string) => new Date(iso).toISOString();

const place = (bookID: string, device: string, offset: number, updatedAt?: string | null): StoredPosition => ({
  _docID: `p-${bookID}-${device}`,
  bookID,
  device,
  offset,
  updatedAt,
});

const reading = (bookID: string, offset: number, updatedAt?: string | null): StoredPosition => ({
  _docID: `r-${bookID}`,
  bookID,
  offset,
  updatedAt,
});

const books = (rows: ReturnType<typeof newestPerBook>) => rows.map((r) => r.bookID).sort();

test("newest per book wins, whichever device wrote it", () => {
  const rows = newestPerBook([
    place("b1", "db0", 100, at("2024-01-01T10:00:00Z")),
    place("b1", "phone", 900, at("2024-01-01T12:00:00Z")),
    place("b1", "tablet", 300, at("2024-01-01T11:00:00Z")),
    place("b2", "phone", 50, at("2024-01-01T09:00:00Z")),
  ]);
  assert.deepEqual(books(rows), ["b1", "b2"]);
  const b1 = rows.find((r) => r.bookID === "b1")!;
  // The later write wins even where an earlier one had read further.
  assert.equal(b1.offset, 900);
  assert.equal(b1.device, "phone");
  assert.equal(b1.updatedAt, at("2024-01-01T12:00:00Z"));
  assert.equal(b1._docID, "p-b1-phone");
  assert.equal(rows.find((r) => r.bookID === "b2")!.device, "phone");
});

test("a tie on updatedAt keeps the first row seen, and Place rows come before Reading ones", () => {
  const same = at("2024-02-02T08:00:00Z");
  const devices = newestPerBook([
    place("b1", "phone", 40, same),
    place("b1", "db0", 70, same),
  ]);
  assert.equal(devices.length, 1);
  assert.equal(devices[0].offset, 40);
  assert.equal(devices[0].device, "phone");
  const fallback = newestPerBook([place("b1", "phone", 40, same)], [reading("b1", 70, same)]);
  assert.equal(fallback.length, 1);
  assert.equal(fallback[0].offset, 40);
  assert.equal(fallback[0].device, "phone");
});

test("a row with no updatedAt loses to one with it, and two without keep the first", () => {
  const rows = newestPerBook([
    place("b1", "db0", 10, null),
    place("b1", "phone", 20, at("2024-03-03T00:00:00Z")),
    place("b2", "db0", 30),
    place("b2", "phone", 60, ""),
  ]);
  assert.deepEqual(books(rows), ["b1", "b2"]);
  assert.equal(rows.find((r) => r.bookID === "b1")!.offset, 20);
  // Neither of b2's rows says when it was written, so the first one stands.
  const b2 = rows.find((r) => r.bookID === "b2")!;
  assert.equal(b2.offset, 30);
  assert.equal(b2.device, "db0");
  assert.equal(b2.updatedAt, "");
});

test("a book with no Place row falls back to its old Reading row, at any age", () => {
  const rows = newestPerBook(
    [place("b1", "phone", 900, at("2024-04-04T00:00:00Z"))],
    [reading("b1", 100, at("2024-01-01T00:00:00Z")), reading("b2", 250, at("2020-01-01T00:00:00Z"))],
  );
  assert.deepEqual(books(rows), ["b1", "b2"]);
  const b1 = rows.find((r) => r.bookID === "b1")!;
  assert.equal(b1.offset, 900);
  assert.equal(b1.device, "phone");
  // b2 has only a Reading row, so it stands, and it names no device.
  const b2 = rows.find((r) => r.bookID === "b2")!;
  assert.equal(b2.offset, 250);
  assert.equal(b2.device, "");
  assert.equal(b2._docID, "r-b2");
});

test("a Reading row newer than every Place row does not win, since a Place row is a whole position", () => {
  const rows = newestPerBook(
    [place("b1", "phone", 900, at("2024-01-01T00:00:00Z"))],
    [reading("b1", 5000, at("2024-12-31T00:00:00Z"))],
  );
  assert.equal(rows.length, 1);
  assert.equal(rows[0].offset, 900);
  assert.equal(rows[0].device, "phone");
});

test("rows without a bookID are dropped, and an offset is a whole, non-negative number", () => {
  const rows = newestPerBook([
    { _docID: "x", offset: 10, updatedAt: at("2024-01-01T00:00:00Z") },
    { ...place("b1", "db0", -40, at("2024-01-01T00:00:00Z")) },
    place("b2", "db0", 12.6, at("2024-01-01T00:00:00Z")),
  ]);
  assert.deepEqual(books(rows), ["b1", "b2"]);
  assert.equal(rows.find((r) => r.bookID === "b1")!.offset, 0);
  assert.equal(rows.find((r) => r.bookID === "b2")!.offset, 13);
});

test("no rows at all gives no positions", () => {
  assert.deepEqual(newestPerBook([]), []);
  assert.deepEqual(newestPerBook([], []), []);
});

test("a highlight read through the relation carries its book's title and author, newest first", async () => {
  const { highlightRows } = await import("../lib/reader.ts");
  const rows = highlightRows([
    {
      _docID: "h1",
      bookID: "b1",
      start: 10,
      end: 20,
      text: "A quiet morning.",
      note: "",
      color: "green",
      createdAt: "2026-01-01T00:00:00Z",
      book: { _docID: "b1", title: "Alice", author: "Lewis Carroll" },
    },
    {
      _docID: "h2",
      bookID: "b2",
      start: 5,
      end: 9,
      text: "Toast.",
      note: "breakfast",
      color: "blue",
      createdAt: "2026-03-01T00:00:00Z",
      book: { _docID: "b2", title: "Tides", author: "you" },
    },
  ]);
  assert.deepEqual(rows.map((r) => r._docID), ["h2", "h1"]);
  assert.equal(rows[0].title, "Tides");
  assert.equal(rows[0].author, "you");
  assert.equal(rows[1].title, "Alice");
});

test("a highlight whose book is gone never reaches the list, since it can no longer be opened", async () => {
  const { highlightRows } = await import("../lib/reader.ts");
  const rows = highlightRows([
    { _docID: "kept", bookID: "b1", createdAt: "2026-01-01T00:00:00Z", book: { _docID: "b1", title: "Alice", author: "" } },
    { _docID: "gone", bookID: "b9", createdAt: "2026-01-01T00:00:00Z", book: null },
    { _docID: "missing", bookID: "b8", createdAt: "2026-01-01T00:00:00Z" },
  ]);
  assert.deepEqual(rows.map((r) => r._docID), ["kept"]);
  assert.deepEqual(highlightRows(undefined), []);
});
