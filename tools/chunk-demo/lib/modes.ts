// Ask modes: meaning (vector similarity), keyword (word matches), and blended (rank fusion).
import { trimPerBook, type AskCounts, type Passage } from "./grouped.ts";

export const ASK_MODES = ["meaning", "keyword", "blended"] as const;
export type AskMode = (typeof ASK_MODES)[number];
export const ASK_MODE_DEFAULT: AskMode = "meaning";

/** The constant reciprocal rank fusion uses; the usual value, so a first place is worth 1/61. */
export const RRF_K = 60;

/** BM25's term saturation and length normalisation, at their usual defaults. */
export const BM25_K1 = 1.2;
export const BM25_B = 0.75;

const ALIASES: Record<string, AskMode> = {
  meaning: "meaning",
  semantic: "meaning",
  vector: "meaning",
  keyword: "keyword",
  word: "keyword",
  lexical: "keyword",
  blended: "blended",
  blend: "blended",
  both: "blended",
  hybrid: "blended",
};

/** A mode as the page or an API caller names it, always one the app knows. */
export function askMode(raw: unknown): AskMode {
  const key = String(raw ?? "").trim().toLowerCase();
  return ALIASES[key] ?? ASK_MODE_DEFAULT;
}

/** Only a search that reads meaning needs the embedding model. */
export const needsEmbedding = (mode: AskMode): boolean => mode !== "keyword";

/** Words too common to say what a reader is looking for. */
const STOPWORDS = new Set([
  "the", "and", "for", "are", "but", "not", "you", "all", "any", "can", "had", "her", "his", "was",
  "one", "our", "out", "who", "why", "how", "what", "when", "where", "which", "with", "from", "into",
  "that", "this", "these", "those", "there", "their", "them", "then", "than", "about", "after", "before",
  "does", "did", "done", "has", "have", "having", "its", "it's", "she", "him", "hers", "were", "will",
  "would", "could", "should", "some", "something", "anything", "tell", "know", "like", "just", "very",
]);

/**
 * The words a keyword search looks for: lowercased, deduplicated, without the stopwords that would
 * match every passage. A query of nothing but such words still searches what it has.
 */
