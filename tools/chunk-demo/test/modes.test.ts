import { test } from "node:test";
import assert from "node:assert/strict";
import {
  ASK_MODES,
  ASK_MODE_DEFAULT,
  RRF_K,
  askMode,
  foundLine,
  fuseRankings,
  keywordFilter,
  keywordPassages,
  keywordQuery,
  keywordRanked,
  keywordScores,
  keywordTerms,
  likeWord,
  meaningRanked,
  needsEmbedding,
  ranQueries,
  rankedFor,
  scoreLabel,
  shownRanking,
} from "../lib/modes.ts";
import { markedWords } from "../ui/app/ask.js";

const passage = (chunkID: string, bookID: string, sim: number | null, text = `text ${chunkID}`) => ({
  chunkID,
  bookID,
  sim,
  text,
});

const keyed = (chunkID: string, bookID: string, keyword: number, text = `text ${chunkID}`) => ({
  chunkID,
  bookID,
  title: "",
  author: "",
  keyword,
  text,
});

test("askMode reads the three modes and falls back to meaning", () => {
  assert.deepEqual([...ASK_MODES], ["meaning", "keyword", "blended"]);
  assert.equal(ASK_MODE_DEFAULT, "meaning");
  assert.equal(askMode("keyword"), "keyword");
  assert.equal(askMode(" Blended "), "blended");
  assert.equal(askMode("semantic"), "meaning");
  assert.equal(askMode("hybrid"), "blended");
  assert.equal(askMode("lexical"), "keyword");
  assert.equal(askMode("nonsense"), ASK_MODE_DEFAULT);
  assert.equal(askMode(undefined), ASK_MODE_DEFAULT);
});

test("only a search that reads meaning needs the embedding model", () => {
  assert.equal(needsEmbedding("meaning"), true);
  assert.equal(needsEmbedding("blended"), true);
  assert.equal(needsEmbedding("keyword"), false);
});

test("keywordTerms lowercases, drops stopwords and duplicates, and takes a few words", () => {
  assert.deepEqual(keywordTerms("What is the Meaning of Rivers?"), ["meaning", "rivers"]);
  assert.deepEqual(keywordTerms("rivers Rivers RIVERS"), ["rivers"]);
  assert.deepEqual(keywordTerms(""), []);
  // A question of nothing but common words still searches what it has.
  assert.deepEqual(keywordTerms("the and of"), ["of"]);
});

test("keywordTerms keeps at most eight words, in the order they were asked", () => {
  const terms = keywordTerms("alpha beta gamma delta epsilon zeta eta theta iota kappa");
  assert.deepEqual(terms, ["alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta"]);
  assert.equal(keywordTerms("alpha beta gamma", 2).length, 2);
});

test("likeWord wraps a word in wildcards and drops the ones a reader typed", () => {
  assert.equal(likeWord("river"), "%river%");
  assert.equal(likeWord("50%_off"), "%50off%");
  assert.equal(likeWord(""), "%%");
});

test("keywordFilter nests a book scope and one pattern per word", () => {
  assert.equal(keywordFilter([]), "");
  assert.equal(keywordFilter(["river"]), `filter: {text: {_ilike: "%river%"}}`);
  assert.equal(
    keywordFilter(["river", "sea"]),
    `filter: {_or: [{text: {_ilike: "%river%"}}, {text: {_ilike: "%sea%"}}]}`,
  );
  assert.equal(
    keywordFilter(["river"], "b1"),
    `filter: {_and: [{_sourceID: {_eq: $id}}, {text: {_ilike: "%river%"}}]}`,
  );
});

