import { gqlData, q } from "./defra.ts";
import type { ChunkDoc } from "./books.ts";

export interface PassageAsk {
  at: number;
  old: string;
  text: string;
}

export interface Passage {
  at: number;
  text: string;
  chars: number;
}

export interface Change {
  at: number;
  old: string;
  text: string;
  body: string;
}

export interface ChunkSnapshot {
  chunks: ChunkDoc[];
  withVector: Set<string> | null;
}

export interface ChunkStats {
  total: number;
  before: number;
  created: number;
  kept: number;
  deleted: number;
  retexted: number;
  sameDocIDs: number;
  vectorsRecomputed: number | null;
  vectorsPending: number | null;
  createdChunks: ChunkDoc[];
  deletedChunks: ChunkDoc[];
}

const chunksQ = (docID: string) =>
  `query {\n  Book__body_chunk(filter: {_sourceID: {_eq: ${q(docID)}}}) {\n    _docID hash sourceCID text\n  }\n}`;

const waitingQ = (docID: string) =>
  `query {\n  Book__body_chunk(filter: {_sourceID: {_eq: ${q(docID)}}, body_v: {_eq: null}}) {\n    _docID\n  }\n}`;

const commitsQ = (docID: string) =>
  `query {\n  _commits(docID: ${q(docID)}) {\n    cid height fieldName\n  }\n}`;

export const chunkListQuery = (docID: string) => chunksQ(docID);
export const chunkVectorQuery = (docID: string) => waitingQ(docID);

/** How long an edit waits for the node to embed the chunks it cut, since a vector is written after the text. */
export const VECTOR_POLL_TRIES = 6;
export const VECTOR_POLL_MS = 250;

/** The chunks a snapshot still holds without a vector, which is what an edit waits a moment for. */
export function vectorsAwaited(chunks: ChunkDoc[], withVector: Set<string> | null): string[] {
  if (!withVector) return [];
  return chunks.filter((c) => !withVector.has(c._docID)).map((c) => c._docID);
}

/** The chunk documents of a book and which of them already carry a vector. */
export async function snapshotOf(url: string, docID: string, embeds: boolean): Promise<ChunkSnapshot> {
  const chunks: ChunkDoc[] = (await gqlData(url, chunksQ(docID))).Book__body_chunk ?? [];
  if (!embeds) return { chunks, withVector: null };
  // A chunk is written once with its vector, so the ones still missing a vector are the ones the node has not embedded yet.
  try {
    const d = await gqlData(url, waitingQ(docID));
    const waiting = new Set((d.Book__body_chunk ?? []).map((c: any) => c._docID as string));
    return { chunks, withVector: new Set(chunks.filter((c) => !waiting.has(c._docID)).map((c) => c._docID)) };
  } catch {
    return { chunks, withVector: null };
  }
}

export function diffSnapshot(before: ChunkSnapshot, after: ChunkSnapshot): ChunkStats {
  const wasHash = new Map(before.chunks.map((c) => [c.hash, c]));
  const nowHash = new Set(after.chunks.map((c) => c.hash));
  const createdChunks = after.chunks.filter((c) => !wasHash.has(c.hash));
  const deletedChunks = before.chunks.filter((c) => !nowHash.has(c.hash));
  const kept = after.chunks.filter((c) => wasHash.has(c.hash));
  const vectors = after.withVector;
  return {
    total: after.chunks.length,
    before: before.chunks.length,
    created: createdChunks.length,
    kept: kept.length,
    deleted: deletedChunks.length,
    // DefraDB names `hash` the chunk's identity within its parent and never writes the same hash twice, so this must be 0.
    retexted: kept.filter((c) => wasHash.get(c.hash)?.text !== c.text).length,
    sameDocIDs: kept.filter((c) => wasHash.get(c.hash)?._docID === c._docID).length,
    vectorsRecomputed: vectors ? createdChunks.filter((c) => vectors.has(c._docID)).length : null,
    vectorsPending: vectors ? after.chunks.filter((c) => !vectors.has(c._docID)).length : null,
    createdChunks,
    deletedChunks,
  };
}

/** A book's chunks read again until the ones the write cut have their vectors, since a vector follows its text. */
async function settledAfter(url: string, docID: string, embeds: boolean, before: ChunkSnapshot): Promise<ChunkSnapshot> {
  const wasHash = new Set(before.chunks.map((c) => c.hash));
  let after = await snapshotOf(url, docID, embeds);
  for (let tries = 0; embeds && tries < VECTOR_POLL_TRIES; tries++) {
    if (!vectorsAwaited(after.chunks.filter((c) => !wasHash.has(c.hash)), after.withVector).length) break;
    await new Promise((r) => setTimeout(r, VECTOR_POLL_MS));
    after = await snapshotOf(url, docID, embeds);
  }
  return after;
}

