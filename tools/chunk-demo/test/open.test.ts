import { test } from "node:test";
import assert from "node:assert/strict";
import { openCollections, startPlan, type Wanted } from "../lib/open.ts";
import { SHARE_FIELD } from "../lib/defra.ts";

const shared = `type Book {\n  ${SHARE_FIELD}: String @immutable @index\n  title: String\n}`;

/** The collections a start asks for, in the order the demo defines them. */
const wanted: Wanted[] = [
  { name: "Book", sdl: shared, shared: true },
  { name: "Article", sdl: "type Article {\n  title: String\n}", shared: false },
  { name: "Reading", sdl: `type Reading {\n  ${SHARE_FIELD}: String @immutable @index\n  offset: Int\n}`, shared: true },
  { name: "Shelf", sdl: "type Shelf {\n  name: String\n}", shared: false },
];

/** A folder from before the stamp: the collections are there, and none of the shared ones carry it. */
const older = {
  Book: [{ Name: "Book", Fields: [{ Name: "title" }] }],
  Article: [{ Name: "Article", Fields: [{ Name: "title" }] }],
  Reading: [{ Name: "Reading", Fields: [{ Name: "offset" }] }],
  Shelf: [{ Name: "Shelf", Fields: [{ Name: "name" }] }],
};

test("a folder from before the stamp is stamped before any SDL is added, and gets no SDL at all", () => {
  const plan = startPlan(wanted, older);
  // Every shared collection the folder holds is patched, and the unshared ones are left alone.
  assert.deepEqual(plan.stamp.map((s) => s.name), ["Book", "Reading"]);
  for (const one of plan.stamp) {
    const [op] = one.patch as any[];
    assert.equal(op.op, "add");
    assert.equal(op.path, `/${one.name}/Fields/-`);
    assert.equal(op.value.Name, SHARE_FIELD);
    assert.equal(op.value.Immutable, true);
  }
  // The folder holds everything, so nothing is added: a Book sent its SDL would be refused as a different definition.
  assert.deepEqual(plan.posts, []);
});

test("a folder that already carries the stamp is patched nowhere and added nothing", () => {
  const stamped = {
    Book: [{ Name: "Book", Fields: [{ Name: "title" }, { Name: SHARE_FIELD }] }],
    Article: [{ Name: "Article", Fields: [] }],
    Reading: [{ Name: "Reading", Fields: [{ Name: SHARE_FIELD }] }],
    Shelf: [{ Name: "Shelf", Fields: [] }],
  };
  assert.deepEqual(startPlan(wanted, stamped), { stamp: [], posts: [] });
});

test("a fresh folder gets the SDLs with the stamp in them, book first and the rest together", () => {
  const plan = startPlan(wanted, {});
  assert.deepEqual(plan.stamp, []);
  assert.equal(plan.posts.length, 2);
  // Book goes in alone so the rest parse against it, as they always have.
  assert.deepEqual(plan.posts[0], [shared]);
  assert.deepEqual(plan.posts[1], wanted.filter((c) => c.name !== "Book").map((c) => c.sdl));
  for (const sdl of plan.posts[0]) assert.match(sdl, /@immutable @index/);
  // The shared SDLs carry the stamp a fresh folder starts with; the unshared ones never do.
  assert.doesNotMatch(plan.posts[1][0], new RegExp(SHARE_FIELD));
  assert.match(plan.posts[1][1], new RegExp(SHARE_FIELD));
});

test("a folder missing only some collections is stamped where it holds one and added where it does not", () => {
  const partial = { Book: [{ Name: "Book", Fields: [{ Name: "title" }] }] };
  const plan = startPlan(wanted, partial);
  assert.deepEqual(plan.stamp.map((s) => s.name), ["Book"]);
  // Book is held, so it is stamped rather than sent; the rest are missing and go in together.
  assert.deepEqual(plan.posts, [wanted.filter((c) => c.name !== "Book").map((c) => c.sdl)]);
});

test("a name the node answers with nothing is a missing collection, not a stamp to patch", () => {
  const plan = startPlan(wanted, { Book: [], Reading: null, Article: { nope: true }, Shelf: "nope" });
  assert.deepEqual(plan.stamp, []);
  assert.deepEqual(plan.posts.flat().length, 4);
});

