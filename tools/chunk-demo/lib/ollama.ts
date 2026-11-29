export const OLLAMA_URL = process.env.OLLAMA_URL ?? "http://localhost:11434";
export const EMBED_MODEL = process.env.CHUNK_DEMO_MODEL ?? "nomic-embed-text";

export interface EmbedStatus {
  ok: boolean;
  model: string;
  dimensions: number;
  reason: string;
}

export async function checkOllama(): Promise<EmbedStatus> {
  const fail = (reason: string): EmbedStatus => ({ ok: false, model: EMBED_MODEL, dimensions: 0, reason });
  try {
    const tags = await fetch(`${OLLAMA_URL}/api/tags`, { signal: AbortSignal.timeout(3000) });
    if (!tags.ok) return fail(`Ollama answered ${tags.status} at ${OLLAMA_URL}`);
    const { models = [] } = (await tags.json()) as { models?: { name: string }[] };
    if (!models.some((m) => m.name === EMBED_MODEL || m.name.startsWith(`${EMBED_MODEL}:`))) {
      return fail(`Ollama has no ${EMBED_MODEL}. Run: ollama pull ${EMBED_MODEL}`);
    }
    const v = await embed("probe");
    return { ok: true, model: EMBED_MODEL, dimensions: v.length, reason: "" };
  } catch (e) {
    return fail(`Ollama is not reachable at ${OLLAMA_URL} (${(e as Error).message}). Run: ollama serve`);
  }
}

/** The same endpoint and form the node uses, so a query lands in the chunks' space. */
export async function embed(text: string): Promise<number[]> {
  const res = await fetch(`${OLLAMA_URL}/api/embeddings`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ model: EMBED_MODEL, prompt: text }),
    signal: AbortSignal.timeout(30000),
  });
  if (!res.ok) throw new Error(`Ollama embeddings answered ${res.status}: ${await res.text()}`);
  const { embedding } = (await res.json()) as { embedding?: number[] };
  if (!embedding?.length) throw new Error("Ollama returned no embedding");
  const norm = Math.hypot(...embedding) || 1;
  return embedding.map((x) => x / norm);
}
