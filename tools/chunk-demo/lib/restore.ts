/**
 * Rebuilding a library from a dump. A dump written before the relations lists a book by its
 * `bookID` string and a shelf entry by the shelf's name, so the plan turns both into the
 * document IDs the node now expects, and Books are recreated first so every other row can
 * point at the same docIDs it did before.
 */

import { newShareKey } from "./shelf-share.ts";

/** One document as a dump carries it: `_docID` is what it had, the rest are its fields. */
export interface DumpDoc {
  _docID?: string;
  addedAt?: string | null;
  body?: string | null;
  book?: unknown;
  bookID?: string | null;
  books?: string | null;
  code?: string | null;
  color?: string | null;
  createdAt?: string | null;
  data?: string | null;
  day?: string | null;
  device?: string | null;
  end?: number | null;
  hash?: string | null;
  mime?: string | null;
  name?: string | null;
  note?: string | null;
  offset?: number | null;
  pages?: number | null;
  seconds?: number | null;
  shelf?: unknown;
  sourceCID?: string | null;
  shareKey?: string | null;
  start?: number | null;
  text?: string | null;
  title?: string | null;
  author?: string | null;
  updatedAt?: string | null;
  [key: string]: unknown;
}

export interface Dump {
  collections?: { Name?: string; name?: string }[];
  docs?: Record<string, DumpDoc[]>;
}

/** A row ready to write: the collection, the input, and the docID it is expected to come back as. */
export interface PlannedRow {
  collection: string;
  input: Record<string, unknown>;
  docID: string;
}

export interface RestorePlan {
  books: PlannedRow[];
  /** Rows that may only be planned once the Books exist, since they carry a relation to one. */
  others: PlannedRow[];
  /** Rows the dump no longer has an owner for, so writing them would dangle. */
  dropped: { collection: string; docID: string; why: string }[];
  counts: Record<string, number>;
}

/** The dump's `collections` may be plain names or objects, and either spelling of the key. */
export const collectionNames = (dump: Dump): string[] =>
  (dump.collections ?? [])
    .map((c) => (typeof c === "string" ? c : String((c as { Name?: string })?.Name ?? (c as { name?: string })?.name ?? "")))
    .filter(Boolean);

const docsOf = (dump: Dump, name: string): DumpDoc[] => {
  const held = dump.docs?.[name];
  return Array.isArray(held) ? held : [];
};

/**
 * A book's fields, in the shape `add_Book` takes, so the same bytes make the same document ID.
 * A dump from before the shelf stamp has none, and a book restored without one could never be
 * replicated (the field is immutable), so it gets one now.
 */
function bookInput(doc: DumpDoc, shareKey: string): Record<string, unknown> {
  const input: Record<string, unknown> = {};
  if (doc.title !== undefined) input.title = doc.title;
  if (doc.author !== undefined) input.author = doc.author;
  if (doc.body !== undefined) input.body = doc.body;
  if (doc.addedAt !== undefined) input.addedAt = doc.addedAt;
  input.shareKey = shareKey;
  return input;
}

/** A row's fields minus the identifiers and the old string link, which the collector drops. */
function fieldsOf(doc: DumpDoc, skip: string[]): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(doc)) {
    if (k === "_docID" || skip.includes(k)) continue;
    out[k] = v;
  }
  return out;
}

/** The shelf a membership row names, as a name, whichever shape the dump wrote it in. */
export const shelfNameOf = (doc: DumpDoc): string =>
  typeof doc.shelf === "string" ? doc.shelf.trim() : String((doc.shelf as { name?: string })?.name ?? "").trim();

/**
 * The rows to write, in an order that keeps every relation pointing at a row that exists.
 * A row whose book is not in the dump is dropped rather than written against a missing document.
 */
