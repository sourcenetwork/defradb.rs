import { expect, test } from "bun:test";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { evaluate } from "./gate-expr.ts";

type Step = { if?: string; uses?: string; run?: string; with?: Record<string, string> };
type Job = { steps?: Step[]; uses?: string; with?: Record<string, string>; strategy?: { matrix: { include: { group: string }[] } } };

const action = Bun.YAML.parse(await Bun.file(".github/actions/compiler-cache/action.yml").text());
const flagStep: Step = action.runs.steps.find((s: Step) => s.if === "inputs.next-solver == 'true'");
const kacheStep: Step = action.runs.steps.find((s: Step) => s.uses?.startsWith("kunobi-ninja/kache-action"));
const jobs = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text()).jobs as Record<string, Job>;
const unit = Bun.YAML.parse(await Bun.file(".github/workflows/unit-tests.yml").text()).jobs as Record<string, Job>;

// Runs the flag step as the runner would, on a host that reports `arch`, and
// returns what it wrote to GITHUB_ENV.
function run(arch: string, env: Record<string, string> = {}): { exitCode: number; written: string[] } {
  const dir = mkdtempSync(join(tmpdir(), "next-solver-"));
  mkdirSync(join(dir, "bin"));
  writeFileSync(join(dir, "bin", "uname"), `#!/bin/sh\necho ${arch}\n`);
  chmodSync(join(dir, "bin", "uname"), 0o755);
  const githubEnv = join(dir, "github_env");
  writeFileSync(githubEnv, "");
  const result = Bun.spawnSync(["bash", "-c", flagStep.run!], {
    env: { PATH: `${join(dir, "bin")}:${process.env.PATH}`, GITHUB_ENV: githubEnv, ...env },
  });
  return { exitCode: result.exitCode, written: readFileSync(githubEnv, "utf8").split("\n").filter(Boolean) };
}

// The value of an input that may hold several `${{ }}` expressions.
const render = (template: string, context: Parameters<typeof evaluate>[1]) =>
  template.replace(/\$\{\{[\s\S]*?\}\}/g, (expression) => String(evaluate(expression, context) ?? ""));
const scope = (nextSolver: string) => ({ "ci-scope": { outputs: { next_solver: nextSolver } } });
const cacheStep = (job: Job) => job.steps!.find((s) => s.uses === "./.github/actions/compiler-cache")!;

