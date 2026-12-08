import { SHARE_FIELD } from "./defra.ts";
import { shareKeyPatch } from "./shelf-share.ts";

/** The REST seam a start works through, so what it does to a folder reads the same in a test. */
export type NodeCall = (method: string, path: string, body?: unknown, raw?: boolean) => Promise<any>;

/** A collection this demo needs, and whether a shelf's replicator carries it. */
export interface Wanted {
  name: string;
  sdl: string;
  shared: boolean;
}

/** A collection the folder holds, as the node lists it. */
type Listed = { Name?: string; Fields?: { Name?: string }[] }[];

/** What a start does to a folder: the stamps it patches in, then the SDL groups it adds, in order. */
export interface Plan {
  stamp: { name: string; patch: unknown[] }[];
  posts: string[][];
}

const listedOf = (held: unknown): Listed => (Array.isArray(held) ? (held as Listed) : []);

/**
 * What a start does to `wanted`, told by the collections `held` lists per name. A collection the folder holds is
 * stamped in place and never sent its SDL: the node keeps a stored collection only when the SDL matches it
 * exactly, so a folder from before the stamp would answer `a different definition` and the demo would not start.
 * Only what the folder lacks is added, in the groups a fresh folder gets, so relations parse as they always did.
 */
export function startPlan(wanted: Wanted[], held: Record<string, unknown>): Plan {
  const stamp: Plan["stamp"] = [];
  const missing: Wanted[] = [];
  for (const one of wanted) {
    const listed = listedOf(held[one.name]);
    if (!listed.some((c) => c?.Name === one.name)) {
      missing.push(one);
      continue;
    }
    const patch = one.shared ? shareKeyPatch(listed, one.name) : null;
    if (patch) stamp.push({ name: one.name, patch });
  }
  const book = missing.find((c) => c.name === "Book");
  const rest = missing.filter((c) => c !== book);
  const posts: string[][] = [];
  if (book) posts.push([book.sdl]);
  if (rest.length) posts.push(rest.map((c) => c.sdl));
  return { stamp, posts };
}

/**
 * Opens a data folder's collections. Every collection the folder already holds is stamped first, then the ones it
 * lacks are added with the SDL a fresh folder gets, stamp and all. Rows written before the stamp keep a null one
 * and read back unstamped.
 */
export async function openCollections(call: NodeCall, wanted: Wanted[]): Promise<string[]> {
  const held: Record<string, unknown> = {};
  for (const one of wanted) {
    // A collection the folder lacks lists as an empty array, not an error, so a GET that throws is a real one.
    held[one.name] = await call("GET", `/collections?name=${one.name}`);
  }
  const plan = startPlan(wanted, held);
  const stamped: string[] = [];
  for (const step of plan.stamp) {
    try {
      await call("PATCH", "/collections", { Patch: step.patch });
      stamped.push(step.name);
    } catch (e) {
      console.error(`could not add ${step.name}.${SHARE_FIELD}: ${(e as Error).message}`);
    }
  }
  for (const group of plan.posts) {
    try {
      await call("POST", "/collections?if-missing=true", group.join("\n\n"), true);
    } catch (e) {
      if (!/different definition/.test((e as Error).message ?? "")) throw e;
      // A collection another node added first is the one wanted; the rest still go in on their own.
      for (const sdl of group) {
        try {
          await call("POST", "/collections?if-missing=true", sdl, true);
        } catch (e) {
          if (!/different definition/.test((e as Error).message ?? "")) throw e;
        }
      }
    }
  }
  return stamped;
}
