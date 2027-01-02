import { expect, test } from "bun:test";
import { runs } from "./gate-expr.ts";

// Pull requests chained by their base branches, without a registered stack: CI's
// path-derived jobs run at the top. Each case drives path-labels, CI's approval
// gate, ci-scope and native-consumer's scope against one set of pull requests.

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const nativeJobs = Bun.YAML.parse(await Bun.file(".github/workflows/native-consumer.yml").text()).jobs;

const script = (job: { steps: { id?: string; with?: { script: string } }[] }) =>
  new Function("context", "github", "core", `return (async () => {
${job.steps.find((step) => step.id === "decide")!.with!.script}
})();`);
const runLabels = script(jobs["path-labels"]);
const runScope = script(jobs["ci-scope"]);
const runNative = script(nativeJobs.scope);

const repository = "o/r";
const goHttp = ".github/testo/known-failures/go-http.txt";
const cli = ".github/testo/known-failures/cli.txt";
const provider = "crates/engine/vera/src/lib.rs";

type File = string | { filename: string; patch: string };

type Pull = {
  number: number;
  head: string;
  base: string;
  files: File[];
  // Files its own diff changes that its diff against main no longer does.
  reverts?: string[];
  // The head commit; `stale` is a head yet to take in the branch under it.
  sha?: string;
  stale?: boolean;
  labels?: string[];
  state?: "open" | "closed" | "merged";
  draft?: boolean;
  fork?: boolean;
  stack?: { number: number; position: number; size: number };
};

// Bottom first: #1 on main, #2 on #1's branch, #3 on #2's.
const chain = (top: Partial<Pull> = {}): Pull[] => [
  { number: 1, head: "feat/a", base: "main", files: [goHttp] },
  { number: 2, head: "feat/b", base: "feat/a", files: [cli] },
  { number: 3, head: "feat/c", base: "feat/b", files: ["docs/README.md"], ...top },
];

const sha = (pull: Pull) => pull.sha ?? `sha-${pull.number}`;

// The pull request whose commits a head holds from under it.
const under = (pulls: Pull[], pull: Pull) =>
  pull.base === "main" || pull.stale ? undefined : pulls.find((other) => !other.fork && other.head === pull.base);

function diffFromMain(pulls: Pull[], pull: Pull): File[] {
  const below = under(pulls, pull);
  return [...(below ? diffFromMain(pulls, below) : []), ...pull.files]
    .filter((file) => typeof file !== "string" || !pull.reverts?.includes(file));
}

function holds(pulls: Pull[], head: string, commit: string): boolean {
  const pull = pulls.find((other) => sha(other) === head);
  const below = pull && under(pulls, pull);
  return !!below && (sha(below) === commit || holds(pulls, sha(below), commit));
}

const listed = (files: File[]) =>
  files.map((file) => ({ previous_filename: null, ...(typeof file === "string" ? { filename: file, patch: "" } : file) }));

// Answers the lookup as GitHub would: each alias filtered by its own arguments,
// holding only the fields the query selects.
function lookup(query: string, variables: Record<string, string>, pulls: Pull[]) {
  const repository: Record<string, { nodes: object[] }> = {};
  for (const [, alias, args, fields] of query.matchAll(/(\w+): pullRequests\(([^)]*)\) \{ nodes \{ ([\w ]+) \} \}/g)) {
    const given: Record<string, string> = Object.fromEntries(args.split(",").map((arg) => arg.split(":").map((part) => part.trim())));
    const matches = pulls.filter((pull) =>
      (given.states === undefined || (pull.state ?? "open") === given.states.toLowerCase()) &&
      (given.baseRefName === undefined || pull.base === variables[given.baseRefName.slice(1)]) &&
      (given.headRefName === undefined || pull.head === variables[given.headRefName.slice(1)]));
    repository[alias] = {
      nodes: matches.slice(0, Number(given.first)).map((pull) => {
        const node: Record<string, unknown> = { number: pull.number, isDraft: pull.draft === true, isCrossRepository: pull.fork === true, headRefName: pull.head, headRefOid: sha(pull) };
        return Object.fromEntries(fields.split(" ").map((field) => [field, node[field]]));
      }),
    };
  }
  return { repository };
}

