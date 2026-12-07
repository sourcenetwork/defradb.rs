import { test } from "node:test";
import assert from "node:assert/strict";
import {
  SHARED_COLLECTIONS,
  ShareError,
  bookStamps,
  filteredKeys,
  leftBehind,
  mergeKeys,
  needsReplicator,
  newShareKey,
  replicatorBody,
  replicatorFor,
  sameKeys,
  shareConditions,
  shareCount,
  shareKeyOf,
  shareKeyPatch,
  shelvesHeld,
  staleBooks,
  stampSplit,
} from "../lib/shelf-share.ts";
import { SHARE_FIELD } from "../lib/defra.ts";

test("a share key is one per book, and two books never share one", () => {
  const keys = new Set(Array.from({ length: 50 }, () => newShareKey()));
  assert.equal(keys.size, 50);
  for (const k of keys) assert.match(k, /^book-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/);
});

test("key sets are merged without repeats, empty entries or a different order each time", () => {
  assert.deepEqual(mergeKeys(["b", "a"], ["a", "c"], [], [""]), ["a", "b", "c"]);
  assert.deepEqual(mergeKeys([]), []);
  assert.deepEqual(mergeKeys(["b", "a"]), mergeKeys(["a", "b"]));
});

test("two key sets are the same only when they hold the same keys", () => {
  assert.equal(sameKeys(["a", "b"], ["b", "a"]), true);
  assert.equal(sameKeys(["a"], ["a", "b"]), false);
  assert.equal(sameKeys([], []), true);
  assert.equal(sameKeys(["a"], []), false);
});

test("the filter names the share stamp and the keys as a set membership", () => {
  assert.deepEqual(shareConditions(["b", "a"]), { Conditions: { [SHARE_FIELD]: { _in: ["a", "b"] } } });
  assert.equal(SHARE_FIELD, "shareKey");
});

test("one replicator carries the book, its chunks and its reading data, all under the same filter", () => {
  const body = replicatorBody(["12D3KooW@127.0.0.1:9101"], ["book-a"]);
  assert.deepEqual(body.Collections, SHARED_COLLECTIONS);
  assert.deepEqual(body.Addresses, ["12D3KooW@127.0.0.1:9101"]);
  assert.deepEqual(Object.keys(body.Filters).sort(), [...SHARED_COLLECTIONS].sort());
  for (const collection of SHARED_COLLECTIONS) {
    assert.deepEqual(body.Filters[collection], { Conditions: { shareKey: { _in: ["book-a"] } } }, collection);
  }
});

test("a replicator body copies its lists, so a later change to the shelf cannot reach a made replicator", () => {
  const keys = ["book-a"];
  const addresses = ["id@host:1"];
  const body = replicatorBody(addresses, keys);
  keys.push("book-b");
  addresses.push("other@host:2");
  assert.deepEqual(body.Filters.Book.Conditions.shareKey._in, ["book-a"]);
  assert.deepEqual(body.Addresses, ["id@host:1"]);
});

test("a device's replicator is found by its peer ID, and no replicator is no answer", () => {
  const reps = [{ ID: "peer-a" }, { ID: "peer-b" }];
  assert.deepEqual(replicatorFor(reps, "peer-b"), { ID: "peer-b" });
  assert.equal(replicatorFor(reps, "peer-c"), null);
  assert.equal(replicatorFor([] as unknown, "peer-a"), null);
  assert.equal(replicatorFor(null as unknown, "peer-a"), null);
  assert.equal(replicatorFor({ ID: "peer-a" } as unknown, "peer-a"), null);
});

test("the keys a replicator carries are read back out of its filters", () => {
  const rep = replicatorBody(["id@host:1"], ["book-b", "book-a"]);
  assert.deepEqual(filteredKeys(rep.Filters), ["book-a", "book-b"]);
  // An unfiltered replicator carries everything and so names no keys.
  assert.deepEqual(filteredKeys(undefined), []);
  assert.deepEqual(filteredKeys({}), []);
  assert.deepEqual(filteredKeys({ Book: {} }), []);
  assert.deepEqual(filteredKeys({ Book: { Conditions: { shareKey: { _in: "not a list" } } } }), []);
});

test("a stamped book yields its key, and a book from before the stamp is named instead of sent", () => {
  assert.deepEqual(stampSplit([{ _docID: "b1", shareKey: "book-a" }, { _docID: "b2", shareKey: "book-b" }]), {
    keys: ["book-a", "book-b"],
    unstamped: [],
  });
  assert.deepEqual(stampSplit([{ _docID: "b1", shareKey: "book-a" }, { _docID: "old", shareKey: null }, { _docID: "older" }]), {
    keys: ["book-a"],
    unstamped: ["old", "older"],
  });
  assert.deepEqual(stampSplit([]), { keys: [], unstamped: [] });
});

