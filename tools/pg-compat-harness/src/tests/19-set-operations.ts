// 19-set-operations: UNION, INTERSECT and EXCEPT, with and without ALL.

import { db } from "../db";
import { eq, inArray } from "drizzle-orm";
import { union, unionAll, intersect, intersectAll, except, exceptAll } from "drizzle-orm/pg-core";
import { ProjectTable } from "../schema";
import { makeProject } from "../fixtures";
import type { TestResult } from "../run";

export async function run(): Promise<TestResult[]> {
  const results: TestResult[] = [];

  // Seed: projects for set operations
  const projects = [
    makeProject({ name: "Set proj A" }),
    makeProject({ name: "Set proj B" }),
    makeProject({ name: "Set proj C" }),
  ];
  await db.insert(ProjectTable).values(projects);

  // UNION (deduped) — combine two SELECT queries
  results.push(
    await test("UNION deduped", async () => {
      const q1 = db
        .select({ id: ProjectTable.id, name: ProjectTable.name })
        .from(ProjectTable)
        .where(eq(ProjectTable.id, projects[0].id));
      const q2 = db
        .select({ id: ProjectTable.id, name: ProjectTable.name })
        .from(ProjectTable)
        .where(eq(ProjectTable.id, projects[1].id));
      const rows = await union(q1, q2);
      if (rows.length !== 2) throw new Error(`Expected 2 rows, got ${rows.length}`);
    })
  );

  // UNION ALL (with duplicates)
  results.push(
    await test("UNION ALL with duplicates", async () => {
      const q1 = db
        .select({ id: ProjectTable.id, name: ProjectTable.name })
        .from(ProjectTable)
        .where(eq(ProjectTable.id, projects[0].id));
      const q2 = db
        .select({ id: ProjectTable.id, name: ProjectTable.name })
        .from(ProjectTable)
        .where(eq(ProjectTable.id, projects[0].id));
      const rows = await unionAll(q1, q2);
      // Same project selected twice → 2 rows
      if (rows.length !== 2) throw new Error(`Expected 2 rows, got ${rows.length}`);
    })
  );

  // INTERSECT — use ID-based filters for deterministic results
  results.push(
    await test("INTERSECT", async () => {
      const projectIds = projects.map((p) => p.id);
      const q1 = db
        .select({ id: ProjectTable.id, name: ProjectTable.name })
        .from(ProjectTable)
        .where(inArray(ProjectTable.id, projectIds));
      const q2 = db
        .select({ id: ProjectTable.id, name: ProjectTable.name })
        .from(ProjectTable)
        .where(eq(ProjectTable.id, projects[0].id));
      const rows = await intersect(q1, q2);
      // Only project A is in both
      if (rows.length !== 1) throw new Error(`Expected 1 row, got ${rows.length}`);
    })
  );

  // EXCEPT
  results.push(
    await test("EXCEPT", async () => {
      const projectIds = projects.map((p) => p.id);
      const q1 = db
        .select({ id: ProjectTable.id, name: ProjectTable.name })
        .from(ProjectTable)
        .where(inArray(ProjectTable.id, projectIds));
      const q2 = db
        .select({ id: ProjectTable.id, name: ProjectTable.name })
        .from(ProjectTable)
        .where(eq(ProjectTable.id, projects[0].id));
      const rows = await except(q1, q2);
      // All our projects except A → B and C
      if (rows.length !== 2) throw new Error(`Expected 2 rows, got ${rows.length}`);
    })
  );

  // IDs choose disjoint inputs, but the set operators see only names.
  // Projecting IDs too would make every row distinct and hide ALL bugs.
  // A occurs more often on the left, C on the right. B and D occur on one side only.
  const left = ["A", "A", "A", "B", "B", "C"].map((name) => makeProject({ name }));
  const right = ["A", "A", "C", "C", "D", "D"].map((name) => makeProject({ name }));
  await db.insert(ProjectTable).values([...left, ...right]);
  const names = (projects: typeof left) => db
    .select({ name: ProjectTable.name })
    .from(ProjectTable)
    .where(inArray(ProjectTable.id, projects.map((project) => project.id)));

  for (const [name, operation, expected] of [
    ["UNION projected duplicates", union, ["A", "B", "C", "D"]],
    ["UNION ALL projected duplicates", unionAll, ["A", "A", "A", "A", "A", "B", "B", "C", "C", "C", "D", "D"]],
    ["INTERSECT projected duplicates", intersect, ["A", "C"]],
    ["INTERSECT ALL projected duplicates", intersectAll, ["A", "A", "C"]],
    ["EXCEPT projected duplicates", except, ["B"]],
    ["EXCEPT ALL projected duplicates", exceptAll, ["A", "B", "B"]],
  ] as const) {
    results.push(
      await test(name, async () => {
        const rows = await operation(names(left), names(right));
        const actual = rows.map((row) => row.name).sort();
        if (actual.length !== expected.length || actual.some((value, i) => value !== expected[i])) {
          throw new Error(`Expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
        }
      })
    );
  }

  return results;
}

async function test(
  name: string,
  fn: () => Promise<void>
): Promise<TestResult> {
  try {
    await fn();
    return { name, passed: true };
  } catch (error) {
    // Drizzle wraps the server's diagnostic (including unsupported ALL) in
    // a generic query error. Report the refusal as a failed comparison.
    const cause = error instanceof Error && error.cause instanceof Error ? error.cause : error;
    return { name, passed: false, error: cause instanceof Error ? cause.message : String(cause) };
  }
}
