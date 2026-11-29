import { gqlData } from "./defra.ts";
import { chunksOf, commitsOf, editDoc, headsOf, isComposite } from "./books.ts";
import type { DemoNode } from "./nodes.ts";

export const ARTICLE_TITLE = "Tides";

export const ARTICLE_TEXT = `# Tides

Twice a day the sea climbs the beach and falls back. The moon pulls the water on the near side of the earth toward it, and the far side bulges too.

The sun pulls as well, but less. When sun and moon line up, the tides run highest, and sailors call them spring tides.

Between those weeks the pulls cross, and the tide barely moves. These quiet tides are called neaps.

# Reading a tide table

A tide table lists the time and height of each high and low water. Heights count from chart datum, a low level the water rarely falls below.

Harbours far up an estuary see the tide late, because the wave of water takes hours to travel up the channel.`;

export async function articleOn(node: DemoNode) {
  const d = await gqlData(node.url, `query { Article { _docID title body } }`);
  const a = d.Article?.[0];
  if (!a) return { docID: null, body: "", heads: [], chunks: [], commits: 0 };
  const [chunks, commits] = await Promise.all([chunksOf(node.url, "Article", a._docID), commitsOf(node.url, a._docID)]);
  const body: string = a.body ?? "";
  const pos = (t: string) => {
    const i = body.indexOf(t);
    return i < 0 ? Number.MAX_SAFE_INTEGER : i;
  };
  chunks.sort((x, y) => pos(x.text) - pos(y.text));
  return {
    docID: a._docID as string,
    title: a.title as string,
    body,
    heads: headsOf(commits),
    chunks,
    commits: commits.filter(isComposite).length,
  };
}

export async function createArticle(node: DemoNode): Promise<string> {
  const d = await gqlData(
    node.url,
    `mutation ($title: String, $body: String) { add_Article(input: {title: $title, body: $body}) { _docID } }`,
    { title: ARTICLE_TITLE, body: ARTICLE_TEXT },
  );
  return d.add_Article[0]._docID;
}

export async function saveArticle(node: DemoNode, docID: string, body: string) {
  return editDoc(node.url, "Article", docID, body);
}
