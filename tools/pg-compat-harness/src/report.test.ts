import { expect, test } from "bun:test";
import { runCategories } from "./report";

test("a cleanup failure preserves completed checks in the summary and report", async () => {
  const lines: string[] = [];
  const { allPassed, categoryResults } = await runCategories([
    {
      name: "pagination",
      async run(results) {
        results.push({ name: "first page", passed: true });
        results.push({ name: "second page", passed: false, error: "pages overlap" });
        return async () => { throw new Error("project delete failed"); };
      },
    },
  ], (line) => lines.push(line));

  expect(allPassed).toBe(false);
  expect(lines).toContain("  + first page");
  expect(lines).toContain("  - second page: pages overlap");
  expect(lines).toContain("  - category cleanup: project delete failed");
  expect(lines.join("\n")).toContain("1/3 tests passed");
  expect(categoryResults[0].passed).toBe(false);
  expect(categoryResults[0].results).toEqual([
    { name: "first page", passed: true },
    { name: "second page", passed: false, error: "pages overlap" },
    { name: "category cleanup", passed: false, error: "project delete failed" },
  ]);
});

test("a failed seed stays a setup failure and the next category still runs", async () => {
  const lines: string[] = [];
  const { allPassed, categoryResults } = await runCategories([
    { name: "initial", async run() { throw new Error("cannot seed"); } },
    {
      name: "later",
      async run(results) {
        results.push({ name: "first projection", passed: true });
        throw new Error("cannot seed second projection");
      },
    },
  ], (line) => lines.push(line));

  expect(allPassed).toBe(false);
  expect(categoryResults.map((category) => category.results)).toEqual([
    [{ name: "category setup", passed: false, error: "cannot seed" }],
    [
      { name: "first projection", passed: true },
      { name: "category setup", passed: false, error: "cannot seed second projection" },
    ],
  ]);
  expect(lines.join("\n")).toContain("1/3 tests passed across 2 categories");
});
