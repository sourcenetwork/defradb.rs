import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/native-consumer.yml").text());
const decide = jobs.scope.steps.find((step: { id?: string }) => step.id === "decide");
const runScope = new Function("context", "github", "core", `return (async () => {
${decide.with.script}
})();`);

type Options = { labels?: string[]; headRef?: string; action?: string; label?: string };

async function scope(files: string[], options: Options = {}): Promise<string> {
  const { labels = [], headRef = "fredcarle/feat/a-change", action = "opened", label = "" } = options;
  const outputs: Record<string, string> = {};
  await runScope(
    {
      eventName: "pull_request",
      payload: {
        action,
        label: label ? { name: label } : undefined,
        pull_request: { number: 1, labels: labels.map((name) => ({ name })), head: { ref: headRef } },
      },
    },
    {
      rest: {
        pulls: {
          listFiles: async () => ({ data: files.map((filename) => ({ filename, previous_filename: null })) }),
        },
      },
      paginate: async (list: (...args: unknown[]) => Promise<{ data: unknown }>, ...args: unknown[]) => (await list(...args)).data,
    },
    { info: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
  );
  return outputs.run;
}

test("a single pull request that changes the Vera provider is still qualified", async () => {
  // ci.yml builds no verad and its queue runs only create_gate and the provider's
  // unit tests, so these cases run nowhere else.
  for (const file of [
    "crates/engine/vera/src/vera_rs/provider.rs",
    "tools/integration-test/tests/vera/node_builder.rs",
    "crates/engine/vera-embedded/Cargo.toml",
    ".github/scripts/native-consumer.py",
  ]) {
    expect(await scope([file])).toBe("true");
  }
});

test("a single pull request that changes neither the provider nor what this builds skips it", async () => {
  for (const file of ["crates/db/src/lib.rs", "docs/README.md", "crates/engine/acp/src/lib.rs"]) {
    expect(await scope([file])).toBe("false");
  }
});

test("a ci: label still qualifies whatever the change", async () => {
  expect(await scope(["crates/db/src/lib.rs"], { labels: ["ci:full"] })).toBe("true");
});

test("an unrelated label qualifies nothing, not even the provider", async () => {
  const label = { action: "labeled", label: "human review" };
  expect(await scope(["crates/engine/vera/src/lib.rs"], label)).toBe("false");
});