/** The paragraphs a reader can pick, at the offset their text really starts at; a heading is not one. */
export function passagesOf(body: string): Passage[] {
  const out: Passage[] = [];
  const take = (start: number, end: number) => {
    const raw = body.slice(start, end);
    const text = raw.trim();
    if (!text || text.startsWith("# ")) return;
    const at = start + (raw.length - raw.trimStart().length);
    out.push({ at, text, chars: text.length });
  };
  let from = 0;
  for (const m of body.matchAll(/\n[ \t]*\n/g)) {
    take(from, m.index);
    from = m.index + m[0].length;
  }
  take(from, body.length);
  return out;
}

/** The body with one passage swapped, checked against the text the reader was shown. */
export function replacePassage(body: string, ask: PassageAsk): Change {
  const old = String(ask.old ?? "");
  const text = String(ask.text ?? "").replace(/\r\n/g, "\n");
  if (!old.trim()) throw new Error("send the passage's own text");
  if (!text.trim()) throw new Error("the new text is empty");
  if (!body) throw new Error("this book has no body");
  const hint = Math.max(0, Math.round(Number(ask.at) || 0));
  const at = body.startsWith(old, hint) ? hint : body.indexOf(old);
  if (at < 0) throw new Error("that passage is no longer in the book; reload the page and pick it again");
  return { at, old, text, body: body.slice(0, at) + text + body.slice(at + old.length) };
}

/** The chunks whose text sits inside `body[at, at + length)`, found the way the reader places them. */
export function chunksInSpan(chunks: ChunkDoc[], body: string, at: number, length: number): string[] {
  const end = at + Math.max(0, length);
  const out: string[] = [];
  for (const c of chunks) {
    const text = c.text ?? "";
    if (!text) continue;
    let from = 0;
    // A short passage can repeat many times; a handful of tries finds a real overlap without walking a whole book.
    for (let n = 0; n < 8; n++) {
      const i = body.indexOf(text, from);
      if (i < 0) break;
      if (i < end && i + text.length > at) {
        out.push(c._docID);
        break;
      }
      from = i + 1;
    }
  }
  return out;
}

const composite = (c: any) => !c.fieldName || c.fieldName === "_C";

async function commitsOf(url: string, docID: string): Promise<any[]> {
  const d = await gqlData(url, commitsQ(docID)).catch(() => ({ _commits: [] }));
  return (d._commits ?? []).filter(composite).sort((a: any, b: any) => (b.height ?? 0) - (a.height ?? 0));
}

/** One passage rewritten through the Book's body, with the chunk collection read before and after. */
export async function editPassage(url: string, docID: string, ask: PassageAsk, embeds: boolean) {
  const t0 = performance.now();
  const bookQ = `query {\n  Book(docID: ${q(docID)}) {\n    body\n  }\n}`;
  const found = await gqlData(url, bookQ);
  const body: string = found.Book?.[0]?.body ?? "";
  const change = replacePassage(body, ask);

  const [before, commitsBefore] = await Promise.all([snapshotOf(url, docID, embeds), commitsOf(url, docID)]);
  const mutation = `mutation ($body: String) {\n  update_Book(docID: ${q(docID)}, input: {body: $body}) {\n    _docID\n  }\n}`;
  const tw = performance.now();
  await gqlData(url, mutation, { body: change.body });
  const writeMs = Math.round(performance.now() - tw);

  const [after, commitsAfter] = await Promise.all([settledAfter(url, docID, embeds, before), commitsOf(url, docID)]);
  const chunks = diffSnapshot(before, after);
  const newest = commitsAfter[0] ?? null;

  return {
    docID,
    at: change.at,
    old: change.old,
    text: change.text,
    length: change.body.length,
    chunks: {
      ...chunks,
      createdChunks: chunks.createdChunks.slice(0, 12),
      deletedChunks: chunks.deletedChunks.slice(0, 12),
    },
    oldChunkIDs: chunksInSpan(before.chunks, body, change.at, change.old.length),
    newChunkIDs: chunksInSpan(after.chunks, change.body, change.at, change.text.length),
    commit: newest ? { cid: newest.cid as string, height: Number(newest.height) || 0 } : null,
    commits: { before: commitsBefore.length, after: commitsAfter.length },
    writeMs,
    totalMs: Math.round(performance.now() - t0),
    queries: { book: bookQ, chunks: chunksQ(docID), vectors: embeds ? waitingQ(docID) : "", mutation, commits: commitsQ(docID) },
  };
}
