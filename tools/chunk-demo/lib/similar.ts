import { gql, gqlData, q } from "./defra.ts";
import { passageQuery, passageRows, vecLiteral, type Passage } from "./grouped.ts";

export const SIMILAR_DEFAULT = 5;
export const SIMILAR_MAX = 20;

export class SimilarError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** How many passages a "more like this" panel shows, kept inside what the panel can list. */
export function similarLimit(raw?: unknown): number {
  if (raw === undefined || raw === null || raw === "") return SIMILAR_DEFAULT;
  const n = Math.round(Number(raw));
  return Number.isFinite(n) ? Math.min(SIMILAR_MAX, Math.max(1, n)) : SIMILAR_DEFAULT;
}

/** The query the reader ran, again under execute explain, so the counters describe that query. */
export function withExplain(query: string): string {
  if (/@explain\b/.test(query)) return query;
  const head = query.match(/^\s*((?:query|mutation)\b)(\s+[A-Za-z_]\w*)?(\s*\([^)]*\))?/);
  if (!head) return query;
  return `${head[1]}${head[2] ?? ""}${head[3] ?? ""} @explain(type: execute)${query.slice(head[0].length)}`;
}

export interface ExplainFacts {
  docFetches: number;
  fieldFetches: number;
  indexFetches: number;
  iterations: number | null;
  filterMatches: number | null;
  vectorIndex: string | null;
  fallback: string | null;
  indexed: boolean;
  results: number | null;
  planExecutions: number | null;
  executionSuccess: boolean | null;
  executionErrors: string[];
  unused: { field: string; reason: string } | null;
  errors: string[];
}

function values(obj: any, key: string, out: unknown[] = []): unknown[] {
  if (obj && typeof obj === "object") {
    for (const [k, v] of Object.entries(obj)) {
      if (k === key) out.push(v);
      values(v, key, out);
    }
  }
  return out;
}

const firstOf = (obj: any, key: string): unknown => values(obj, key)[0];
const total = (obj: any, key: string) =>
  values(obj, key).filter((x): x is number => typeof x === "number").reduce((a, b) => a + b, 0);
const counted = (obj: any, key: string): number | null => {
  const v = firstOf(obj, key);
  return typeof v === "number" ? v : null;
};
const named = (obj: any, key: string): string | null => {
  const v = firstOf(obj, key);
  return typeof v === "string" ? v : null;
};

/** The VECTOR_INDEX_UNUSED detail when the node scored everything instead of reading the index. */
export function unusedWarning(res: any): { field: string; reason: string } | null {
  for (const w of values(res?.extensions, "warnings")) {
    for (const one of Array.isArray(w) ? w : []) {
      if (one?.code !== "VECTOR_INDEX_UNUSED") continue;
      const detail = one?.detail ?? {};
      return { field: String(detail.field ?? "vector"), reason: String(detail.reason ?? "") };
    }
  }
  return null;
}

/** What an @explain(type: execute) reply read, and whether a vector index answered instead of a scan. */
export function explainFacts(res: any): ExplainFacts {
  const errors: string[] = Array.isArray(res?.errors) ? res.errors.map((e: any) => String(e?.message ?? e)) : [];
  const tree = res?.data ?? res ?? null;
  const vectorIndex = named(tree, "vectorIndex");
  const fallback = named(tree, "fallback");
  const success = firstOf(tree, "executionSuccess");
  const ran = values(tree, "executionErrors").find((x) => Array.isArray(x)) as unknown[] | undefined;
  return {
    docFetches: total(tree, "docFetches"),
    fieldFetches: total(tree, "fieldFetches"),
    indexFetches: total(tree, "indexFetches"),
    iterations: counted(tree, "iterations"),
    filterMatches: counted(tree, "filterMatches"),
    vectorIndex,
    fallback,
    indexed: Boolean(vectorIndex) && !fallback,
    results: counted(tree, "sizeOfResult"),
    planExecutions: counted(tree, "planExecutions"),
    executionSuccess: typeof success === "boolean" ? success : null,
    executionErrors: (ran ?? []).map((e) => String(e)),
    unused: unusedWarning(res),
    errors,
  };
}

