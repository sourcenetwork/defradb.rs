import { gql, gqlData, q } from "./defra.ts";
import { embed } from "./ollama.ts";
import { newShareKey } from "./shelf-share.ts";

export interface ChunkDoc {
  _docID: string;
  hash: string;
  sourceCID: string;
  text: string;
}

export interface Commit {
  cid: string;
  height: number;
  fieldName: string | null;
  links: { cid: string; fieldName: string | null }[];
  heads: { cid: string }[];
}

export interface EditRecord {
  head: string;
  created: number;
  deleted: number;
  kept: number;
  at: number;
}

/** Edit outcomes per book, so the history can show deletes the database keeps no count of. */
export const editLog = new Map<string, EditRecord[]>();

export const chunkQuery = (collection: string, docID: string) =>
  `query {\n  ${collection}__body_chunk(filter: {_sourceID: {_eq: ${q(docID)}}}) {\n    _docID hash sourceCID text\n  }\n}`;

export const commitsQuery = (docID: string) =>
  `query {\n  _commits(docID: ${q(docID)}) {\n    cid height fieldName links { cid fieldName } heads { cid }\n  }\n}`;

export async function chunksOf(url: string, collection: string, docID: string): Promise<ChunkDoc[]> {
  const d = await gqlData(url, chunkQuery(collection, docID));
  return d[`${collection}__body_chunk`] ?? [];
}

export async function commitsOf(url: string, docID: string): Promise<Commit[]> {
  const d = await gqlData(url, commitsQuery(docID));
  return d._commits ?? [];
}

/** Composite commits are named `_C`; the document heads are the ones no later composite names as a parent. */
export function isComposite(c: Commit): boolean {
  return !c.fieldName || c.fieldName === "_C";
}

export function headsOf(commits: Commit[]): string[] {
  const comp = commits.filter(isComposite);
  const linked = new Set(comp.flatMap((c) => c.heads.map((l) => l.cid)));
  return comp.filter((c) => !linked.has(c.cid)).map((c) => c.cid).sort();
}

const countBySource = (chunks: { _sourceID: string }[]) => {
  const counts = new Map<string, number>();
  for (const c of chunks) counts.set(c._sourceID, (counts.get(c._sourceID) ?? 0) + 1);
  return counts;
};

