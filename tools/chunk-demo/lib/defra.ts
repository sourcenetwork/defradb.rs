export const BOOK_MAX_CHARS = Number(process.env.CHUNK_DEMO_MAX_CHARS ?? 1200);
export const ARTICLE_MAX_CHARS = 240;

export function bookSdl(dimensions: number, model: string): string {
  const embedding = dimensions
    ? `\n  body_v: [Float32!] @embedding(fields: ["body"], provider: "ollama", model: "${model}") @index(vector: {dimensions: ${dimensions}})`
    : "";
  return `type Book {
  title: String
  author: String
  body: String @chunk(maxChars: ${BOOK_MAX_CHARS})${embedding}
}`;
}

export const ARTICLE_SDL = `type Article {
  title: String
  body: String @chunk(maxChars: ${ARTICLE_MAX_CHARS})
}`;

export interface GqlResult {
  data?: any;
  errors?: { message: string }[];
  extensions?: any;
  ms: number;
}

export class DefraError extends Error {}

export async function gql(url: string, query: string, variables?: Record<string, unknown>): Promise<GqlResult> {
  const t0 = performance.now();
  const res = await fetch(`${url}/api/v0/graphql`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(variables ? { query, variables } : { query }),
  });
  const text = await res.text();
  const ms = Math.round(performance.now() - t0);
  let out: GqlResult;
  try {
    out = { ...JSON.parse(text), ms };
  } catch {
    out = { errors: [{ message: `HTTP ${res.status}: ${text.slice(0, 400)}` }], ms };
  }
  return out;
}

/** Like gql, but throws the node's first error. */
export async function gqlData(url: string, query: string, variables?: Record<string, unknown>): Promise<any> {
  const r = await gql(url, query, variables);
  if (r.errors?.length) throw new DefraError(r.errors.map((e) => e.message).join("; "));
  return r.data;
}

export async function rest(url: string, method: string, path: string, body?: unknown, raw = false): Promise<any> {
  const res = await fetch(`${url}/api/v0${path}`, {
    method,
    headers: body === undefined ? {} : { "content-type": raw ? "text/plain" : "application/json" },
    body: body === undefined ? undefined : raw ? String(body) : JSON.stringify(body),
  });
  const text = await res.text();
  if (!res.ok) throw new DefraError(`${method} ${path} answered ${res.status}: ${text.slice(0, 400)}`);
  try {
    return text ? JSON.parse(text) : null;
  } catch {
    return text;
  }
}

export const q = (s: string) => JSON.stringify(s);
