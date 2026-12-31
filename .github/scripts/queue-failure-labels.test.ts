import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/queue-failure-labels.yml").text());
const script = jobs.label.steps[0].with.script;
const runScript = new Function("context", "github", "core", `return (async () => {
${script}
})();`);

type Job = { name: string; conclusion: string; completed_at?: string };
type Event = { event: string; label?: { name: string }; actor?: { login: string }; created_at?: string };

type RunOptions = {
  event: string;
  conclusion: string;
  pull_requests?: { number: number }[];
  head_branch?: string;
  jobs?: Job[];
  events?: Event[];
  // The pull request's current labels, when they differ from the event replay.
  current?: string[];
  // The repository's open pull requests, for a fork's run that lists none.
  open?: { number: number; head: { sha: string } }[];
};

type Calls = { added: string[][]; removed: string[]; issues: number[]; lists: Record<string, unknown>[]; eventLists: number };

async function run(options: RunOptions): Promise<Calls> {
  const { event, conclusion, pull_requests = [{ number: 42 }], head_branch = "fredcarle/feat/a-change", jobs = [], events = [], open = [] } = options;
  const calls: Calls = { added: [], removed: [], issues: [], lists: [], eventLists: 0 };
  // The labels on the pull request now, as the label events leave them unless
  // the test pins them separately.
  const current = new Set<string>(options.current ?? []);
  if (options.current === undefined) {
    for (const e of events) {
      if (e.label && e.event === "labeled") current.add(e.label.name);
      if (e.label && e.event === "unlabeled") current.delete(e.label.name);
    }
  }
  await runScript(
    {
      repo: { owner: "sourcenetwork", repo: "defradb.rs" },
      payload: {
        workflow_run: {
          id: 1, run_attempt: 1, event, conclusion, pull_requests, head_branch, head_sha: "head",
          head_repository: { owner: { login: "contributor" } },
        },
      },
    },
    {
      rest: {
        actions: {
          listJobsForWorkflowRunAttempt: async (args: Record<string, unknown>) => {
            calls.lists.push({ attempt: true, ...args });
            return { data: jobs };
          },
          listJobsForWorkflowRun: async (args: Record<string, unknown>) => {
            calls.lists.push(args);
            return { data: jobs };
          },
        },
        pulls: {
          list: async ({ head }: { head: string }) => ({ data: head === `contributor:${head_branch}` ? open : [] }),
        },
        issues: {
          listLabelsOnIssue: async () => ({ data: [...current].map((name) => ({ name })) }),
          listEvents: async ({ issue_number }: { issue_number: number }) => {
            calls.issues.push(issue_number);
            calls.eventLists++;
            return { data: events };
          },
          addLabels: async ({ issue_number, labels }: { issue_number: number; labels: string[] }) => {
            calls.issues.push(issue_number);
            calls.added.push(labels);
          },
          removeLabel: async ({ issue_number, name }: { issue_number: number; name: string }) => {
            calls.issues.push(issue_number);
            calls.removed.push(name);
          },
        },
      },
      paginate: async (list: (args: unknown) => Promise<{ data: unknown }>, args: unknown) => (await list(args)).data,
    },
    { info: () => {} },
  );
  return calls;
}

// The queue ejected the pull request at ten; its next run finished at eleven.
const botLabel = (name: string, created_at = "2026-12-16T10:00:00Z"): Event => ({ event: "labeled", label: { name }, actor: { login: "github-actions[bot]" }, created_at });
const personLabel = (name: string): Event => ({ event: "labeled", label: { name }, actor: { login: "fredcarle" }, created_at: "2026-12-16T10:30:00Z" });
const passed = (name: string, completed_at = "2026-12-16T11:00:00Z"): Job => ({ name, conclusion: "success", completed_at });

test("a green pull request run removes a bot-added label whose job passed", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Integration (linux)")],
    events: [botLabel("ci:integration")],
  });
  expect(calls.removed).toEqual(["ci:integration"]);
  expect(calls.added).toEqual([]);
  expect(calls.issues.every((n) => n === 42)).toBe(true);
  // The latest execution of each job, whichever attempt ran it.
  expect(calls.lists).toEqual([expect.objectContaining({ run_id: 1, filter: "latest" })]);
});

