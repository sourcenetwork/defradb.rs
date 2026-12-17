import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/perf-pr.yml").text());
const decide = jobs.scope.steps.find((step: { id?: string }) => step.id === "decide");
const runScope = new Function("context", "github", "core", `return (async () => {
${decide.with.script}
})();`);

// The scope's `run` for a pull request with these labels that changes a crate.
async function scope({ labels = [] as string[], action = "synchronize", label = "" } = {}) {
  const outputs: Record<string, string> = {};
  await runScope(
    {
      repo: { owner: "o", repo: "r" },
      payload: {
        action,
        label: label ? { name: label } : undefined,
        pull_request: {
          number: 1,
          labels: labels.map((name) => ({ name })),
          head: { ref: "fredcarle/feat/a-change", sha: "head" },
          base: { sha: "base", repo: { default_branch: "main" } },
          user: { login: "fredcarle" },
        },
      },
    },
    {
      rest: {
        repos: {
          compareCommitsWithBasehead: async () => ({
            data: { merge_base_commit: { sha: "base" }, files: [{ filename: "crates/database/db/src/lib.rs" }] },
          }),
        },
      },
    },
    { info: () => {}, warning: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
  );
  return outputs.run;
}

test("ci:full measures a pull request", async () => {
  expect(await scope({ labels: ["ci:full"] })).toBe("true");
  expect(await scope({ labels: ["ci:full"], action: "labeled", label: "ci:full" })).toBe("true");
});

test("a ci:<job> label measures nothing, on a push or on its own label event", async () => {
  for (const label of ["ci:lean", "ci:wasm", "ci:testo-go-http"]) {
    expect(await scope({ labels: [label] })).toBe("false");
    expect(await scope({ labels: [label, "ci:full"], action: "labeled", label })).toBe("false");
  }
});