test("no books to stamp asks the node nothing", async () => {
  // The URL is never reached, so a bad one proves the short circuit.
  assert.deepEqual(await bookStamps("http://127.0.0.1:1", []), { keys: [], unstamped: [] });
});

test("a shelf counts as held only when the device carries every one of its keys", () => {
  const shares = [
    { name: "Favorites", keys: ["book-a", "book-b"] },
    { name: "To read", keys: ["book-a"] },
    { name: "Winter", keys: ["book-c"] },
    { name: "Empty", keys: [] },
  ];
  assert.deepEqual(shelvesHeld(shares, ["book-a"]), ["To read"]);
  assert.deepEqual(shelvesHeld(shares, ["book-b", "book-a"]), ["Favorites", "To read"]);
  assert.deepEqual(shelvesHeld(shares, []), []);
  assert.deepEqual(shelvesHeld(shares, ["book-a", "book-b", "book-c"]), ["Favorites", "To read", "Winter"]);
});

test("a replicator only has to be remade when the shelf's keys changed", () => {
  assert.equal(needsReplicator(["book-a"], ["book-a"]), false);
  assert.equal(needsReplicator(["book-a"], ["book-a", "book-b"]), true);
  assert.equal(needsReplicator(["book-a", "book-b"], ["book-a"]), true);
  assert.equal(needsReplicator([], ["book-a"]), true);
  assert.equal(needsReplicator([], []), false);
});

test("a collection that already carries the stamp is left alone", () => {
  const have = [{ Name: "Book", Fields: [{ Name: "title" }, { Name: SHARE_FIELD }] }];
  assert.equal(shareKeyPatch(have, "Book"), null);
  assert.equal(shareKeyPatch([], "Book"), null);
  assert.equal(shareKeyPatch([{ Name: "Other", Fields: [] }], "Book"), null);
});

test("a collection from an older run gets a nillable, immutable string field, or no filter may name it", () => {
  const patch = shareKeyPatch([{ Name: "Book", Fields: [{ Name: "title" }] }], "Book") as any[];
  assert.equal(patch.length, 1);
  assert.equal(patch[0].op, "add");
  assert.equal(patch[0].path, "/Book/Fields/-");
  assert.equal(patch[0].value.Name, SHARE_FIELD);
  assert.equal(patch[0].value.Kind, 11);
  assert.equal(patch[0].value.Immutable, true);
});

test("a device's rows add up to its books, their chunks, its highlights and the passages it cannot open", () => {
  // Two books, two chunks, one highlight, and one chunk whose book never arrived.
  const share = shareCount(
    [{ _docID: "b1", title: "Rivers" }, { _docID: "b2", title: null }],
    [{ _sourceID: "b1", body_v: [0.1, 0.2] }, { _sourceID: "gone", body_v: [] }],
    [{ _docID: "h1" }],
  );
  assert.deepEqual(share, {
    books: 2,
    titles: ["Rivers", "Untitled"],
    chunks: 2,
    highlights: 1,
    vectors: 1,
    orphanChunks: 1,
  });
});

test("a book that left the shelf is still on the device and is counted, not hidden", () => {
  const held = [{ _docID: "d1", [SHARE_FIELD]: "book-a" }, { _docID: "d2", [SHARE_FIELD]: "book-gone" }, { _docID: "d3", [SHARE_FIELD]: "book-also-gone" }];
  assert.equal(leftBehind(held, ["book-a"]), 2);
  // The device view names which documents to delete, so a leftover can be pruned by its ID.
  assert.deepEqual(staleBooks(held, ["book-a"]), ["d2", "d3"]);
  // Nothing was ever sent, so nothing is stale; a book from before the stamp is not stale either.
  assert.equal(leftBehind([], []), 0);
  assert.equal(leftBehind([{ [SHARE_FIELD]: null }], []), 0);
});

test("an empty device holds nothing and is not an error", () => {
  assert.deepEqual(shareCount([], []), { books: 0, titles: [], chunks: 0, highlights: 0, vectors: 0, orphanChunks: 0 });
});

test("a book with no key on the node is reported, not shared", async () => {
  const err = new ShareError(409, "no key");
  assert.equal(err.status, 409);
  assert.ok(err instanceof Error);
  // A node that is not there names the book it could not read.
  await assert.rejects(() => shareKeyOf("http://127.0.0.1:1", "bae-nope"), (e: unknown) => e instanceof Error);
});