test("a label the bot already took off is not taken off again", async () => {
  const unlabeled = { event: "unlabeled", label: { name: "ci:integration" }, actor: { login: "github-actions[bot]" }, created_at: "2026-12-16T10:30:00Z" };
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Integration (linux)")],
    events: [botLabel("ci:integration"), unlabeled],
    // The event replay still runs when the label is seen on the pull request.
    current: ["ci:integration"],
  });
  expect(calls.removed).toEqual([]);
  expect(calls.eventLists).toBe(1);
});

test("a label a person added stays", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Integration (linux)")],
    events: [botLabel("ci:integration"), personLabel("ci:integration")],
  });
  expect(calls.removed).toEqual([]);
});

test("a bot label whose job was skipped or did not run stays", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [
      { name: "Integration (linux)", conclusion: "skipped" },
      passed("Format and scripts"),
    ],
    events: [botLabel("ci:integration"), botLabel("ci:wasm")],
  });
  expect(calls.removed).toEqual([]);
});

test("a failed pull request run removes nothing", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "failure",
    jobs: [passed("Integration (linux)")],
    events: [botLabel("ci:integration")],
  });
  expect(calls.removed).toEqual([]);
  expect(calls.added).toEqual([]);
});

test("a fork's run, which lists no pull request, finds it by its head", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    pull_requests: [],
    jobs: [passed("Integration (linux)")],
    events: [botLabel("ci:integration")],
    open: [{ number: 500, head: { sha: "older" } }, { number: 501, head: { sha: "head" } }],
  });
  expect(calls.removed).toEqual(["ci:integration"]);
  expect(calls.issues.every((n) => n === 501)).toBe(true);
});

test("a run whose head no open pull request has removes nothing", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    pull_requests: [],
    jobs: [passed("Integration (linux)")],
    events: [botLabel("ci:integration")],
  });
  expect(calls.removed).toEqual([]);
  expect(calls.added).toEqual([]);
});

test("a merge queue failure still adds the labels of failed jobs", async () => {
  const calls = await run({
    event: "merge_group",
    conclusion: "failure",
    head_branch: "gh-readonly-queue/main/pr-77-abc",
    jobs: [{ name: "Integration (linux)", conclusion: "failure" }, passed("Testo (cli)")],
  });
  expect(calls.added).toEqual([["ci:integration"]]);
  expect(calls.removed).toEqual([]);
  expect(calls.issues).toEqual([77]);
});

test("a pass from before the label was put on removes nothing", async () => {
  // A review re-runs Merge gate on a run whose jobs passed before the ejection.
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Integration (linux)", "2026-12-16T09:00:00Z")],
    events: [botLabel("ci:integration")],
  });
  expect(calls.removed).toEqual([]);
});

test("only the labels whose own job passed are removed", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Integration (linux)"), { name: "WASM Build Check", conclusion: "skipped" }],
    events: [botLabel("ci:integration"), botLabel("ci:wasm")],
  });
  expect(calls.removed).toEqual(["ci:integration"]);
});

test("a green pull request run with no ci:* label on the pull request skips listing jobs and events", async () => {
  // CAR format check runs on every pull request; it must not make every green
  // run list the pull request's jobs or events.
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("CAR format check"), passed("Format and scripts"), passed("Merge gate")],
  });
  expect(calls.lists).toEqual([]);
  expect(calls.eventLists).toBe(0);
  expect(calls.removed).toEqual([]);
});

test("a pull request carrying only an unmapped label skips listing jobs and events", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Integration (linux)")],
    events: [botLabel("ci:integration")],
    // ci:full is not a label this workflow removes, so the early exit holds
    // even while the event replay would have listed the job as passed.
    current: ["ci:full"],
  });
  expect(calls.lists).toEqual([]);
  expect(calls.eventLists).toBe(0);
  expect(calls.removed).toEqual([]);
});

test("only a label currently on the pull request is removed", async () => {
  // The event replay lists both bot labels, and both jobs passed, but only
  // ci:integration is on the pull request now.
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Integration (linux)"), passed("WASM Build Check")],
    events: [botLabel("ci:integration"), botLabel("ci:wasm")],
    current: ["ci:integration"],
  });
  expect(calls.removed).toEqual(["ci:integration"]);
});