type Errors = { lookup?: Error; ancestry?: Error };

// The parts of the API the scripts read, over `pulls`.
function api(pulls: Pull[], pull: Pull, errors: Errors = {}) {
  const reads = { lookups: 0, own: 0, chain: 0, ancestry: 0 };
  const github = {
    graphql: async (query: string, variables: Record<string, string>) => {
      reads.lookups++;
      if (errors.lookup) throw errors.lookup;
      return lookup(query, variables, pulls);
    },
    rest: {
      pulls: {
        listFiles: async () => {
          reads.own++;
          return { data: listed(pull.files) };
        },
      },
      repos: {
        compareCommitsWithBasehead: async ({ basehead }: { basehead: string }) => {
          const [from, to] = basehead.split("...");
          if (from === "main") {
            expect(to).toBe(sha(pull));
            reads.chain++;
            return { data: { files: listed(diffFromMain(pulls, pull)) } };
          }
          reads.ancestry++;
          if (errors.ancestry) throw errors.ancestry;
          const status = from === to ? "identical" : holds(pulls, to, from) ? "ahead" : holds(pulls, from, to) ? "behind" : "diverged";
          return { data: { status } };
        },
      },
      git: { getCommit: async () => ({ data: { tree: { sha: "tree" } } }) },
    },
    paginate: async (list: (args: unknown) => Promise<{ data: unknown }>, args: unknown) => (await list(args)).data,
  };
  return { github, reads };
}

const payload = (pull: Pull) => ({
  number: pull.number,
  labels: (pull.labels ?? []).map((name) => ({ name })),
  head: { ref: pull.head, sha: sha(pull), repo: { full_name: pull.fork ? "someone/r" : repository } },
  base: { ref: pull.base, repo: { full_name: repository, default_branch: "main" } },
  draft: pull.draft === true,
  stack: pull.stack,
});

// CI's run of one pull request: what path-labels asks for, whether a maintainer
// must approve, and what ci-scope then runs.
async function ci(pulls: Pull[], number: number, errors?: Errors) {
  const pull = pulls.find((candidate) => candidate.number === number)!;
  const { github, reads } = api(pulls, pull, errors);
  const context = { eventName: "pull_request", sha: "commit", repo: { owner: "o", repo: "r" }, payload: { pull_request: payload(pull) } };
  const paths: Record<string, string> = {};
  const warnings: string[] = [];
  const summary = { addHeading: () => summary, addRaw: () => summary, write: async () => {} };
  const core = (outputs: Record<string, string>) => ({
    info: () => {},
    warning: (message: string) => warnings.push(message),
    setOutput: (name: string, value: string) => { outputs[name] = value; },
    summary,
  });
  await runLabels(context, github, core(paths));
  const approval = runs(jobs.approval.if, {
    github: { event_name: "pull_request", event: { pull_request: payload(pull) } },
    needs: { "path-labels": { outputs: paths } },
  });
  const scope: Record<string, string> = {};
  const previous = process.env.PATH_LABELS;
  process.env.PATH_LABELS = paths.labels;
  try {
    await runScope(context, github, core(scope));
  } finally {
    if (previous === undefined) delete process.env.PATH_LABELS;
    else process.env.PATH_LABELS = previous;
  }
  const run: Record<string, boolean> = JSON.parse(scope.run);
  return {
    pathLabels: JSON.parse(paths.labels) as string[],
    status: paths.status,
    approval,
    // The queue jobs that run, beyond the CAR check every pull request gets.
    jobs: Object.keys(run).filter((job) => run[job] && job !== "car_format"),
    testo: scope.testo === "true" ? scope.testo_clients : "",
    full: scope.full === "true",
    reads,
    warnings,
  };
}

