import { test } from "node:test";
import assert from "node:assert/strict";
import { Pager, alignLeft, layoutKey, pageIndex, parseMap, readMap, writeMap } from "../ui/app/pager.js";

const starts = [0, 100, 250, 400, 900];

test("pageIndex finds the page holding an offset", () => {
  assert.equal(pageIndex(starts, 0), 0);
  assert.equal(pageIndex(starts, 99), 0);
  assert.equal(pageIndex(starts, 100), 1);
  assert.equal(pageIndex(starts, 399), 2);
  assert.equal(pageIndex(starts, 5000), 4);
  assert.equal(pageIndex([0], 7), 0);
});

test("alignLeft puts a spread on an even page", () => {
  assert.equal(alignLeft(5, 2), 4);
  assert.equal(alignLeft(4, 2), 4);
  assert.equal(alignLeft(0, 2), 0);
  assert.equal(alignLeft(5, 1), 5);
});

test("layoutKey names the book, the type and the box in whole pixels", () => {
  assert.equal(layoutKey("b1", "m", "serif", 523.6, 700.2), "folio.map.b1.m.serif.524x700");
  assert.notEqual(layoutKey("b1", "m", "serif", 524, 700), layoutKey("b1", "l", "serif", 524, 700));
  assert.notEqual(layoutKey("b1", "m", "serif", 524, 700), layoutKey("b2", "m", "serif", 524, 700));
});

test("parseMap accepts a map for a book of the same length only", () => {
  const raw = JSON.stringify({ length: 1000, starts });
  assert.deepEqual(parseMap(raw, 1000), starts);
  assert.equal(parseMap(raw, 1001), null);
  assert.equal(parseMap("nope", 1000), null);
  assert.equal(parseMap(JSON.stringify({ length: 1000, starts: [0, 50, 50] }), 1000), null);
  assert.equal(parseMap(JSON.stringify({ length: 1000, starts: [5, 50] }), 1000), null);
  assert.equal(parseMap(JSON.stringify({ length: 1000, starts: [0, 1000] }), 1000), null);
});

function memory() {
  const m = new Map<string, string>();
  return {
    get length() {
      return m.size;
    },
    key: (i: number) => [...m.keys()][i] ?? null,
    getItem: (k: string) => m.get(k) ?? null,
    setItem: (k: string, v: string) => void m.set(k, v),
    removeItem: (k: string) => void m.delete(k),
  };
}

test("writeMap and readMap round-trip and drop the oldest maps", () => {
  const store = memory();
  writeMap(store, "folio.map.a", starts, 1000, 1);
  assert.deepEqual(readMap(store, "folio.map.a", 1000), starts);
  assert.equal(readMap(store, "folio.map.a", 999), null);
  for (let i = 0; i < 30; i++) writeMap(store, `folio.map.k${i}`, starts, 1000, 10 + i);
  assert.equal(store.getItem("folio.map.a"), null);
  assert.ok(store.getItem("folio.map.k29"));
  assert.ok(store.length <= 24);
});

test("a pager lays the book out page by page and reports progress and the end", async () => {
  const seen: number[] = [];
  let doneWith: number[] | null = null;
  let ticks = 0;
  const p = new Pager({
    length: 1000,
    layout: async (from: number) => from + 300,
    onProgress: (x: Pager) => seen.push(x.progress),
    onDone: (x: Pager) => (doneWith = x.starts),
    now: () => ticks++ * 20,
    yieldNow: async () => {},
  });
  assert.equal(p.done, false);
  await p.start();
  assert.equal(p.done, true);
  assert.deepEqual(doneWith, [0, 300, 600, 900]);
  assert.equal(p.pageOf(650), 2);
  assert.ok(seen.length > 0);
});

test("a cancelled pager never finishes", async () => {
  let finished = false;
  let p: Pager;
  p = new Pager({
    length: 1000,
    layout: async (from: number) => {
      p.cancel();
      return from + 100;
    },
    onDone: () => (finished = true),
  });
  await p.start();
  assert.equal(p.done, false);
  assert.equal(finished, false);
});

test("a layout that fails leaves the map unfinished", async () => {
  const p = new Pager({
    length: 1000,
    layout: async () => {
      throw new Error("offline");
    },
  });
  await p.start();
  assert.equal(p.done, false);
});

test("a layout that does not advance still ends", async () => {
  const p = new Pager({ length: 5, layout: async () => 0, yieldNow: async () => {} });
  await p.start();
  assert.deepEqual(p.starts, [0, 1, 2, 3, 4]);
});

test("a ready pager is done at once", () => {
  const p = Pager.ready(starts, 1000);
  assert.equal(p.done, true);
  assert.equal(p.pageOf(260), 2);
});
