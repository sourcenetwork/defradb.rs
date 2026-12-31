import { expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const action = Bun.YAML.parse(await Bun.file(".github/actions/compiler-cache/action.yml").text());
const step = action.runs.steps.find((s: { if?: string }) => s.if === "inputs.rustc-threads == 'true'");

// Runs the step as the runner would, on an x86_64 host, and returns what it
// wrote to GITHUB_ENV.
function run(env: Record<string, string>): { exitCode: number; written: string } {
  const dir = mkdtempSync(join(tmpdir(), "rustc-threads-"));
  mkdirSync(join(dir, "bin"));
  writeFileSync(join(dir, "bin", "uname"), "#!/bin/sh\necho x86_64\n");
  chmodSync(join(dir, "bin", "uname"), 0o755);
  const githubEnv = join(dir, "github_env");
  writeFileSync(githubEnv, "");
  const result = Bun.spawnSync(["bash", "-c", step.run], {
    env: { PATH: `${join(dir, "bin")}:${process.env.PATH}`, GITHUB_ENV: githubEnv, ...env },
  });
  return { exitCode: result.exitCode, written: readFileSync(githubEnv, "utf8") };
}

test("rustc-threads puts -Z threads=8 on the host target's rustflags, never on RUSTFLAGS", () => {
  const { exitCode, written } = run({});
  expect(exitCode).toBe(0);
  expect(written.split("\n").filter(Boolean)).toEqual([
    "RUSTC_BOOTSTRAP=1",
    "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=-Z threads=8",
  ]);
});

test("rustc-threads keeps the flags a job already set for the host target", () => {
  const { written } = run({ CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: "-C target-cpu=native" });
  expect(written).toContain("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=-C target-cpu=native -Z threads=8\n");
});

type Step = { uses?: string; if?: string; with?: Record<string, string> };
const unitTests = Bun.YAML.parse(await Bun.file(".github/workflows/unit-tests.yml").text());
const unitJobs = Object.entries(unitTests.jobs as Record<string, { steps: Step[] }>);

test("every unit-test job that sets up the compiler cache passes rustc-threads to it", () => {
  const passed = unitJobs.flatMap(([job, { steps }]) =>
    steps
      .filter((s) => s.uses === "./.github/actions/compiler-cache")
      .map((s) => [job, s.with?.["rustc-threads"]]),
  );
  expect(passed.length).toBeGreaterThan(0);
  expect(passed).toEqual(passed.map(([job]) => [job, "${{ inputs.rustc-threads }}"]));
});

test("every unit-test job ends by printing its peak memory under its own name", () => {
  const names = unitJobs.map(([job, { steps }]) => {
    const last = steps[steps.length - 1];
    expect([job, last.uses]).toEqual([job, "./.github/actions/peak-memory"]);
    const terms = String(last.if)
      .replace(/^\$\{\{(.*)\}\}$/, "$1")
      .split("&&")
      .map((term) => term.trim());
    expect([job, terms]).toEqual([job, expect.arrayContaining(["always()", "inputs.peak-mem == 'true'"])]);
    return last.with?.name;
  });
  expect(new Set(names).size).toBe(unitJobs.length);
});