test("a CAR format queue failure adds no label, but a passed pull request run removes a bot one", async () => {
  const queue = await run({
    event: "merge_group",
    conclusion: "failure",
    head_branch: "gh-readonly-queue/main/pr-77-abc",
    jobs: [{ name: "CAR format check", conclusion: "failure" }],
  });
  expect(queue.added).toEqual([]);
  const pr = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("CAR format check")],
    events: [botLabel("ci:car-format")],
  });
  expect(pr.removed).toEqual(["ci:car-format"]);
  const person = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("CAR format check")],
    events: [personLabel("ci:car-format")],
  });
  expect(person.removed).toEqual([]);
});

test("a queue run cancelled at its first failure labels the failed job", async () => {
  const calls = await run({
    event: "merge_group",
    conclusion: "cancelled",
    head_branch: "gh-readonly-queue/main/pr-77-abc",
    jobs: [{ name: "Integration (linux)", conclusion: "failure" }, { name: "Testo (cli)", conclusion: "cancelled" }],
  });
  expect(calls.added).toEqual([["ci:integration"]]);
});

test("a unit test queue failure labels ci:unit-test, and a green pull request run removes it", async () => {
  const failed = await run({
    event: "merge_group",
    conclusion: "failure",
    head_branch: "gh-readonly-queue/main/pr-77-abc",
    jobs: [{ name: "Unit tests / linux, data", conclusion: "failure" }, passed("Unit tests / linux, core")],
  });
  expect(failed.added).toEqual([["ci:unit-test"]]);
  const green = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Unit tests / linux, core"), passed("Unit tests / linux, data")],
    events: [botLabel("ci:unit-test")],
  });
  expect(green.removed).toEqual(["ci:unit-test"]);
});

test("a queue failure in Code shape labels ci:code-shape, and a green pull request run removes it", async () => {
  const failed = await run({
    event: "merge_group",
    conclusion: "failure",
    head_branch: "gh-readonly-queue/main/pr-77-abc",
    jobs: [{ name: "Code shape / Code shape (wasm)", conclusion: "failure" }, passed("Code shape / Code shape (native)")],
  });
  expect(failed.added).toEqual([["ci:code-shape"]]);
  const green = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Code shape / Code shape (native)"), passed("Code shape / Code shape (wasm)"), passed("Code shape / Code shape (tools)")],
    events: [botLabel("ci:code-shape")],
  });
  expect(green.removed).toEqual(["ci:code-shape"]);
});

for (const lane of ["Testo (in-process)", "Testo (in-process-secondary-index)"]) {
  test(`a queue failure in ${lane} labels ci:testo-in-process`, async () => {
    const calls = await run({
      event: "merge_group",
      conclusion: "failure",
      head_branch: "gh-readonly-queue/main/pr-77-abc",
      jobs: [{ name: lane, conclusion: "failure" }],
    });
    expect(calls.added).toEqual([["ci:testo-in-process"]]);
  });
}

test("both in-process lanes failing label ci:testo-in-process once", async () => {
  const calls = await run({
    event: "merge_group",
    conclusion: "failure",
    head_branch: "gh-readonly-queue/main/pr-77-abc",
    jobs: [
      { name: "Testo (in-process)", conclusion: "failure" },
      { name: "Testo (in-process-secondary-index)", conclusion: "failure" },
    ],
  });
  expect(calls.added).toEqual([["ci:testo-in-process"]]);
});

test("a green pull request run removes a bot-added ci:testo-in-process when its in-process lanes passed", async () => {
  const calls = await run({
    event: "pull_request",
    conclusion: "success",
    jobs: [passed("Testo (in-process)"), passed("Testo (in-process-secondary-index)")],
    events: [botLabel("ci:testo-in-process")],
  });
  expect(calls.removed).toEqual(["ci:testo-in-process"]);
});

test("ci:testo-in-process stays while either in-process lane's pass predates the label", async () => {
  // The queue may have ejected the pull request for the lane whose pass is older.
  for (const [plain, indexed] of [["2026-12-16T09:00:00Z", "2026-12-16T11:00:00Z"], ["2026-12-16T11:00:00Z", "2026-12-16T09:00:00Z"]]) {
    const calls = await run({
      event: "pull_request",
      conclusion: "success",
      jobs: [passed("Testo (in-process)", plain), passed("Testo (in-process-secondary-index)", indexed)],
      events: [botLabel("ci:testo-in-process")],
    });
    expect(calls.removed).toEqual([]);
  }
});
