import { test } from "node:test";
import assert from "node:assert/strict";
import { colorCounts, filterHighlights, hashOf, highlightsMarkdown, matchesQuery, readHash, slugOf, sortHighlights } from "../ui/app/highlights.js";

const mark = (over: Record<string, unknown> = {}) => ({
  _docID: "h",
  bookID: "b1",
  start: 0,
  end: 10,
  text: "",
  note: "",
  color: "yellow",
  createdAt: "2026-01-01T00:00:00Z",
  ...over,
});

const BOOK = [
  mark({ _docID: "a", bookID: "b1", start: 300, text: "The tea was cold.", note: "weather", createdAt: "2026-03-01T00:00:00Z" }),
  mark({ _docID: "b", bookID: "b1", start: 10, text: "A quiet morning.", note: "", color: "green", createdAt: "2026-01-01T00:00:00Z" }),
  mark({ _docID: "c", bookID: "b2", start: 500, text: "Tea and toast.", note: "breakfast", color: "blue", createdAt: "2026-02-01T00:00:00Z" }),
  mark({ _docID: "d", bookID: "b2", start: 90, text: "Nothing marked here.", note: "", color: "purple", createdAt: "2025-12-01T00:00:00Z" }),
];

const ids = (list: { _docID: string }[]) => list.map((h) => h._docID);

test("search reads the quote and the note, ignoring case and word endings", () => {
  assert.equal(matchesQuery(BOOK[0], "TEA"), true);
  assert.equal(matchesQuery(BOOK[0], "weather"), true);
  assert.equal(matchesQuery(BOOK[0], "wea"), true);
  assert.equal(matchesQuery(BOOK[0], "tea cold"), true);
  assert.equal(matchesQuery(BOOK[0], "tea warm"), false);
  assert.equal(matchesQuery(BOOK[0], ""), true);
  assert.equal(matchesQuery(mark({ text: undefined, note: undefined }), "tea"), false);
});

test("an unknown colour counts as yellow, since that is what the card is drawn as", () => {
  const counts = colorCounts(BOOK);
  assert.equal(counts.get("yellow"), 2);
  assert.equal(counts.get("green"), 1);
  assert.equal(counts.get("blue"), 1);
  assert.equal(counts.get("pink"), undefined);
});

test("newest first, with one moment's marks in reading order", () => {
  assert.deepEqual(ids(sortHighlights(BOOK, "new")), ["a", "c", "b", "d"]);
  const same = [mark({ _docID: "late", start: 40 }), mark({ _docID: "early", start: 5 })];
  assert.deepEqual(ids(sortHighlights(same, "new")), ["early", "late"]);
});

test("book position orders each book by where the mark sits in it", () => {
  assert.deepEqual(ids(sortHighlights(BOOK, "position")), ["b", "a", "d", "c"]);
});

test("filters of book, colour and words narrow together", () => {
  assert.deepEqual(ids(filterHighlights(BOOK, { book: "b1" })), ["a", "b"]);
  assert.deepEqual(ids(filterHighlights(BOOK, { color: "green" })), ["b"]);
  assert.deepEqual(ids(filterHighlights(BOOK, { q: "tea" })), ["a", "c"]);
  assert.deepEqual(ids(filterHighlights(BOOK, { q: "tea", book: "b2" })), ["c"]);
  assert.deepEqual(ids(filterHighlights(BOOK, { q: "tea", color: "green" })), []);
  assert.deepEqual(ids(filterHighlights(BOOK, {})), ["a", "c", "b", "d"]);
  assert.deepEqual(ids(filterHighlights([], { q: "tea" })), []);
});

test("the address keeps the filters, and only the ones that are not the default", () => {
  assert.equal(hashOf(readHash("#/highlights")), "#/highlights");
  assert.equal(hashOf({ q: "", book: "", color: "", sort: "new" }), "#/highlights");
  const view = { q: "tea and toast", book: "b2", color: "blue", sort: "position" };
  const hash = hashOf(view);
  assert.equal(hash, "#/highlights?q=tea+and+toast&book=b2&color=blue&sort=position");
  assert.deepEqual(readHash(hash), view);
});

test("a stale or hand-edited address falls back to the defaults it can trust", () => {
  assert.deepEqual(readHash("#/highlights?q=%20tea%20&color=BLUE&sort=sideways"), { q: "tea", book: "", color: "blue", sort: "new" });
  assert.deepEqual(readHash("#/highlights?color=purple"), { q: "", book: "", color: "", sort: "new" });
  assert.deepEqual(readHash(""), { q: "", book: "", color: "", sort: "new" });
});

test("the Markdown export reads in book order, in reading order inside each book", async () => {
  const one = { title: "Tea Book", author: "A. Writer" };
  const list = [
    mark({ _docID: "a", bookID: "b1", start: 300, text: "The tea was cold.", note: "weather", ...one }),
    mark({ _docID: "b", bookID: "b1", start: 10, text: "# A heading line\n- a list line", ...one }),
    mark({ _docID: "c", bookID: "b2", start: 5, text: "Toast.", title: "Toast Book" }),
  ];
  const chapters = async (bookID: string) => (bookID === "b1" ? [{ offset: 0, title: "Chapter One" }] : []);
  const md = await highlightsMarkdown(list, chapters, (h) => String(h.note ?? ""));
  assert.equal(md.split("\n")[0], "# Highlights");
  assert.deepEqual(md.match(/^## .*$/gm), ["## Tea Book", "## Toast Book"]);
  assert.ok(md.includes("*A. Writer*"));
  // A quote's own # and - stay text instead of opening a heading or a list in the file.
  assert.ok(md.includes("> \\# A heading line"));
  assert.ok(md.includes("> \\- a list line"));
  assert.ok(md.indexOf("> The tea was cold.") > md.indexOf("> \\# A heading line"));
  assert.ok(md.includes("\nweather\n"));
  assert.ok(md.includes("— Chapter One"));
  assert.ok(!md.includes("— ,"));
});

test("a download is named from the title, and a title with nothing usable in it still has a name", () => {
  assert.equal(slugOf("  The Tea-Book! "), "the-tea-book");
  assert.equal(slugOf("Café Society"), "cafe-society");
  assert.equal(slugOf("???"), "book");
  assert.equal(slugOf(undefined), "book");
});