export function keywordTerms(text: string, max = 8): string[] {
  const words = String(text ?? "").toLowerCase().match(/[a-z0-9']+/g) ?? [];
  const long = words.filter((w) => w.length >= 3 && !STOPWORDS.has(w));
  const usable = long.length ? long : words.filter((w) => w.length >= 2 && !STOPWORDS.has(w));
  return [...new Set(usable)].slice(0, max);
}

/** A pattern for one word; the wildcards a reader typed would change the pattern's meaning. */
export const likeWord = (term: string): string => `%${String(term ?? "").replace(/[%_\\"]/g, "")}%`;

/**
 * The filter that finds a passage holding any of the words. The chunk collection carries no
 * full-text index, so this is a pattern match on `text` and the ranking happens in the app.
 */
export function keywordFilter(terms: string[], bookID = ""): string {
  const any = terms.map((t) => `{text: {_ilike: ${JSON.stringify(likeWord(t))}}}`);
  const parts: string[] = [];
  if (bookID) parts.push("{_sourceID: {_eq: $id}}");
  if (any.length === 1) parts.push(any[0]);
  else if (any.length > 1) parts.push(`{_or: [${any.join(", ")}]}`);
  if (!parts.length) return "";
  return `filter: ${parts.length === 1 ? parts[0] : `{_and: [${parts.join(", ")}]}`}`;
}

export function keywordQuery(terms: string[], limit: number, bookID = ""): string {
  const head = bookID ? "query ($id: String)" : "query";
  const filter = keywordFilter(terms, bookID);
  return `${head} {
  Book__body_chunk(${filter ? `${filter}, ` : ""}limit: ${limit}) {
    _docID text _sourceID
    source { _docID title author }
  }
}`;
}

const tokensOf = (text: unknown): string[] => String(text ?? "").toLowerCase().match(/[a-z0-9']+/g) ?? [];

export interface KeywordDoc {
  id: string;
  text: string;
}

/**
 * BM25 over the passages a keyword read returned: term frequency with length normalisation, and an
 * inverse document frequency from how many of those passages hold the term. The node keeps no
 * corpus-wide statistics for passage text, so the matched set stands in for the whole library.
 */
export function keywordScores(
  terms: string[],
  docs: KeywordDoc[],
  k1 = BM25_K1,
  b = BM25_B,
): Map<string, number> {
  const out = new Map<string, number>();
  if (!docs.length) return out;
  const counted = docs.map((d) => tokensOf(d.text));
  const n = counted.length;
  const held = terms.map((term) => counted.reduce((sum, tokens) => sum + (tokens.includes(term) ? 1 : 0), 0));
  const average = counted.reduce((sum, tokens) => sum + tokens.length, 0) / n;
  counted.forEach((tokens, i) => {
    let score = 0;
    terms.forEach((term, t) => {
      const tf = tokens.filter((w) => w === term).length;
      if (!tf) return;
      const idf = Math.log(1 + (n - held[t] + 0.5) / (held[t] + 0.5));
      const length = average > 0 ? tokens.length / average : 0;
      score += idf * ((tf * (k1 + 1)) / (tf + k1 * (1 - b + b * length)));
    });
    out.set(docs[i].id, Math.round(score * 1e6) / 1e6);
  });
  return out;
}

export interface KeywordPassage {
  chunkID: string;
  bookID: string;
  title: string;
  author: string;
  text: string;
  keyword: number;
}

const usableText = (row: any): boolean => typeof row?.text === "string" && row.text !== "";

const numberOrNull = (raw: unknown): number | null => {
  if (raw === undefined || raw === null || raw === "") return null;
  const n = Number(raw);
  return Number.isFinite(n) ? n : null;
};

const rounded = (n: number) => Math.round(n * 1e6) / 1e6;

/** The keyword reply flattened and scored, best first; equal scores keep the node's order. */
export function keywordPassages(data: any, terms: string[]): KeywordPassage[] {
  const rows: any[] = Array.isArray(data?.Book__body_chunk) ? data.Book__body_chunk : [];
  const kept = rows.filter(usableText);
  // Two passages can hold the same text, so scoring is keyed on the place in the reply.
  const scored = keywordScores(
    terms,
    kept.map((r, i) => ({ id: String(i), text: r.text })),
  );
  return kept
    .map((r, i) => ({
      chunkID: String(r._docID ?? ""),
      bookID: String(r._sourceID ?? r?.source?._docID ?? ""),
      title: String(r?.source?.title ?? ""),
      author: String(r?.source?.author ?? ""),
      text: String(r.text),
      keyword: scored.get(String(i)) ?? 0,
    }))
    .sort((a, b) => b.keyword - a.keyword);
}

/** A passage with the score it was ranked by, and the searches that found it. */
export interface RankedPassage {
  chunkID: string;
  bookID: string;
  title: string;
  author: string;
  text: string;
  sim: number | null;
  keyword: number | null;
  score: number;
  foundBy: AskMode[];
}

/** The order the lists are fused in twice: once to add up, once to word the found-by line. */
const RANK_ORDER = ["meaning", "keyword"] as const;

/**
 * Reciprocal rank fusion of the two ranked lists: a passage's score is the sum, over the lists that
 * returned it, of 1 / (k + its place in that list). A passage both searches found outranks one only
 * one of them did.
 */
export function fuseRankings(meaning: Passage[], keyword: KeywordPassage[], k = RRF_K): RankedPassage[] {
  const rows = new Map<string, RankedPassage>();
  const take = (list: { chunkID: string }[], mode: AskMode) => {
    list.forEach((row: any, i) => {
      // A passage with no id still holds text a reader should see; its place keeps it apart.
      const key = row.chunkID ? `id:${row.chunkID}` : `${mode}#${i}`;
      const held: RankedPassage = rows.get(key) ?? {
        chunkID: String(row.chunkID ?? ""),
        bookID: String(row.bookID ?? ""),
        title: String(row.title ?? ""),
        author: String(row.author ?? ""),
        text: String(row.text ?? ""),
        sim: null,
        keyword: null,
        score: 0,
        foundBy: [],
      };
      if (!held.foundBy.includes(mode)) held.foundBy.push(mode);
      held.score += 1 / (k + i + 1);
      if (mode === "meaning") held.sim = numberOrNull(row.sim);
      else held.keyword = numberOrNull(row.keyword);
      rows.set(key, held);
    });
  };
  take(meaning, "meaning");
  take(keyword, "keyword");
  return [...rows.values()]
    .map((row) => ({
      ...row,
      score: rounded(row.score),
      // The lists are always read in this order, so two runs never disagree on what found a passage.
      foundBy: RANK_ORDER.filter((mode) => row.foundBy.includes(mode)),
    }))
    .sort((a, b) => b.score - a.score || a.chunkID.localeCompare(b.chunkID));
}

/** One search's own list, in its own order, in the shape a fused list has. */
export function meaningRanked(rows: Passage[]): RankedPassage[] {
  return rows.map((row) => ({
    chunkID: row.chunkID,
    bookID: row.bookID,
    title: row.title ?? "",
    author: row.author ?? "",
    text: row.text,
    sim: numberOrNull(row.sim),
    keyword: null,
    score: numberOrNull(row.sim) ?? 0,
    foundBy: ["meaning"],
  }));
}

export function keywordRanked(rows: KeywordPassage[]): RankedPassage[] {
  return rows.map((row) => ({
    chunkID: row.chunkID,
    bookID: row.bookID,
    title: row.title,
    author: row.author,
    text: row.text,
    sim: null,
    keyword: numberOrNull(row.keyword),
    score: numberOrNull(row.keyword) ?? 0,
    foundBy: ["keyword"],
  }));
}

/** Which searches found a passage, worded for the reader. */
export const foundLine = (foundBy: string[]): string => foundBy.join(" + ");

/**
 * A mode's own ranked list, before the page decides how much of it to show: one list for meaning,
 * the word ranking for keyword, and the rank fusion of both for blended.
 */
export function rankedFor(mode: AskMode, meaning: Passage[], keyword: KeywordPassage[]): RankedPassage[] {
  if (mode === "blended") return fuseRankings(meaning, keyword);
  if (mode === "keyword") return keywordRanked(keyword);
  return meaningRanked(meaning);
}

/**
 * The passages a page shows: per book in the ranked order when grouping is on, or the head of the
 * ranked list across the library when it is off. A keyword search has no vector groups, so its
 * books come from this ranking too; one cut serves every mode.
 */
export function shownRanking(
  ranked: RankedPassage[],
  counts: AskCounts,
  plainLimit: number | null,
): RankedPassage[] {
  if (plainLimit === null) return trimPerBook(ranked, counts);
  return ranked.slice(0, plainLimit);
}

/** One query a search ran, with the variables it ran with, so the same query can be explained again. */
export interface RanQuery {
  mode: AskMode;
  query: string;
  variables?: Record<string, unknown>;
}

/**
 * The queries a search ran, in the order the searches ran. A search that never reached the node
 * (a keyword read with no word to look for) contributes nothing, so the panel never explains a
 * query the answer did not come from.
 */
export function ranQueries(
  runs: { mode: AskMode; query?: string; variables?: Record<string, unknown> }[],
): RanQuery[] {
  const out: RanQuery[] = [];
  for (const run of runs) {
    const query = String(run?.query ?? "").trim();
    if (!query) continue;
    out.push(run.variables ? { mode: run.mode, query, variables: run.variables } : { mode: run.mode, query });
  }
  return out;
}

/** A score as the page shows it: small fused scores keep the digits that tell them apart. */
export function scoreLabel(score: unknown): string {
  const n = Number(score);
  if (!Number.isFinite(n)) return "—";
  if (n === 0) return "0.000";
  const size = Math.abs(n);
  if (size >= 1) return n.toFixed(2);
  if (size >= 0.1) return n.toFixed(3);
  if (size >= 0.01) return n.toFixed(4);
  return n.toExponential(2);
}