export async function listBooks(url: string, embeds: boolean) {
  const waiting = embeds ? "waiting: Book__body_chunk(filter: {body_v: {_eq: null}}) { _sourceID }" : "";
  const d = await gqlData(url, `query { Book { _docID title author body addedAt } Book__body_chunk { _sourceID } ${waiting} }`);
  const counts = countBySource(d.Book__body_chunk ?? []);
  const unembedded = countBySource(d.waiting ?? []);
  const books = d.Book ?? [];
  const commits = await Promise.all(books.map((b: any) => commitsOf(url, b._docID).catch(() => [])));
  return books.map((b: any, i: number) => {
    const body: string = b.body ?? "";
    return {
      docID: b._docID,
      title: b.title,
      author: b.author,
      addedAt: b.addedAt ?? null,
      size: body.length,
      words: body ? body.split(/\s+/).length : 0,
      chapters: (body.match(/^# /gm) ?? []).length,
      chunks: counts.get(b._docID) ?? 0,
      unembedded: unembedded.get(b._docID) ?? 0,
      commits: commits[i].filter(isComposite).length,
    };
  });
}

export async function getBook(url: string, docID: string) {
  const bookQuery = `query {\n  Book(docID: ${q(docID)}) {\n    _docID title author body\n  }\n}`;
  const [b, chunks, commits] = await Promise.all([
    gqlData(url, bookQuery),
    chunksOf(url, "Book", docID),
    commitsOf(url, docID),
  ]);
  const book = b.Book?.[0];
  if (!book) throw new Error(`no book ${docID} on this node`);
  return {
    ...book,
    chunks,
    commits,
    edits: editLog.get(docID) ?? [],
    queries: { book: bookQuery, chunks: chunkQuery("Book", docID), commits: commitsQuery(docID) },
  };
}

export async function chunkVector(url: string, chunkID: string): Promise<number[] | null> {
  const d = await gqlData(url, `query { Book__body_chunk(filter: {_docID: {_eq: ${q(chunkID)}}}) { body_v } }`);
  return d.Book__body_chunk?.[0]?.body_v ?? null;
}

/** A book is stamped with its own key at creation, since an @immutable field cannot be set later. */
export async function addBook(url: string, title: string, author: string, body: string) {
  const t0 = performance.now();
  const d = await gqlData(
    url,
    `mutation ($title: String, $author: String, $body: String, $addedAt: DateTime, $shareKey: String) {
  add_Book(input: {title: $title, author: $author, body: $body, addedAt: $addedAt, shareKey: $shareKey}) { _docID }
}`,
    { title, author, body, addedAt: new Date().toISOString(), shareKey: newShareKey() },
  );
  const docID = d.add_Book[0]._docID as string;
  const chunks = await chunksOf(url, "Book", docID);
  return { docID, chunks: chunks.length, ms: Math.round(performance.now() - t0) };
}

export function diffChunks(before: ChunkDoc[], after: ChunkDoc[]) {
  const was = new Set(before.map((c) => c._docID));
  const now = new Set(after.map((c) => c._docID));
  return {
    created: after.filter((c) => !was.has(c._docID)),
    deleted: before.filter((c) => !now.has(c._docID)),
    kept: after.filter((c) => was.has(c._docID)).map((c) => c._docID),
  };
}

export async function editDoc(url: string, collection: string, docID: string, body: string) {
  const before = await chunksOf(url, collection, docID);
  const mutation = `mutation ($body: String) {\n  update_${collection}(docID: ${q(docID)}, input: {body: $body}) { _docID }\n}`;
  const t0 = performance.now();
  await gqlData(url, mutation, { body });
  const ms = Math.round(performance.now() - t0);
  const [after, commits] = await Promise.all([chunksOf(url, collection, docID), commitsOf(url, docID)]);
  const diff = diffChunks(before, after);
  const head = headsOf(commits)[0] ?? "";
  if (collection === "Book") {
    const log = editLog.get(docID) ?? [];
    log.push({ head, created: diff.created.length, deleted: diff.deleted.length, kept: diff.kept.length, at: Date.now() });
    editLog.set(docID, log);
  }
  return { ...diff, head, ms, mutation };
}

/** The last `# ` heading before the chunk's text, since chunks carry no position. */
export function chapterOf(body: string, text: string): string {
  const at = body.indexOf(text);
  if (at < 0) return "?";
  const before = body.slice(0, at + Math.min(text.length, 200));
  const all = [...before.matchAll(/^#+\s+(.+)$/gm)];
  return all.length ? all[all.length - 1][1].trim() : "Opening";
}

const vecLiteral =(v: number[]) => `[${v.map((x) => x.toFixed(6)).join(", ")}]`;
const vecShort = (v: number[]) => `[${v.slice(0, 3).map((x) => x.toFixed(4)).join(", ")}, … ${v.length} values]`;

export async function search(url: string, text: string, mode: "books" | "passages", limit: number, withExplain = true) {
  const t0 = performance.now();
  const v = await embed(text);
  const embedMs = Math.round(performance.now() - t0);
  const shape = (vec: string) =>
    mode === "books"
      ? `Book(order: {_alias: {sim: DESC}}, limit: ${limit}) {\n    _docID title author\n    sim: SIMILARITY(body_v: {vector: ${vec}})\n  }`
      : `Book__body_chunk(order: {_alias: {sim: DESC}}, limit: ${limit}) {\n    _docID hash text sourceCID _sourceID\n    sim: SIMILARITY(body_v: {vector: ${vec}})\n    source { _docID title author }\n  }`;
  const full = shape(vecLiteral(v));
  const [res, explain] = await Promise.all([
    gql(url, `query {\n  ${full}\n}`),
    // The explain runs the whole query again, so the node does the work twice.
    withExplain ? gql(url, `query @explain(type: execute) {\n  ${full}\n}`) : null,
  ]);
  if (res.errors?.length) throw new Error(res.errors.map((e) => e.message).join("; "));
  let rows: any[] = mode === "books" ? res.data.Book : res.data.Book__body_chunk;
  if (mode === "books") {
    // The ranking gives one score per book; this finds the chunk that earned it.
    rows = await Promise.all(
      rows.map(async (b: any) => {
        const best = await gqlData(
          url,
          `query { Book__body_chunk(filter: {_sourceID: {_eq: ${q(b._docID)}}}, order: {_alias: {sim: DESC}}, limit: 1) { _docID hash text sim: SIMILARITY(body_v: {vector: ${vecLiteral(v)}}) } }`,
        );
        return { ...b, best: best.Book__body_chunk?.[0] ?? null };
      }),
    );
  }
  const sources = [...new Set(rows.map((r: any) => (mode === "books" ? r._docID : r._sourceID)))];
  const bodies = new Map<string, string>();
  await Promise.all(
    sources.map(async (id) => {
      const d = await gqlData(url, `query { Book(docID: ${q(id)}) { body } }`);
      bodies.set(id, d.Book?.[0]?.body ?? "");
    }),
  );
  for (const r of rows) {
    const chunk = mode === "books" ? r.best : r;
    if (chunk) chunk.chapter = chapterOf(bodies.get(mode === "books" ? r._docID : r._sourceID) ?? "", chunk.text);
  }
  return {
    rows,
    embedMs,
    queryMs: res.ms,
    dimensions: v.length,
    sent: `query {\n  ${shape(vecShort(v))}\n}`,
    warnings: res.extensions ?? null,
    explain: !explain ? null : explain.errors?.length ? { errors: explain.errors } : explain.data,
  };
}
