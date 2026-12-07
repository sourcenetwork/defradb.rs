/**
 * Rebuild a node's library from a dump, keeping every Book's document ID so the rows that
 * point at a book still do. A Book is recreated with the fields it was created with, so the
 * node gives it the same ID; anything whose book did not come back is left out and counted
 * rather than written against nothing.
 *
 *   node scripts/restore.ts <dump.json> <folio-base-url>
 */
import { readFile } from "node:fs/promises";
import { gqlData, q, rest } from "../lib/defra.ts";
import { BUILT_IN_SHELVES } from "../lib/shelves.ts";
import { collectionNames, restorePlan, shelfNames, type Dump } from "../lib/restore.ts";

const ADD: Record<string, string> = {
  Article: "add_Article",
  Book: "add_Book",
  Cover: "add_Cover",
  Highlight: "add_Highlight",
  Place: "add_Place",
  Reading: "add_Reading",
  ReadingDay: "add_ReadingDay",
  Shelf: "add_Shelf",
  ShelfEntry: "add_ShelfEntry",
};

const say = (s: string) => process.stdout.write(`${s}\n`);

/** A row's fields as a GraphQL input literal, so no mutation input type name has to be guessed. */
function literal(v: unknown): string {
  if (v === null) return "null";
  if (typeof v === "number") return Number.isFinite(v) ? String(v) : "null";
  if (typeof v === "boolean") return String(v);
  return q(String(v));
}

const inputOf = (row: Record<string, unknown>): string =>
  Object.entries(row)
    .filter(([, v]) => v !== undefined)
    .map(([k, v]) => `${k}: ${literal(v)}`)
    .join(", ");

/** One row, by the node's own GraphQL: the only route that carries every field a dump holds. */
async function writeRow(url: string, collection: string, row: Record<string, unknown>): Promise<string> {
  const add = ADD[collection];
  if (!add) throw new Error(`no writer for ${collection}`);
  const d = await gqlData(url, `mutation { ${add}(input: {${inputOf(row)}}) { _docID } }`);
  return String(d?.[add]?.[0]?._docID ?? "");
}

/** The collections the node has, or null when the node did not answer, so the caller can say which. */
async function collectionSet(url: string): Promise<Set<string> | null> {
  const held = await rest(url, "GET", "/collections").catch(() => null);
  if (!Array.isArray(held)) return null;
  return new Set(held.map((c: any) => String(c?.Name ?? c?.name ?? "")).filter(Boolean));
}

/** Nothing is written until the node answers, so an unreachable one is named once instead of on every row. */
async function reachable(url: string): Promise<void> {
  try {
    await rest(url, "GET", "/collections");
  } catch (e) {
    throw new Error(`no Folio node answered at ${url}: ${(e as Error).message}`);
  }
}

async function main() {
  const [dumpPath, base] = process.argv.slice(2);
  if (!dumpPath || !base) {
    say("usage: node scripts/restore.ts <dump.json> <folio-base-url>");
    process.exit(2);
  }
  const url = base.replace(/\/$/, "");
  const dump = JSON.parse(await readFile(dumpPath, "utf8")) as Dump;
  const listed = collectionNames(dump);
  say(`dump: ${listed.join(", ") || "(no collections listed)"}`);

  const have = await collectionSet(url);
  if (have) {
    const wanted = Object.keys(ADD);
    const missing = wanted.filter((c) => !have.has(c));
    if (missing.length) throw new Error(`the node has no ${missing.join(", ")}; start the demo once so it makes its schema`);
  } else {
    await reachable(url);
  }

  // Shelves first: a membership names one, and the shelf's document ID is what the row points at.
  const shelfIDs = new Map<string, string>();
  for (const name of shelfNames(dump, BUILT_IN_SHELVES)) {
    const find = () => gqlData(url, `query ($name: String) { Shelf(filter: {name: {_eq: $name}}, limit: 1) { _docID } }`, { name }).catch(() => null);
    let id = String((await find())?.Shelf?.[0]?._docID ?? "");
    if (!id) {
      id = await writeRow(url, "Shelf", { name }).catch(() => "");
      if (!id) id = String((await find())?.Shelf?.[0]?._docID ?? "");
    }
    if (id) shelfIDs.set(name, id);
  }
  say(`shelves: ${shelfIDs.size}`);

  const plan = restorePlan(dump, shelfIDs);

  // Books first and one at a time, so each one's ID is known before anything points at it.
  const newIDs = new Map<string, string>();
  let same = 0;
  for (const row of plan.books) {
    const wrote = await writeRow(url, "Book", row.input);
    newIDs.set(row.docID, wrote || row.docID);
    if (wrote === row.docID) same += 1;
    else say(`  book ${row.docID} came back as ${wrote || "(nothing written)"}`);
  }
  say(`books: ${plan.books.length} in the dump, ${same} kept their ID, ${plan.books.length - same} did not`);
  if (same < plan.books.length) say("  a book whose fields are not the ones it was created with gets a new ID; the rows below follow it.");

  const wrote: Record<string, number> = { Book: plan.books.length };
  const failed: string[] = [];
  for (const row of plan.others) {
    const fields = { ...row.input };
    // A relation is written as the document ID the book came back as, not the one the dump had.
    if (fields.book !== undefined) fields.book = newIDs.get(String(fields.book)) ?? fields.book;
    try {
      await writeRow(url, row.collection, fields);
      wrote[row.collection] = (wrote[row.collection] ?? 0) + 1;
    } catch (e) {
      failed.push(`${row.collection} ${row.docID}: ${(e as Error).message}`);
    }
  }

  for (const [collection, n] of Object.entries(wrote).sort()) say(`  ${collection}: ${n}`);
  if (plan.dropped.length) {
    say(`dropped ${plan.dropped.length}:`);
    for (const d of plan.dropped) say(`  ${d.collection} ${d.docID || "(no id)"}: ${d.why}`);
  }

  const held = await gqlData(url, `query { Book { _docID } }`).catch(() => null);
  if (held) say(`the node now holds ${(held.Book ?? []).length} books`);
  if (failed.length) {
    say(`${failed.length} rows were not written:`);
    for (const f of failed) say(`  ${f}`);
    process.exit(1);
  }
}

await main().catch((e) => {
  say(`restore failed: ${(e as Error).message}`);
  process.exit(1);
});
