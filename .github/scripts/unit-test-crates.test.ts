import { expect, test } from "bun:test";

const workflow = async (name: string) => await Bun.file(`.github/workflows/${name}`).text();
const { jobs } = Bun.YAML.parse(await workflow("unit-tests.yml"));
const { CORE, DATA, NETWORK, SURFACES } = jobs["unit-tests"].env;

// Crates the unit test job leaves out, with the command that tests each instead.
const elsewhere: Record<string, [file: string, command: string]> = {
  "vera-delegation": ["ci.yml", "cargo test -p vera-delegation "],
  "defra-harness": ["ci.yml", "cargo nextest run --cargo-profile super-dev -p defra-harness"],
  "integration-test": ["ci.yml", "cargo nextest archive --cargo-profile super-dev -p integration-test"],
  conformance: ["unit-tests.yml", "cargo nextest run --cargo-profile super-dev -p conformance --lib"],
};

const manifest = async (path: string) => Bun.TOML.parse(await Bun.file(path).text()) as any;
const crates = new Map<string, string>();
for (const dir of (await manifest("Cargo.toml")).workspace.members) {
  crates.set(dir, (await manifest(`${dir}/Cargo.toml`)).package.name);
}

// A crate is named by its name, its name and version, or its path.
const listed = new Set([...`${CORE} ${DATA} ${NETWORK} ${SURFACES}`.matchAll(/-p (?:path\+file:\/\/\$\{\{ github\.workspace \}\}\/)?(\S+)/g)]
  .map(([, spec]) => crates.get(spec) ?? spec.replace(/@.*/, "")));

test("every workspace crate's unit tests run somewhere", () => {
  const forgotten = [...crates.values()].filter((name) => !listed.has(name) && !(name in elsewhere));
  expect(forgotten).toEqual([]);
});

test("a crate left out of the unit test job is tested where the list says", async () => {
  for (const [name, [file, command]] of Object.entries(elsewhere)) {
    expect([...crates.values()]).toContain(name);
    expect(listed).not.toContain(name);
    expect(await workflow(file)).toContain(command);
  }
});