export interface StoredChunk {
  chunkID: string;
  bookID: string;
  text: string;
  vector: number[] | null;
}

/** A passage as the database holds it, vector included, so a search for its neighbours embeds nothing again. */
export async function storedChunk(url: string, chunkID: string): Promise<StoredChunk> {
  if (!chunkID) throw new SimilarError(400, "send a chunkID or a highlightID");
  const d = await gqlData(url, `query { Book__body_chunk(filter: {_docID: {_eq: ${q(chunkID)}}}) { _docID _sourceID text body_v } }`);
  const row = d.Book__body_chunk?.[0];
  if (!row) throw new SimilarError(404, `no passage ${chunkID} on this node`);
  return {
    chunkID: String(row._docID ?? chunkID),
    bookID: String(row._sourceID ?? ""),
    text: String(row.text ?? ""),
    vector: Array.isArray(row.body_v) ? (row.body_v as number[]) : null,
  };
}

/** The shortest chunk holding the highlighted words, since a highlight can start mid-passage. */
export function chunkForHighlight(chunks: { _docID: string; text: string }[], text: string): string {
  const want = String(text ?? "").trim();
  if (!want) return "";
  const held = chunks.filter((c) => String(c.text ?? "").includes(want));
  if (!held.length) return "";
  return held.reduce((best, c) => (String(c.text).length < String(best.text).length ? c : best))._docID;
}

/** A highlight keeps no chunk id, so the passage is the shortest one whose text holds the highlighted words. */
export async function chunkOfHighlight(url: string, highlightID: string): Promise<StoredChunk> {
  const d = await gqlData(url, `query ($id: [ID!]) { Highlight(docID: $id) { bookID text } }`, { id: [highlightID] });
  const h = d.Highlight?.[0];
  if (!h) throw new SimilarError(404, `no highlight ${highlightID} on this node`);
  const c = await gqlData(url, `query ($id: String) { Book__body_chunk(filter: {_sourceID: {_eq: $id}}) { _docID text } }`, {
    id: String(h.bookID ?? ""),
  });
  const chunk = chunkForHighlight(c.Book__body_chunk ?? [], String(h.text ?? ""));
  if (!chunk) throw new SimilarError(409, "no passage of that book holds this highlight");
  return storedChunk(url, chunk);
}

/** The reply's passages with the one being asked about left out; the request over-fetches by one for this. */
export function similarPassages(data: any, exclude = ""): Passage[] {
  return passageRows(data).filter((r) => r.chunkID !== exclude && r.text !== "");
}

async function bookMeta(url: string, bookID: string): Promise<{ title: string; author: string }> {
  if (!bookID) return { title: "", author: "" };
  const d = await gqlData(url, `query ($id: [ID!]) { Book(docID: $id) { title author } }`, { id: [bookID] }).catch(() => null);
  const b = d?.Book?.[0];
  return { title: String(b?.title ?? ""), author: String(b?.author ?? "") };
}

export interface SimilarReply {
  chunkID: string;
  bookID: string;
  title: string;
  author: string;
  text: string;
  ms: number;
  rows: Passage[];
}

/** The passages nearest this one, from any book; the source passage is never in its own reply. */
export async function moreLikeThis(
  url: string,
  want: { chunkID?: string; highlightID?: string },
  limit = SIMILAR_DEFAULT,
): Promise<SimilarReply> {
  const howMany = similarLimit(limit);
  const source = want.highlightID ? await chunkOfHighlight(url, want.highlightID) : await storedChunk(url, want.chunkID ?? "");
  if (!source.vector?.length) throw new SimilarError(409, "this passage has no stored vector yet, so there is nothing to compare");
  const [meta, res] = await Promise.all([
    bookMeta(url, source.bookID),
    // No book filter, so the node may answer from the vector index and the panel spans every book.
    gql(url, passageQuery(vecLiteral(source.vector), howMany + 1)),
  ]);
  if (res.errors?.length) throw new SimilarError(500, res.errors.map((e) => e.message).join("; "));
  return {
    chunkID: source.chunkID,
    bookID: source.bookID,
    title: meta.title,
    author: meta.author,
    text: source.text,
    ms: res.ms,
    rows: similarPassages(res.data, source.chunkID).slice(0, howMany),
  };
}
