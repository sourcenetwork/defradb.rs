import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const decide = jobs["ci-scope"].steps.find((step) => step.id === "decide");
const gate = jobs["merge-gate"];
const check = gate.steps.find((step) => step.name === "Check every queue job");
const runScope = new Function("context", "github", "core", `return (async () => {
${decide.with.script}
})();`);

const heavyStamp = { title: "Heavy suite passed", message: "tree tested" };
const codeShapeStamp = { title: "Code shape passed", message: "tree tested" };

async function scope(
  eventName: "pull_request" | "merge_group",
  notes: { title: string; message: string }[] = [],
  { conclusion = "success", full = false, jobs = [] as Record<string, string>[] } = {},
) {
  const outputs: Record<string, string> = {};
  await runScope(
    {
      eventName,
      sha: "commit",
      payload: {
        pull_request: { labels: full ? [{ name: "ci:full" }] : [] },
        merge_group: { head_ref: "refs/heads/gh-readonly-queue/main/pr-1-abc" },
      },
    },
    {
      rest: {
        git: { getCommit: async () => ({ data: { tree: { sha: "tested" } } }) },
        pulls: { get: async () => ({ data: { head: { sha: "head" } } }) },
        actions: {
          listWorkflowRuns: async () => ({ data: { workflow_runs: [{ id: 2 }] } }),
          // The CI scope jobs ran in an earlier attempt, so only filter 'all' lists them.
          listJobsForWorkflowRun: async ({ filter }: { filter: string }) =>
            [{ name: "Merge gate", id: 3, conclusion }, ...(filter === "all" ? jobs : [])],
        },
        checks: { listAnnotations: async () => notes },
      },
      paginate: (list: (params: unknown) => unknown, params: unknown) => list(params),
    },
    { info: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
  );
  return outputs;
}

function runGate(outputs: Record<string, string>, codeShapeResult: string) {
  const reused = outputs.reused === "true";
  const results = Object.fromEntries(Object.entries(check.env)
    .filter(([, expression]) => typeof expression === "string" && expression.endsWith(".result }}"))
    .map(([name]) => [name, reused ? "skipped" : "success"]));
  const selected = Object.fromEntries(Object.entries(JSON.parse(outputs.run))
    .map(([name, value]) => [`RUN_${name.toUpperCase()}`, String(value)]));
  return Bun.spawnSync(["bash", "-c", check.run], {
    env: {
      ...process.env,
      ...results,
      ...selected,
      CI_SCOPE: "success",
      C_API: "success",
      CODE_SHAPE: codeShapeResult,
      RUN_CODE_SHAPE: String(outputs.code_shape_reused !== "true"),
      FAST: String(!reused),
      FULL: outputs.full,
      HEAVY: outputs.heavy,
      TREE: outputs.tree,
      RUN_TESTO: outputs.full,
      CHANGES_REQUESTED: "",
      COMMIT_PROBLEMS: "",
    },
  });
}

test("the default PR and an unstamped queue entry require code shape to pass", async () => {
  for (const outputs of [await scope("pull_request"), await scope("merge_group")]) {
    expect(outputs.code_shape_reused).toBe("false");
    expect(runGate(outputs, "success").exitCode).toBe(0);
    for (const result of ["failure", "cancelled", "skipped"]) {
      const run = runGate(outputs, result);
      expect(run.exitCode).toBe(1);
      expect(run.stdout.toString()).toContain(`::error::Code shape was ${result}`);
      expect(run.stdout.toString()).not.toContain("passed::tree");
    }
  }
});

test("a heavy-only or differently stamped tree still requires code shape", async () => {
  for (const notes of [[heavyStamp], [heavyStamp, { ...codeShapeStamp, message: "tree different" }]]) {
    const outputs = await scope("merge_group", notes);
    expect(outputs.reused).toBe("true");
    expect(outputs.code_shape_reused).toBe("false");
    expect(runGate(outputs, "skipped").exitCode).toBe(1);
    expect(runGate(outputs, "success").exitCode).toBe(0);
  }
});

test("only a successful gate stamped for the exact tree permits a skip", async () => {
  const notes = [heavyStamp, codeShapeStamp];
  const failed = await scope("merge_group", notes, { conclusion: "failure" });
  expect(failed.code_shape_reused).toBe("false");
  const reused = await scope("merge_group", notes);
  expect(reused.code_shape_reused).toBe("true");
  const run = runGate(reused, "skipped");
  expect(run.exitCode).toBe(0);
  expect(run.stdout.toString()).not.toContain("passed::tree");
  expect(runGate(reused, "cancelled").exitCode).toBe(1);
  expect(runGate(reused, "failure").exitCode).toBe(1);
});

test("a successful full PR gate stamps the tree it checked for code shape", async () => {
  const outputs = await scope("pull_request", [], { full: true });
  const run = runGate(outputs, "success");
  expect(run.exitCode).toBe(0);
  expect(run.stdout.toString()).toContain("::notice title=Heavy suite passed::tree tested");
  expect(run.stdout.toString()).toContain("::notice title=Code shape passed::tree tested");
});

test("a queue entry shares its pull request's kache from the first CI scope that ran on its head", async () => {
  const jobs = [
    { name: "Approve run", conclusion: "success", started_at: "2026-12-14T20:00:00Z" },
    { name: "CI scope", conclusion: "cancelled", started_at: "2026-12-14T20:30:00Z" },
    { name: "CI scope", conclusion: "success", started_at: "2026-12-14T22:00:00Z" },
    { name: "CI scope", conclusion: "success", started_at: "2026-12-14T21:40:00Z" },
  ];
  const outputs = await scope("merge_group", [], { jobs });
  expect(JSON.parse(outputs.kache_pr)).toEqual({ number: 1, since: "2026-12-14T21:40:00Z" });
  expect((await scope("merge_group")).kache_pr).toBeUndefined();
  expect((await scope("pull_request", [], { jobs })).kache_pr).toBeUndefined();
});