export function restorePlan(dump: Dump, shelfIDs: Map<string, string>): RestorePlan {
  const counts: Record<string, number> = {};
  const dropped: RestorePlan["dropped"] = [];
  const books: PlannedRow[] = [];
  const others: PlannedRow[] = [];
  const bookIDs = new Set<string>();
  const bookShares = new Map<string, string>();
  const seen = new Set<string>();

  for (const doc of docsOf(dump, "Book")) {
    const docID = String(doc._docID ?? "");
    if (!docID) {
      dropped.push({ collection: "Book", docID: "", why: "no docID to reproduce" });
      continue;
    }
    const shareKey = String(doc.shareKey ?? "") || newShareKey();
    bookShares.set(docID, shareKey);
    books.push({ collection: "Book", input: bookInput(doc, shareKey), docID });
    bookIDs.add(docID);
    seen.add(`Book:${docID}`);
  }
  counts.Book = books.length;

  /** A row that points at a book: planned only when that book is in the dump. */
  const withBook = (collection: string, doc: DumpDoc, extra: (id: string) => Record<string, unknown>) => {
    const docID = String(doc._docID ?? "");
    const bookID = String(doc.bookID ?? "");
    if (!bookID) {
      dropped.push({ collection, docID, why: "no book" });
      return;
    }
    if (!bookIDs.has(bookID)) {
      dropped.push({ collection, docID, why: `book ${bookID} is not in the dump` });
      return;
    }
    // A row travels with its book, so the book's key wins over whatever the dump's row carried.
    const shareKey = bookShares.get(bookID);
    others.push({ collection, input: { ...fieldsOf(doc, ["bookID"]), book: bookID, shareKey, ...extra(bookID) }, docID });
  };

  for (const doc of docsOf(dump, "Cover")) withBook("Cover", doc, () => ({}));
  for (const doc of docsOf(dump, "Highlight")) withBook("Highlight", doc, () => ({}));
  for (const doc of docsOf(dump, "Place")) withBook("Place", doc, () => ({}));
  for (const doc of docsOf(dump, "Reading")) withBook("Reading", doc, () => ({}));

  // A membership names its shelf by name in an old dump, and the shelf document carries the other half.
  for (const doc of docsOf(dump, "ShelfEntry")) {
    const docID = String(doc._docID ?? "");
    const name = shelfNameOf(doc);
    const shelfID = name ? shelfIDs.get(name) : undefined;
    const bookID = String(doc.bookID ?? "");
    if (!shelfID) {
      dropped.push({ collection: "ShelfEntry", docID, why: name ? `shelf “${name}” was not created` : "no shelf" });
      continue;
    }
    if (!bookID || !bookIDs.has(bookID)) {
      dropped.push({ collection: "ShelfEntry", docID, why: bookID ? `book ${bookID} is not in the dump` : "no book" });
      continue;
    }
    others.push({ collection: "ShelfEntry", input: { shelf: shelfID, book: bookID }, docID });
  }

  // A day keeps its books as a comma string; a book no longer in the dump is left out of it.
  for (const doc of docsOf(dump, "ReadingDay")) {
    const docID = String(doc._docID ?? "");
    const input = fieldsOf(doc, []);
    if (typeof doc.books === "string") {
      input.books = doc.books
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s && bookIDs.has(s))
        .join(",");
    }
    others.push({ collection: "ReadingDay", input, docID });
  }

  // An article carries no relation, so it keeps its own fields.
  for (const doc of docsOf(dump, "Article")) {
    const docID = String(doc._docID ?? "");
    others.push({ collection: "Article", input: fieldsOf(doc, []), docID });
  }

  for (const row of others) {
    const key = `${row.collection}:${row.docID}`;
    if (seen.has(key)) continue;
    seen.add(key);
    counts[row.collection] = (counts[row.collection] ?? 0) + 1;
  }

  return { books, others, dropped, counts };
}

/** Every shelf the dump needs a document for: the built-ins always, plus every name an entry uses. */
export function shelfNames(dump: Dump, builtIn: string[]): string[] {
  const names = new Set(builtIn.map((n) => n.trim()).filter(Boolean));
  for (const doc of docsOf(dump, "Shelf")) {
    const name = String(doc.name ?? "").trim();
    if (name) names.add(name);
  }
  for (const doc of docsOf(dump, "ShelfEntry")) {
    const name = shelfNameOf(doc);
    if (name) names.add(name);
  }
  return [...names];
}