test("a start patches every stamp before it posts a single SDL", async () => {
  const reads: string[] = [];
  const calls: [string, string, unknown][] = [];
  // Article is missing, so this start both stamps and adds and the order of the two can be read.
  const held: Record<string, unknown> = { Book: older.Book, Reading: older.Reading, Shelf: older.Shelf };
  await openCollections(async (method, path, body) => {
    calls.push([method, path, body]);
    if (method === "GET") {
      reads.push(path);
      return held[path.split("=")[1]] ?? [];
    }
    return null;
  }, wanted);
  assert.deepEqual(reads, ["/collections?name=Book", "/collections?name=Article", "/collections?name=Reading", "/collections?name=Shelf"]);
  const patches = calls.map(([method], i) => (method === "PATCH" ? i : -1)).filter((i) => i >= 0);
  const posts = calls.map(([method], i) => (method === "POST" ? i : -1)).filter((i) => i >= 0);
  assert.deepEqual(patches.map((i) => (calls[i][2] as any).Patch[0].path), ["/Book/Fields/-", "/Reading/Fields/-"]);
  // The last stamp is patched before the first add goes in: a node told a different definition first would refuse it.
  assert.equal(posts.length, 1);
  assert.ok(patches.at(-1)! < posts[0]);
});

test("a start on a fresh folder posts the SDLs and patches nothing", async () => {
  const calls: string[] = [];
  const stamped = await openCollections(async (method, path, body, raw) => {
    calls.push(`${method} ${path}${raw ? " raw" : ""}`);
    return method === "GET" ? [] : null;
  }, wanted);
  assert.deepEqual(stamped, []);
  assert.deepEqual(calls.filter((c) => c.startsWith("POST")), ["POST /collections?if-missing=true raw", "POST /collections?if-missing=true raw"]);
  assert.deepEqual(calls.filter((c) => c.startsWith("PATCH")), []);
});

test("a start reports the collections it stamped", async () => {
  const stamped = await openCollections(async (method, path) => {
    if (method === "GET") return older[path.split("=")[1] as keyof typeof older] ?? [];
    return null;
  }, wanted);
  assert.deepEqual(stamped, ["Book", "Reading"]);
});

test("a start does not swallow a failure that is not a kept collection", async () => {
  await assert.rejects(
    () => openCollections(async (method) => {
      if (method === "GET") return [];
      throw new Error("POST /collections answered 500: the node is not well");
    }, wanted),
    /not well/,
  );
});

test("a start on a folder from before the stamp never posts an SDL the node would answer 409 for", async () => {
  // The node keeps a stored collection only when the SDL matches it exactly; this is that refusal, at the seam.
  const node = {
    held: new Map(Object.entries(older).map(([name, cols]) => [name, ((cols as any[])[0].Fields ?? []).map((f: any) => f.Name) as string[]])),
    posted: [] as string[],
    async call(method: string, path: string, body?: unknown) {
      if (method === "GET") {
        const name = path.split("=")[1];
        const fields = node.held.get(name);
        return fields ? [{ Name: name, Fields: fields.map((f) => ({ Name: f })) }] : [];
      }
      if (method === "PATCH") {
        for (const op of (body as any).Patch) {
          const [, name] = op.path.split("/");
          node.held.get(name)!.push(op.value.Name);
        }
        return null;
      }
      for (const sdl of String(body).split("\n\n")) {
        const name = /type (\w+)/.exec(sdl)![1];
        node.posted.push(name);
        const fields = node.held.get(name);
        if (!fields) continue;
        const wanted = [...sdl.matchAll(/^ {2}(\w+):/gm)].map((m) => m[1]);
        if (wanted.some((f) => !fields.includes(f))) {
          throw new Error(`collection already exists with a different definition. Name: ${name}`);
        }
      }
      return null;
    },
  };
  await openCollections(node.call, wanted);
  // Everything the folder held was stamped in place, so the only SDLs posted were for what it lacked.
  assert.deepEqual(node.posted, []);
  assert.deepEqual(node.held.get("Book"), ["title", SHARE_FIELD]);
});

test("a start on a folder missing only some collections leaves the held ones' definitions alone", async () => {
  const posted: string[] = [];
  await openCollections(async (method, path, body) => {
    if (method === "GET") return path.endsWith("Book") ? older.Book : [];
    if (method === "POST") posted.push(String(body));
    return null;
  }, wanted);
  // Book is held, so it is never sent: a node holding it without the stamp would answer 409.
  for (const sdl of posted) assert.doesNotMatch(sdl, /type Book \{/);
  assert.deepEqual(posted.map((sdl) => /type (\w+)/.exec(sdl)?.[1]), ["Article"]);
});

test("a collection another node added first does not keep the rest of its group out", async () => {
  const attempts: string[] = [];
  await openCollections(async (method, _path, body) => {
    if (method === "GET") return [];
    const sdl = String(body);
    attempts.push(sdl);
    // Only the one post carrying several SDLs is refused, and only because Reading is held differently.
    if (sdl.includes("type Reading") && sdl.includes("type Shelf")) {
      throw new Error("collection already exists with a different definition. Name: Reading");
    }
    return null;
  }, wanted);
  // Book, the refused group, then each of the three on its own.
  assert.equal(attempts.length, 5);
  assert.deepEqual(attempts.slice(2).map((sdl) => /type (\w+)/.exec(sdl)?.[1]), ["Article", "Reading", "Shelf"]);
});