test("keywordQuery asks the chunk collection and keeps the book scope as a variable", () => {
  const one = keywordQuery(["river"], 20);
  assert.match(one, /^query \{/);
  assert.match(one, /_docID text _sourceID/);
  assert.match(one, /source \{ _docID title author \}/);
  assert.match(one, /limit: 20/);
  assert.doesNotMatch(one, /\$id/);
  const scoped = keywordQuery(["river"], 5, "b1");
  assert.match(scoped, /^query \(\$id: ID\)/);
  assert.match(scoped, /_sourceID: \{_eq: \$id\}/);
});

test("keywordScores ranks a passage holding a word more often above one holding it less", () => {
  const scored = keywordScores(["river"], [
    { id: "a", text: "river river river" },
    { id: "b", text: "the river flows" },
    { id: "c", text: "nothing here at all" },
  ]);
  const [a, b, c] = [scored.get("a")!, scored.get("b")!, scored.get("c")!];
  assert.ok(a > b, `${a} should beat ${b}`);
  assert.ok(b > c);
  assert.equal(c, 0);
});

test("keywordScores weighs a word found in every passage below one found in a single passage", () => {
  const common = keywordScores(["river"], [
    { id: "a", text: "river one" },
    { id: "b", text: "river two" },
  ]);
  const rare = keywordScores(["river"], [
    { id: "a", text: "river one" },
    { id: "b", text: "sea two" },
  ]);
  assert.ok(rare.get("a")! > common.get("a")!);
});

test("keywordScores answers an empty reply with an empty map", () => {
  assert.equal(keywordScores(["river"], []).size, 0);
});

test("keywordPassages reads the node's reply, drops empty rows and sorts best first", () => {
  const rows = keywordPassages(
    {
      Book__body_chunk: [
        { _docID: "c1", _sourceID: "b1", text: "the river", source: { _docID: "b1", title: "Rivers", author: "Anon" } },
        { _docID: "c2", _sourceID: "b2", text: "", source: { title: "Sea" } },
        { _docID: "c3", _sourceID: "b2", text: "river river river", source: { title: "Sea" } },
      ],
    },
    ["river"],
  );
  assert.equal(rows.length, 2);
  assert.equal(rows[0].chunkID, "c3");
  assert.equal(rows[0].title, "Sea");
  assert.equal(rows[1].bookID, "b1");
  assert.equal(rows[1].author, "Anon");
  assert.ok(rows[0].keyword > rows[1].keyword);
});

test("keywordPassages answers a reply that never came back with no rows", () => {
  assert.deepEqual(keywordPassages(undefined, ["river"]), []);
  assert.deepEqual(keywordPassages({ Book__body_chunk: null }, ["river"]), []);
});

test("fuseRankings sums 1/(k+rank) over the lists that found a passage, at k = 60", () => {
  assert.equal(RRF_K, 60);
  const fused = fuseRankings(
    [passage("m1", "b1", 0.9), passage("m2", "b2", 0.8)],
    [keyed("m2", "b2", 3), keyed("k1", "b3", 2)],
  );
  const by = new Map(fused.map((r) => [r.chunkID, r]));
  assert.equal(by.get("m2")!.score, 0.032522);
  assert.equal(by.get("m1")!.score, 0.016393);
  assert.equal(by.get("k1")!.score, 0.016129);
  assert.deepEqual(
    fused.map((r) => r.chunkID),
    ["m2", "m1", "k1"],
  );
});

test("fuseRankings keeps each score a passage was ranked by, and names both searches that found it", () => {
  const [top] = fuseRankings([passage("m2", "b2", 0.8)], [keyed("m2", "b2", 3)]);
  assert.equal(top.sim, 0.8);
  assert.equal(top.keyword, 3);
  assert.deepEqual(top.foundBy, ["meaning", "keyword"]);
  assert.equal(foundLine(top.foundBy), "meaning + keyword");
  assert.equal(top.bookID, "b2");
  assert.equal(top.text, "text m2");
});

test("fuseRankings keeps one search's own list a single-source ranking", () => {
  const fused = fuseRankings([passage("m1", "b1", 0.9)], []);
  assert.deepEqual(fused.map((r) => [r.chunkID, r.foundBy, r.score]), [["m1", ["meaning"], 0.016393]]);
  const only = fuseRankings([], [keyed("k1", "b3", 2)]);
  assert.deepEqual(only.map((r) => [r.chunkID, r.foundBy, r.score]), [["k1", ["keyword"], 0.016393]]);
});

test("fuseRankings breaks a tie on the passage id, so two runs agree", () => {
  const fused = fuseRankings([passage("z", "b1", 0.5)], [keyed("a", "b2", 1)]);
  assert.deepEqual(fused.map((r) => r.chunkID), ["a", "z"]);
});

test("fuseRankings takes the fusion constant as an argument", () => {
  const [row] = fuseRankings([passage("m1", "b1", 1)], [], 1);
  assert.equal(row.score, 0.5);
});

test("fuseRankings keeps a passage that came back without an id apart from every other", () => {
  const fused = fuseRankings([{ chunkID: "", bookID: "b1", sim: 1, text: "first" }], [{ chunkID: "", bookID: "b2", keyword: 1, title: "", author: "", text: "second" }]);
  assert.equal(fused.length, 2);
  assert.deepEqual(fused.map((r) => r.text).sort(), ["first", "second"]);
});

test("meaningRanked carries the similarity as its score", () => {
  const rows = meaningRanked([passage("m1", "b1", 0.25), passage("m2", "b2", null)]);
  assert.deepEqual(
    rows.map((r) => [r.chunkID, r.sim, r.keyword, r.score, r.foundBy]),
    [
      ["m1", 0.25, null, 0.25, ["meaning"]],
      ["m2", null, null, 0, ["meaning"]],
    ],
  );
});

test("keywordRanked carries the keyword score as its score", () => {
  const rows = keywordRanked([keyed("k1", "b1", 4.5)]);
  assert.deepEqual(rows.map((r) => [r.chunkID, r.sim, r.keyword, r.score, r.foundBy]), [["k1", null, 4.5, 4.5, ["keyword"]]]);
});

test("scoreLabel keeps the digits that tell a small fused score from another", () => {
  assert.equal(scoreLabel(0), "0.000");
  assert.equal(scoreLabel(2.5), "2.50");
  assert.equal(scoreLabel(0.5), "0.500");
  assert.equal(scoreLabel(0.05), "0.0500");
  assert.equal(scoreLabel(0.016393), "0.0164");
  assert.equal(scoreLabel(0.005), "5.00e-3");
  assert.equal(scoreLabel("nope"), "—");
  assert.equal(scoreLabel(undefined), "—");
});

test("rankedFor picks the mode's own list: meaning, keyword, or the fusion of both", () => {
  const meaning = [passage("m1", "b1", 0.9), passage("m2", "b2", 0.4)];
  const keyword = [keyed("k1", "b1", 3.5)];
  assert.deepEqual(rankedFor("meaning", meaning, keyword).map((r) => [r.chunkID, r.foundBy]), [
    ["m1", ["meaning"]],
    ["m2", ["meaning"]],
  ]);
  assert.deepEqual(rankedFor("keyword", meaning, keyword).map((r) => [r.chunkID, r.foundBy]), [["k1", ["keyword"]]]);
  assert.deepEqual(
    rankedFor("blended", meaning, keyword).map((r) => [r.chunkID, r.foundBy]),
    [
      ["k1", ["keyword"]],
      ["m1", ["meaning"]],
      ["m2", ["meaning"]],
    ],
  );
});

test("rankedFor answers an empty list when the search it names found nothing", () => {
  assert.deepEqual(rankedFor("keyword", [passage("m1", "b1", 0.9)], []), []);
  assert.deepEqual(rankedFor("meaning", [], [keyed("k1", "b1", 3.5)]), []);
});

test("shownRanking keeps the whole ranked list, cut per book, when grouping is on", () => {
  const ranked = [
    keyed("a1", "b1", 9),
    keyed("a2", "b1", 8),
    keyed("b1", "b2", 7),
    keyed("b2", "b2", 6),
    keyed("c1", "b3", 5),
  ].map((row) => keywordRanked([row])[0]);
  const shown = shownRanking(ranked, { books: 2, passages: 1 }, null);
  assert.deepEqual(shown.map((r) => r.chunkID), ["a1", "b1"]);
});

test("shownRanking takes the head of the ranked list across the library when grouping is off", () => {
  const ranked = [
    keyed("a1", "b1", 9),
    keyed("a2", "b1", 8),
    keyed("b1", "b2", 7),
    keyed("b2", "b2", 6),
  ].map((row) => keywordRanked([row])[0]);
  const shown = shownRanking(ranked, { books: 1, passages: 1 }, 3);
  assert.deepEqual(shown.map((r) => r.chunkID), ["a1", "a2", "b1"]);
});

test("shownRanking cuts every mode the same way, so one switch serves them all", () => {
  const ranked = rankedFor("blended", [passage("m1", "b1", 0.9), passage("m2", "b1", 0.5)], [keyed("k1", "b2", 4)]);
  const firstPerBook = ranked.map((r) => r.bookID).filter((bookID, i, all) => all.indexOf(bookID) === i);
  assert.deepEqual(shownRanking(ranked, { books: 2, passages: 1 }, null).map((r) => r.bookID), firstPerBook);
  assert.deepEqual(shownRanking(ranked, { books: 2, passages: 1 }, 1).map((r) => r.chunkID), [ranked[0].chunkID]);
});

/* ---------- the queries a search ran ---------- */

test("ranQueries keeps each search's own query in the order the searches ran", () => {
  const runs = ranQueries([
    { mode: "meaning", query: "query { Book__body_chunk { _docID } }" },
    { mode: "keyword", query: "query { Book__body_chunk(filter: {text: {_ilike: \"%whale%\"}}) { _docID } }" },
  ]);
  assert.deepEqual(runs.map((r) => r.mode), ["meaning", "keyword"]);
  assert.match(runs[1].query, /_ilike/);
});

test("ranQueries drops a search that never reached the node", () => {
  assert.deepEqual(ranQueries([{ mode: "meaning", query: undefined }]), []);
  assert.deepEqual(ranQueries([{ mode: "keyword", query: "   " }]), []);
  assert.deepEqual(ranQueries([]), []);
  assert.deepEqual(ranQueries([{ mode: "meaning" }, { mode: "keyword", query: "query { a }" }]).map((r) => r.mode), ["keyword"]);
});

test("a query is carried with the variables it ran with, so it can be explained again", () => {
  const [one] = ranQueries([{ mode: "meaning", query: "query ($id: String) { Book(docID: $id) { title } }", variables: { id: "b1" } }]);
  assert.deepEqual(one.variables, { id: "b1" });
  assert.equal("variables" in ranQueries([{ mode: "meaning", query: "query { Book { title } }" }])[0], false);
});

test("a blended search ran two queries, so both are explained", () => {
  const runs = ranQueries([
    { mode: "meaning", query: "query { meaning }" },
    { mode: "keyword", query: "query { keyword }" },
  ]);
  assert.equal(runs.length, 2);
  assert.deepEqual(runs.map((r) => r.mode), ["meaning", "keyword"]);
});

/* ---------- the words a result is allowed to mark ---------- */

test("only a word search's own result marks the query's words", () => {
  // A meaning result is never marked: its passage need not hold the words typed at all.
  assert.deepEqual(markedWords("meaning", "the whale and the sea", ["meaning"]), []);
  assert.deepEqual(markedWords("keyword", "the whale and the sea", ["keyword"]), ["the", "whale", "and", "sea"]);
});

test("a blended result marks words only when the word search found that passage", () => {
  const text = "Rivers carry sand";
  assert.deepEqual(markedWords("blended", text, ["meaning"]), []);
  assert.deepEqual(markedWords("blended", text, ["meaning", "keyword"]), ["rivers", "carry", "sand"]);
  assert.deepEqual(markedWords("blended", text, ["keyword"]), ["rivers", "carry", "sand"]);
});

test("markedWords is untroubled by a missing foundBy and repeats each word once", () => {
  assert.deepEqual(markedWords("keyword", "Sea sea SEA", undefined), ["sea"]);
  assert.deepEqual(markedWords("blended", "sea", null), []);
  assert.deepEqual(markedWords("keyword", "a of", ["keyword"]), []);
});
