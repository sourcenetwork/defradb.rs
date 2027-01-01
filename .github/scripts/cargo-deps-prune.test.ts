import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/cargo-deps-prune.yml").text());
const step = jobs.prune.steps.find((s: { uses?: string }) => (s.uses ?? "").startsWith("actions/github-script"));
const runScript = new Function("context", "github", "core", `return (async () => {
${step.with.script}
})();`);

type Cache = { id: number; ref: string; key: string; created_at: string };
type Page = { total_count: number; actions_caches: Cache[] };
type Normalized = Cache[] & { total_count: number };
type Route = {
  endpoint: (params: unknown) => { method: string; url: string; headers: Record<string, string>; params: unknown };
  pages: Cache[][];
};
type GitHub = {
  rest: { actions: { getActionsCacheList: Route; deleteActionsCacheById: (args: { cache_id: number }) => Promise<void> } };
  paginate: (route: Route, params: unknown, mapFn?: (response: { data: Normalized }) => unknown) => Promise<unknown[]>;
};

// Mirrors @octokit/plugin-paginate-rest: normalizePaginatedListResponse turns
// { total_count, actions_caches } into an array (with total_count attached),
// and paginate collects response.data page by page.
function normalize(page: Page): Normalized {
  const normalized = page.actions_caches as Normalized;
  normalized.total_count = page.total_count;
  return normalized;
}

function make(entries: Cache[]): { github: GitHub; deleted: number[] } {
  const pages = [entries.slice(0, 2), entries.slice(2)];
  const deleted: number[] = [];
  const github: GitHub = {
    rest: {
      actions: {
        getActionsCacheList: {
          endpoint: (params) => ({ method: "GET", url: "https://api.github.com/x", headers: {}, params }),
          pages,
        },
        deleteActionsCacheById: async ({ cache_id }) => {
          if (cache_id === 404) throw { status: 404 };
          deleted.push(cache_id);
        },
      },
    },
    paginate: async (route, _params, mapFn) => {
      const results: unknown[] = [];
      for (const pageData of route.pages) {
        const response = { data: normalize({ total_count: entries.length, actions_caches: pageData }) };
        results.push(...(mapFn ? [mapFn(response)] : response.data));
      }
      return results;
    },
  };
  return { github, deleted };
}

const main = "refs/heads/main";
const pull = "refs/pull/42/merge";
const hash = (c: string) => c.repeat(64);
const key = (os: string, group: string, h: string) => `cargo-deps-v3-${os}-${group}-${hash(h)}`;
const cache = (id: number, ref: string, k: string, created_at: string): Cache => ({ id, ref, key: k, created_at });

test("prunes older main entries per OS/group, other refs and superseded versions, keeps main newest", async () => {
  const entries = [
    cache(1, main, key("Linux", "default", "a"), "2026-01-01T00:00:00Z"),
    cache(2, main, key("Linux", "default", "b"), "2026-02-01T00:00:00Z"),
    cache(3, main, key("Linux", "default", "c"), "2026-03-01T00:00:00Z"),
    cache(4, main, key("macOS", "default", "a"), "2026-01-01T00:00:00Z"),
    cache(5, main, key("Linux", "extra", "a"), "2026-01-01T00:00:00Z"),
    cache(6, pull, key("Linux", "default", "d"), "2026-04-01T00:00:00Z"),
    cache(7, main, "cargo-deps-v2-Linux-old", "2025-01-01T00:00:00Z"),
    cache(8, main, "rust-cache-other", "2020-01-01T00:00:00Z"),
  ];
  const { github, deleted } = make(entries);
  const infos: string[] = [];
  await runScript({ repo: { owner: "o", repo: "r" } }, github, { info: (m: string) => infos.push(m) });
  // 6 is newer than every main entry but saved on another ref, so 3 stays.
  expect(deleted.sort((a, b) => a - b)).toEqual([1, 2, 6, 7]);
  expect(infos).toEqual(["Pruned 4 of 8 cargo-deps cache entries"]);
});

test("a stream with no main entry keeps none, whatever ref saved it", async () => {
  const entries = [
    cache(1, pull, key("Linux", "default", "a"), "2026-01-01T00:00:00Z"),
    cache(2, "refs/heads/gh-readonly-queue/main/pr-7-abc", key("Linux", "default", "b"), "2026-02-01T00:00:00Z"),
  ];
  const { github, deleted } = make(entries);
  const infos: string[] = [];
  await runScript({ repo: { owner: "o", repo: "r" } }, github, { info: (m: string) => infos.push(m) });
  expect(deleted.sort((a, b) => a - b)).toEqual([1, 2]);
  expect(infos).toEqual(["Pruned 2 of 2 cargo-deps cache entries"]);
});

test("404 delete is ignored", async () => {
  const entries = [
    cache(404, main, key("Linux", "default", "a"), "2026-01-01T00:00:00Z"),
    cache(2, main, key("Linux", "default", "b"), "2026-02-01T00:00:00Z"),
  ];
  const { github } = make(entries);
  const infos: string[] = [];
  await runScript({ repo: { owner: "o", repo: "r" } }, github, { info: (m: string) => infos.push(m) });
  expect(infos).toEqual(["Pruned 0 of 2 cargo-deps cache entries"]);
});

test("keeps newest even if it comes first", async () => {
  const entries = [
    cache(10, main, key("Linux", "default", "a"), "2026-03-01T00:00:00Z"),
    cache(11, main, key("Linux", "default", "b"), "2026-02-01T00:00:00Z"),
  ];
  const { github, deleted } = make(entries);
  await runScript({ repo: { owner: "o", repo: "r" } }, github, { info: () => {} });
  expect(deleted).toEqual([11]);
});