test("next-solver puts the flag on the host target's rustflags, never on RUSTFLAGS", () => {
  const x86 = run("x86_64");
  expect(x86.exitCode).toBe(0);
  expect(x86.written).toEqual(["RUSTC_BOOTSTRAP=1", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=-Znext-solver=globally"]);
  const arm = run("aarch64");
  expect(arm.written).toEqual(["RUSTC_BOOTSTRAP=1", "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS=-Znext-solver=globally"]);
  expect(run("riscv64").exitCode).toBe(1);
});

test("next-solver keeps the flags a job already set for the host target", () => {
  const { written } = run("x86_64", { CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS: "-Z threads=8" });
  expect(written).toContain("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=-Z threads=8 -Znext-solver=globally");
});

test("next-solver fails rather than be silently overridden by RUSTFLAGS", () => {
  for (const variable of ["RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"]) {
    // An empty value overrides the target's flags too.
    for (const value of ["-C target-cpu=native", ""]) {
      const result = run("x86_64", { [variable]: value });
      expect([variable, value, result.exitCode, result.written]).toEqual([variable, value, 1, []]);
    }
  }
});

test("kache's manifest key differs between the solvers", () => {
  const template = kacheStep.with!["manifest-key"];
  expect(render(template, { inputs: { key: "lint-0", "next-solver": "false" } })).toBe("lint-0");
  expect(render(template, { inputs: { key: "lint-0", "next-solver": "true" } })).toBe("lint-0-next-solver");
});

test("Feature checks (release) keeps the default solver", () => {
  const job = jobs["feature-checks"];
  const expression = cacheStep(job).with!["next-solver"];
  const groups = job.strategy!.matrix.include.map((m) => m.group);
  expect(groups).toContain("release");
  for (const group of groups) {
    const decide = (nextSolver: string) => render(expression, { matrix: { group }, needs: scope(nextSolver) });
    expect([group, decide("true")]).toEqual([group, group === "release" ? "false" : "true"]);
    expect([group, decide("false")]).toEqual([group, "false"]);
  }
});

test("the wasm32 jobs keep the default solver", () => {
  expect(action.inputs["next-solver"].default).toBe("false");
  for (const name of ["wasm-check", "go-convert"]) {
    expect([name, cacheStep(jobs[name]).with!["next-solver"]]).toEqual([name, undefined]);
  }
});

test("ci-scope publishes its decision, and Feature checks has one rust-cache saver per solver", () => {
  const scopeJob = jobs["ci-scope"] as Job & { outputs: Record<string, string> };
  expect(scopeJob.outputs.next_solver).toBe("${{ steps.decide.outputs.next_solver }}");
  const job = jobs["feature-checks"];
  const rustCache = job.steps!.find((s) => s.uses?.startsWith("Swatinem/rust-cache"))!;
  // The solver of each group that saves. The groups share one shared-key, so only
  // the solver keeps two savers from writing the same cache entry.
  const savers = (nextSolver: string) =>
    job
      .strategy!.matrix.include.map((m) => ({ matrix: { group: m.group }, needs: scope(nextSolver) }))
      .filter((context) => render(rustCache.with!["save-if"], { ...context, env: { SAVE_CACHE: "true" } }) === "true")
      .map((context) => render(cacheStep(job).with!["next-solver"], context))
      .sort();
  expect(savers("true")).toEqual(["false", "true"]);
  expect(savers("false")).toEqual(["false"]);
});

test("every other job that sets up the compiler cache takes the scope's decision", () => {
  const exempt = ["feature-checks", "wasm-check", "go-convert"];
  const callers = Object.entries(jobs).filter(([, job]) => job.steps?.some((s) => s.uses === "./.github/actions/compiler-cache"));
  expect(callers.length).toBeGreaterThan(5);
  for (const [name, job] of callers) {
    if (exempt.includes(name)) continue;
    expect([name, cacheStep(job).with!["next-solver"]]).toEqual([name, "${{ needs.ci-scope.outputs.next_solver }}"]);
  }
  expect(jobs["unit-tests"].with!["next-solver"]).toBe("${{ needs.ci-scope.outputs.next_solver }}");
  // Every job there that compiles, the nextest archive's included: one without the
  // input would build with the default solver whatever the scope decided.
  const unitCallers = Object.entries(unit).filter(([, job]) => job.steps?.some((s) => s.uses === "./.github/actions/compiler-cache"));
  expect(unitCallers.length).toBeGreaterThan(1);
  for (const [name, job] of unitCallers) {
    expect([name, cacheStep(job).with!["next-solver"]]).toEqual([name, "${{ inputs.next-solver }}"]);
  }
});

// rust-cache puts every CARGO* and RUST* variable into its keys, but only those
// set when it runs: restored after the compiler cache, a next-solver job never
// loads the target directory a default-solver job saved, and the reverse.
test("rust-cache restores after the compiler cache has set the flag", () => {
  const all = { ...jobs, ...Object.fromEntries(Object.entries(unit).map(([name, job]) => [`unit-tests.yml:${name}`, job])) };
  let checked = 0;
  for (const [name, job] of Object.entries(all)) {
    const uses = (job.steps ?? []).map((s) => s.uses ?? "");
    const cache = uses.indexOf("./.github/actions/compiler-cache");
    const rust = uses.findIndex((u) => u.startsWith("Swatinem/rust-cache"));
    if (cache < 0 || rust < 0) continue;
    checked++;
    expect([name, cache < rust]).toEqual([name, true]);
  }
  expect(checked).toBeGreaterThan(5);
});