async function native(pulls: Pull[], number: number) {
  const pull = pulls.find((candidate) => candidate.number === number)!;
  const outputs: Record<string, string> = {};
  await runNative(
    { eventName: "pull_request", repo: { owner: "o", repo: "r" }, payload: { action: "opened", pull_request: payload(pull) } },
    api(pulls, pull).github,
    { info: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
  );
  return { run: outputs.run === "true", ciApproval: outputs.ci_approval === "true" };
}

// No job from the paths: what a pull request below the top runs unlabelled.
const nothing = { pathLabels: [], status: "ok", jobs: [], testo: "", full: false };

const read = (own: number, chain: number, ancestry: number) => ({ lookups: 1, own, chain, ancestry });

test("a pull request with nothing based on it answers for its own diff", async () => {
  const result = await ci([{ number: 1, head: "feat/a", base: "main", files: [goHttp] }], 1);
  expect(result.pathLabels).toEqual(["ci:testo-go-http"]);
  expect(result.approval).toBe(true);
  expect(result.testo).toBe("go-http");
  expect(result.reads).toEqual(read(1, 0, 0));
});

test("in an unregistered chain only the top runs path jobs, picked from the whole chain's diff", async () => {
  for (const number of [1, 2]) {
    const lower = await ci(chain(), number);
    expect(lower).toMatchObject({ ...nothing, approval: false });
    expect(lower.reads).toEqual(read(1, 0, 1));
  }
  const top = await ci(chain(), 3);
  expect(top.pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
  expect(top.approval).toBe(true);
  expect(top.testo).toBe("go-http,cli");
  expect(top.reads).toEqual(read(1, 1, 0));
});

test("a top that takes back a change below it still asks for that change's jobs", async () => {
  const pulls: Pull[] = [
    { number: 1, head: "feat/a", base: "main", files: [goHttp] },
    { number: 2, head: "feat/b", base: "feat/a", files: [goHttp], reverts: [goHttp] },
  ];
  expect((await ci(pulls, 2)).pathLabels).toEqual(["ci:testo-go-http"]);
});

test("below the top, approval is asked only when native-consumer would qualify the pull request", async () => {
  const pulls = chain();
  pulls[1].files = [provider];
  expect(await native(pulls, 2)).toEqual({ run: true, ciApproval: true });
  const lower = await ci(pulls, 2);
  expect(lower).toMatchObject(nothing);
  expect(lower.approval).toBe(true);
  pulls[1].files = ["crates/database/db/src/lib.rs"];
  expect((await native(pulls, 2)).run).toBe(false);
  expect((await ci(pulls, 2)).approval).toBe(false);
});

// The files git tracks, and what a diff of the root manifests may hold.
function samples(): File[] {
  const ls = Bun.spawnSync(["git", "ls-files", "-z"]);
  expect(ls.exitCode).toBe(0);
  const pins = ["Cargo.toml", "Cargo.lock"].flatMap((filename) =>
    ['+name = "vera-rs"', '+name = "tokio"', ""].map((patch) => ({ filename, patch })));
  return [...ls.stdout.toString().split("\0").filter(Boolean), ...pins];
}

test("approval below the top agrees with native-consumer's wait on every tracked file", async () => {
  const pulls: Pull[] = [
    { number: 1, head: "feat/a", base: "main", files: [] },
    { number: 2, head: "feat/b", base: "feat/a", files: ["docs/README.md"] },
  ];
  const disagree: string[] = [];
  let waits = 0;
  for (const file of samples()) {
    // Alone, and beside one of the consumer's own files, which qualifies any diff.
    for (const files of [[file], [file, ".github/scripts/native-consumer.py"]]) {
      pulls[0].files = files;
      const { ciApproval } = await native(pulls, 1);
      const lower = await ci(pulls, 1);
      expect(lower.pathLabels).toEqual([]);
      if (ciApproval) waits++;
      if (lower.approval !== ciApproval) disagree.push(JSON.stringify(files));
    }
  }
  expect(disagree).toEqual([]);
  expect(waits).toBeGreaterThan(100);
}, 60_000);

test("a ci: label below the top still runs its job there, once approved", async () => {
  const pulls = chain();
  pulls[1].labels = ["ci:wasm"];
  const middle = await ci(pulls, 2);
  expect(middle.pathLabels).toEqual([]);
  expect(middle.approval).toBe(true);
  expect(middle.jobs).toEqual(["wasm"]);
  expect(middle.testo).toBe("");
  pulls[0].labels = ["ci:full"];
  const bottom = await ci(pulls, 1);
  expect(bottom.approval).toBe(true);
  expect(bottom.full).toBe(true);
});

test("a pull request yet to take the head below it in leaves that one its jobs", async () => {
  const stale = await ci(chain({ stale: true }), 2);
  expect(stale.pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
  expect(stale.reads).toEqual(read(1, 1, 1));
  // A branch with no commit of its own yet runs nothing the one below would.
  const empty = await ci(chain({ sha: "sha-2" }), 2);
  expect(empty.pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
});

test("two pull requests that merge into each other do not both leave the jobs to the other", async () => {
  // #2 is on #1's branch, and #4 merges that branch up into #2's.
  const mergeUp: Pull = { number: 4, head: "feat/a", base: "feat/b", files: [], sha: "sha-1" };
  const pulls = [...chain().slice(0, 2), mergeUp];
  expect((await ci(pulls, 1)).pathLabels).toEqual([]);
  expect((await ci(pulls, 2)).pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
});

test("a failed compare with the pull request on top leaves this one its jobs", async () => {
  const result = await ci(chain(), 2, { ancestry: new Error("502 Bad Gateway") });
  expect(result.pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
  expect(result.status).toBe("ok");
  expect(result.warnings.join()).toContain("could not read its chain");
});

test("a branch that several pull requests are based on keeps its own jobs, and so does each of them", async () => {
  const pulls: Pull[] = [
    { number: 1, head: "epic", base: "main", files: [goHttp] },
    { number: 2, head: "feat/b", base: "epic", files: [cli] },
    { number: 3, head: "feat/c", base: "epic", files: ["docs/README.md"] },
  ];
  expect((await ci(pulls, 1)).pathLabels).toEqual(["ci:testo-go-http"]);
  const child = await ci(pulls, 2);
  expect(child.pathLabels).toEqual(["ci:testo-cli"]);
  expect(child.reads).toEqual(read(1, 0, 0));
});

test("a draft on top does not take the jobs of the one below it", async () => {
  const draft = chain({ draft: true });
  expect((await ci(draft, 2)).pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
  expect((await ci(draft, 3)).reads).toEqual(read(1, 0, 0));
  // Beside a draft, the one pull request ready for review is the top.
  const pulls: Pull[] = [...chain(), { number: 4, head: "feat/d", base: "feat/b", files: [cli], draft: true }];
  expect(await ci(pulls, 2)).toMatchObject(nothing);
  expect((await ci(pulls, 3)).reads.chain).toBe(1);
  expect((await ci(pulls, 4)).reads.chain).toBe(0);
});

test("a merge of main back into a branch is no pull request on top of it", async () => {
  const backMerge: Pull = { number: 4, head: "main", base: "feat/c", files: [cli] };
  const top = await ci([...chain(), backMerge], 3);
  expect(top.reads).toEqual(read(1, 1, 0));
  expect(top.pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
  // Beside the real top, it neither counts as a second one nor hides it.
  const middle: Pull = { ...backMerge, base: "feat/b" };
  expect(await ci([...chain(), middle], 2)).toMatchObject(nothing);
  expect((await ci([...chain(), middle], 3)).reads.chain).toBe(1);
});

test("closing or merging the top makes the one below it the top at its next event", async () => {
  for (const state of ["closed", "merged"] as const) {
    const below = await ci(chain({ state }), 2);
    expect(below.pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
    expect(below.reads).toEqual(read(1, 1, 0));
  }
});

test("a registered stack is read as before", async () => {
  const pulls = chain().map((pull, index) => ({ ...pull, labels: ["ci:wasm"], stack: { number: 9, position: index + 1, size: 3 } }));
  const middle = await ci(pulls, 2);
  expect(middle).toMatchObject({ ...nothing, approval: false });
  expect(middle.reads).toEqual({ lookups: 0, own: 0, chain: 0, ancestry: 0 });
  // The main-based bottom honours its labels and gets no job of its own.
  const bottom = await ci(pulls, 1);
  expect(bottom.pathLabels).toEqual([]);
  expect(bottom.jobs).toEqual(["wasm"]);
  const top = await ci(pulls, 3);
  expect(top.pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
  expect(top.jobs).toEqual(["wasm"]);
  expect(top.reads.chain).toBe(1);
});

test("the top of a registered stack with an unregistered pull request on it is below the top", async () => {
  const pulls = chain().map((pull, index) => (index < 2 ? { ...pull, stack: { number: 9, position: index + 1, size: 2 } } : pull));
  expect(await ci(pulls, 2)).toMatchObject({ ...nothing, approval: false });
  expect((await ci(pulls, 3)).pathLabels).toEqual(["ci:testo-cli", "ci:testo-go-http"]);
});

test("a fork's pull request is in no chain, and its branch names chain nothing here", async () => {
  // The fork's branch has the name of a branch here that #2 is based on.
  const namesake: Pull = { number: 4, head: "feat/a", base: "main", files: [goHttp], fork: true };
  const fork = await ci([...chain(), namesake], 4);
  expect(fork.pathLabels).toEqual(["ci:testo-go-http"]);
  expect(fork.reads).toEqual({ lookups: 0, own: 1, chain: 0, ancestry: 0 });
  // A fork's pull request based on our branch does not take our jobs away.
  const ours: Pull[] = [
    { number: 1, head: "feat/a", base: "main", files: [goHttp] },
    { number: 2, head: "patch", base: "feat/a", files: [cli], fork: true },
  ];
  expect((await ci(ours, 1)).pathLabels).toEqual(["ci:testo-go-http"]);
  // One based on the same branch as our top does not make it one of several.
  const sibling: Pull = { number: 4, head: "patch", base: "feat/b", files: [cli], fork: true };
  expect((await ci([...chain(), sibling], 3)).reads.chain).toBe(1);
  // A fork's head named like our base branch puts nothing below us.
  const release: Pull[] = [
    { number: 1, head: "feat/a", base: "release/1.0", files: [goHttp] },
    { number: 2, head: "release/1.0", base: "main", files: [cli], fork: true },
  ];
  expect((await ci(release, 1)).reads).toEqual(read(1, 0, 0));
});

test("a base branch that is no open pull request's head is no chain", async () => {
  const result = await ci([{ number: 1, head: "feat/a", base: "release/1.0", files: [goHttp] }], 1);
  expect(result.pathLabels).toEqual(["ci:testo-go-http"]);
  expect(result.reads).toEqual(read(1, 0, 0));
});

test("a failed lookup runs the pull request as one in no chain, and adds no approval", async () => {
  const errors = { lookup: new Error("502 Bad Gateway") };
  const lower = await ci(chain(), 2, errors);
  expect(lower.pathLabels).toEqual(["ci:testo-cli"]);
  expect(lower.status).toBe("ok");
  expect(lower.approval).toBe(true);
  expect(lower.testo).toBe("cli");
  expect(lower.warnings.join()).toContain("could not read its chain");
  // A diff that needs no job waits for nobody.
  const pulls = chain();
  pulls[1].files = ["docs/README.md"];
  const quiet = await ci(pulls, 2, errors);
  expect([quiet.status, quiet.approval]).toEqual(["ok", false]);
});

test("a chain top's diff at the compare cap requests every job", async () => {
  const pulls = chain();
  pulls[0].files = Array.from({ length: 300 }, (_, i) => `docs/${i}.md`);
  const top = await ci(pulls, 3);
  expect(top.pathLabels).toContain("ci:wasm");
  expect(top.pathLabels).toContain("ci:testo-in-process");
});
