import { expect, test } from "bun:test";
import { readFileSync } from "node:fs";

const script = readFileSync(new URL("./code-shape.sh", import.meta.url), "utf8");
const workflow = readFileSync(new URL("../workflows/lint.yml", import.meta.url), "utf8");

test("every native pass runs in the native loop and as a CI shard", () => {
  const body = script.match(/^native_pass\(\) \{\n([\s\S]*?)^\}/m)?.[1] ?? "";
  const arms = [...body.matchAll(/^ {8}([a-z][a-z0-9-]*)\)/gm)].map((m) => m[1]);
  const loop = script.match(/for pass in ([a-z0-9 -]+); do/)?.[1].trim().split(/\s+/);
  const shards = [...workflow.matchAll(/^ {10}- native-([a-z0-9-]+)$/gm)].map((m) => m[1]);
  expect(arms.length).toBeGreaterThan(0);
  expect(loop).toEqual(arms);
  expect(shards).toEqual(arms);
});
