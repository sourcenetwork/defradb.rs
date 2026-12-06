import { test } from "node:test";
import assert from "node:assert/strict";
import { recentOrder } from "../ui/app/order.js";
import { addedAtPatch, bookSdl, isRetiredID } from "../lib/defra.ts";

test("recent puts read books first, then unread by newest upload, then books with no date", () => {
  const books = [
    { id: "old" },
    { id: "new", addedAt: "2026-12-02T00:00:00Z" },
    { id: "read", updatedAt: "2026-12-01T00:00:00Z", addedAt: "2026-01-01T00:00:00Z" },
    { id: "mid", addedAt: "2026-06-01T00:00:00Z" },
    { id: "none" },
  ];
  assert.deepEqual([...books].sort(recentOrder).map((b) => b.id), ["read", "new", "mid", "old", "none"]);
});

test("the Book schema keeps its first form, so every node gets addedAt by the same patch", () => {
  assert.doesNotMatch(bookSdl(0, "m"), /addedAt/);
});

test("the patch adds addedAt once, and only to a Book collection", () => {
  const patch = addedAtPatch([{ Name: "Book", Fields: [{ Name: "title" }] }]);
  assert.deepEqual(patch, [{ op: "add", path: "/Book/Fields/-", value: { Name: "addedAt", Kind: 10 } }]);
  assert.equal(addedAtPatch([{ Name: "Book", Fields: [{ Name: "addedAt" }] }]), null);
  assert.equal(addedAtPatch([]), null);
});

test("a retired document ID is told apart from other errors", () => {
  assert.ok(isRetiredID(new Error("a document with the given ID has been deleted")));
  assert.ok(!isRetiredID(new Error("boom")));
});
