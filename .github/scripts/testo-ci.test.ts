import { expect, test } from "bun:test";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const decide = jobs["ci-scope"].steps.find((step) => step.id === "decide");
const runScope = new Function("context", "github", "core", `return (async () => {
${decide.with.script}
})();`);

async function scope(eventName: string, labels: string[] = []) {
  const outputs: Record<string, string> = {};
  await runScope(
    {
      eventName,
      sha: "commit",
      payload: {
        pull_request: { labels: labels.map((name) => ({ name })) },
        merge_group: { head_ref: "refs/heads/queue" },
      },
    },
    { rest: { git: { getCommit: async () => ({ data: { tree: { sha: "tree" } } }) } } },
    { info: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
  );
  return outputs;
}

test("a ci:full pull request runs separate plain and secondary-index lanes", async () => {
  const outputs = await scope("pull_request", ["ci:full"]);
  expect(JSON.parse(outputs.testo_matrix).include).toEqual([
    { client: "in-process", defra_client: "in-process", multipliers: "", shard: 1 },
    { client: "in-process-secondary-index", defra_client: "in-process", multipliers: "secondary-index", shard: 1 },
    { client: "rust-http", defra_client: "rust-http", multipliers: "", shard: 1 },
    { client: "go-http", defra_client: "go-http", multipliers: "", shard: 1 },
    { client: "cli", defra_client: "cli", multipliers: "", shard: 1 },
    { client: "legacy", defra_client: "legacy", multipliers: "", shard: 1 },
  ]);
  expect(outputs.full).toBe("true");
  expect(outputs.heavy).toBe("true");
});

test("a single pull request starts no testo job, though its matrix is named", async () => {
  const outputs = await scope("pull_request");
  expect(outputs.full).toBe("false");
  // The matrix keeps an entry so GitHub can expand it; the job's `if` is false.
  expect(JSON.parse(outputs.testo_matrix).include.map((row: any) => row.client)).toEqual([
    "in-process", "in-process-secondary-index",
  ]);
});

test("ci:fast on a single pull request leaves testo to the queue", async () => {
  const outputs = await scope("pull_request", ["ci:fast"]);
  expect(outputs.fast).toBe("true");
  expect(outputs.full).toBe("false");
  expect(outputs.testo).toBe("false");
  expect(JSON.parse(outputs.testo_matrix).include.map((row: any) => row.client)).toEqual([
    "in-process", "in-process-secondary-index",
  ]);
});

test("adding other clients leaves the indexed lane in-process", async () => {
  for (const outputs of [
    await scope("pull_request", ["ci:full"]),
    await scope("merge_group"),
  ]) {
    const { include } = JSON.parse(outputs.testo_matrix);
    const lane = include.filter((row) => row.multipliers);
    expect(lane).toEqual([
      { client: "in-process-secondary-index", defra_client: "in-process", multipliers: "secondary-index", shard: 1 },
    ]);
    expect(include.map((row) => row.client)).toEqual([
      "in-process", "in-process-secondary-index", "rust-http", "go-http", "cli", "legacy",
    ]);
  }
});

test("testo uses the runtime client and reports by lane", () => {
  const testo = jobs.testo;
  expect(testo.strategy.matrix).toContain("needs.ci-scope.outputs.testo_matrix");
  expect(testo.env.DEFRA_MULTIPLIERS).toContain("matrix.multipliers");
  const pick = testo.steps.find((step) => step.name === "Pick the tests");
  expect(pick.env.DEFRA_CLIENT_NAME).toBe("${{ matrix.defra_client }}");
  expect(pick.run).toContain("DEFRA_CLIENT=$DEFRA_CLIENT_NAME");
  const report = testo.steps.find((step) => step.name === "Report");
  expect(report.env.CLIENT).toBe("${{ matrix.client }}");
  expect(report.run).toContain(".github/testo/known-failures/$CLIENT.txt");
  expect(existsSync(".github/testo/known-failures/in-process-secondary-index.txt")).toBe(true);
});

test("a failure in the indexed baseline still fails the plain report", async () => {
  const dir = mkdtempSync(join(tmpdir(), "testo-ci-"));
  try {
    const junit = join(dir, "junit.xml");
    const list = join(dir, "list.json");
    const scenario = "index::sample";
    await Bun.write(junit, `<testsuites><testsuite>
      <testcase classname="integration-test::testo" name="${scenario}"><failure/></testcase>
    </testsuite></testsuites>`);
    await Bun.write(list, JSON.stringify({
      "rust-suites": {
        testo: {
          "binary-id": "integration-test::testo",
          testcases: { [scenario]: { "filter-match": { status: "matches" } } },
        },
      },
    }));
    await Bun.write(join(dir, "in-process.txt"), "");
    await Bun.write(join(dir, "in-process-secondary-index.txt"), `testo ${scenario} #3046\n`);

    const { include } = JSON.parse((await scope("pull_request", ["ci:wasm"])).testo_matrix);
    for (const { client, multipliers } of include) {
      const out = join(dir, `${client}.json`);
      const result = Bun.spawnSync([
        process.execPath, ".github/scripts/testo-report.ts", "shard", junit, list,
        client, "1/1", join(dir, `${client}.txt`), out,
      ], { env: { ...process.env, GITHUB_STEP_SUMMARY: "" } });
      const report = await Bun.file(out).json();
      expect(report.client).toBe(client);
      expect(report.unexpected).toEqual(multipliers ? [] : [`testo ${scenario}`]);
      expect(result.exitCode).toBe(multipliers ? 0 : 1);
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
