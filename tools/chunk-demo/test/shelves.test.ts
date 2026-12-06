import { test } from "node:test";
import assert from "node:assert/strict";
import { BUILT_IN_SHELVES, cleanName, groupShelves, isBuiltIn, type ShelfEntryRow } from "../lib/shelves.ts";

const entry = (shelf: string, bookID: string): ShelfEntryRow => ({ _docID: `${shelf}-${bookID}`, shelf, bookID });

test("the two built-in shelves are always listed, in order, even with no entries", () => {
  const shelves = groupShelves([]);
  assert.deepEqual(shelves.map((s) => s.name), ["To read", "Favorites"]);
  assert.deepEqual(shelves.map((s) => s.books), [[], []]);
  assert.deepEqual(BUILT_IN_SHELVES, ["To read", "Favorites"]);
});

test("entries group by shelf, with a custom shelf between the built-ins and after them by name", () => {
  const shelves = groupShelves([
    entry("To read", "b1"),
    entry("To read", "b2"),
    entry("Favorites", "b3"),
    entry("Winter", "b4"),
    entry("Beach reads", "b5"),
  ]);
  assert.deepEqual(shelves.map((s) => s.name), ["To read", "Favorites", "Beach reads", "Winter"]);
  assert.deepEqual(shelves[0].books, ["b1", "b2"]);
  assert.deepEqual(shelves[1].books, ["b3"]);
  assert.deepEqual(shelves.find((s) => s.name === "Winter")!.books, ["b4"]);
});

test("two devices each adding one book leave one membership, and the first order stands", () => {
  const shelves = groupShelves([entry("To read", "b1"), entry("To read", "b1"), entry("To read", "b2")]);
  assert.deepEqual(shelves[0].books, ["b1", "b2"]);
});

test("a shelf document with no entries still gets a tab, and a built-in is never duplicated by a document", () => {
  const shelves = groupShelves([entry("Winter", "b1")], ["Winter", "To read", "Favorites", "Spring"]);
  assert.deepEqual(shelves.map((s) => s.name), ["To read", "Favorites", "Spring", "Winter"]);
  assert.deepEqual(shelves.find((s) => s.name === "Spring")!.books, []);
  assert.equal(shelves.filter((s) => s.name === "To read").length, 1);
});

test("an entry with no shelf or no book is dropped rather than listed", () => {
  const shelves = groupShelves([
    { _docID: "a", shelf: "", bookID: "b1" },
    { _docID: "b", shelf: "Winter", bookID: "" },
    { _docID: "c", bookID: "b2" },
    entry("Winter", "b3"),
  ]);
  assert.deepEqual(shelves.map((s) => s.name), ["To read", "Favorites", "Winter"]);
  assert.deepEqual(shelves.find((s) => s.name === "Winter")!.books, ["b3"]);
});

test("a shelf name is one trimmed line, and the built-ins are recognised in any spacing", () => {
  assert.equal(cleanName("  Beach   reads \n"), "Beach reads");
  assert.equal(cleanName(undefined), "");
  assert.equal(cleanName(42), "42");
  assert.equal(isBuiltIn("  to   read "), false, "case is the name, so only the exact spelling is built in");
  assert.equal(isBuiltIn("  To   read "), true);
  assert.equal(isBuiltIn("Favorites"), true);
  assert.equal(isBuiltIn("Winter"), false);
});
