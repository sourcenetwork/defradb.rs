// The workspace crates a set of cargo builds compiles, worked out from the
// Cargo.toml files: path dependencies (and [patch] paths) that the requested
// features switch on, the way cargo resolves them for one build. Tests use it
// to pin the path-labels rules to what the CI jobs build.
//
// It errs towards more crates, never fewer: a dependency named twice (in
// several tables) is on when any mention is, with every mention's features,
// and a default-features mention on either side of a workspace inheritance
// keeps the defaults.
import { join, normalize } from "node:path";

type Spec = string | {
  path?: string;
  package?: string;
  workspace?: boolean;
  optional?: boolean;
  features?: string[];
  "default-features"?: boolean;
};
type Table = Record<string, Spec>;
type Manifest = {
  package?: { name?: string; version?: string | { workspace?: boolean } };
  features?: Record<string, string[]>;
  dependencies?: Table;
  "dev-dependencies"?: Table;
  "build-dependencies"?: Table;
  target?: Record<string, { dependencies?: Table; "dev-dependencies"?: Table; "build-dependencies"?: Table }>;
  workspace?: { dependencies?: Table; package?: { version?: string } };
  patch?: Record<string, Table>;
};

export type Build = {
  // Package name, as `-p` names it.
  name: string;
  features?: string[];
  defaultFeatures?: boolean;
  // Whether the build compiles the package's tests and examples (dev-dependencies).
  dev?: boolean;
  // `--features crate/feature` flags: the feature switched on in `crate`,
  // which is then part of the build.
  crateFeatures?: [string, string][];
};

export type Target = "native" | "wasm32";

const tidy = (path: string) => normalize(path).replace(/\/$/, "");

// A target table applies to wasm32 when its cfg names wasm32 outside `not(`,
// and to every other target unless it does.
const appliesTo = (cfg: string, target: Target) => {
  const wasmOnly = cfg.includes("wasm32") && !cfg.includes("not(");
  return target === "wasm32" ? wasmOnly : !wasmOnly;
};

// The package names of the crates under a workspace root, by directory. A
// workspace can hold several packages with one name at different versions, so
// each is also keyed `name@version`; a bare name is present when unique.
export async function workspacePackages(root = ".") {
  const top = Bun.TOML.parse(await Bun.file(join(root, "Cargo.toml")).text()) as Manifest;
  const workspaceVersion = top.workspace?.package?.version;
  const manifests = [
    ...new Bun.Glob("crates/*/*/Cargo.toml").scanSync(root),
    ...new Bun.Glob("tools/*/Cargo.toml").scanSync(root),
    ...new Bun.Glob("vendor/*/Cargo.toml").scanSync(root),
    ...(await Bun.file(join(root, "proofs/Cargo.toml")).exists() ? ["proofs/Cargo.toml"] : []),
  ];
  const packages: { name: string; version?: string; dir: string }[] = [];
  for (const manifest of manifests) {
    const dir = manifest.replace(/\/Cargo\.toml$/, "");
    const text = await Bun.file(join(root, manifest)).text();
    const pkg = (Bun.TOML.parse(text) as Manifest).package;
    if (!pkg?.name) continue;
    const version = typeof pkg.version === "string" ? pkg.version : pkg.version?.workspace ? workspaceVersion : undefined;
    packages.push({ name: pkg.name, version, dir });
  }
  const dirs = new Map<string, string>();
  const counts = new Map<string, number>();
  for (const { name } of packages) counts.set(name, (counts.get(name) ?? 0) + 1);
  for (const { name, version, dir } of packages) {
    if ((counts.get(name) ?? 0) === 1) dirs.set(name, dir);
    if (version) dirs.set(`${name}@${version}`, dir);
  }
  return dirs;
}

// One dependency of a crate, as every table that names it add up.
type Dependency = { dir: string; optional: boolean; defaults: boolean; features: Set<string> };

export async function closure(builds: Build[], target: Target = "native", root = ".") {
  const names = await workspacePackages(root);
  const manifests = new Map<string, Manifest>();
  const manifest = async (dir: string) => {
    if (!manifests.has(dir)) {
      const text = await Bun.file(join(root, dir, "Cargo.toml")).text();
      manifests.set(dir, Bun.TOML.parse(text) as Manifest);
    }
    return manifests.get(dir) ?? {};
  };
  const top = await manifest(".");
  const shared = top.workspace?.dependencies ?? {};
  // Registry names a [patch] section redirects to a path in this repository.
  const patched = new Map<string, string>();
  for (const table of Object.values(top.patch ?? {})) {
    for (const [name, spec] of Object.entries(table)) {
      if (typeof spec !== "string" && spec.path) patched.set(spec.package ?? name, tidy(spec.path));
    }
  }

  const enabled = new Map<string, Set<string>>();
  const withDev = new Set<string>();
  const queue: string[] = [];

  // Turn features on for a crate. A crate reached at all is built, so it is
  // expanded the first time whatever its features; after that, only when a
  // new feature (or its dev-dependencies) switch something on.
  const turnOn = (dir: string, features: string[], dev = false) => {
    let changed = !enabled.has(dir);
    const set = enabled.get(dir) ?? new Set<string>();
    enabled.set(dir, set);
    for (const feature of features) {
      if (!set.has(feature)) {
        set.add(feature);
        changed = true;
      }
    }
    if (dev && !withDev.has(dir)) {
      withDev.add(dir);
      changed = true;
    }
    if (changed) queue.push(dir);
  };

  const resolve = (from: string, key: string, spec: Spec) => {
    const own = typeof spec === "string" ? {} : spec;
    const inheriting = own.workspace === true;
    const base = inheriting ? shared[key] : undefined;
    const inherited = typeof base === "string" || !base ? {} : base;
    const name = inherited.package ?? own.package ?? key;
    const path = inheriting ? inherited.path : own.path;
    const dir = path ? tidy(inheriting ? path : join(from, path)) : patched.get(name);
    const features = [...(inherited.features ?? []), ...(own.features ?? [])];
    // Defaults stay on when either side leaves them on.
    const defaults = inheriting
      ? own["default-features"] === true || (inherited["default-features"] !== false && own["default-features"] !== false)
      : own["default-features"] !== false;
    return { dir, features, defaults, optional: own.optional === true };
  };

  const dependencies = async (dir: string) => {
    const m = await manifest(dir);
    const dev = withDev.has(dir);
    const tables: Table[] = [m.dependencies ?? {}, m["build-dependencies"] ?? {}];
    if (dev) tables.push(m["dev-dependencies"] ?? {});
    for (const [cfg, section] of Object.entries(m.target ?? {})) {
      if (!appliesTo(cfg, target)) continue;
      tables.push(section.dependencies ?? {}, section["build-dependencies"] ?? {});
      if (dev) tables.push(section["dev-dependencies"] ?? {});
    }
    const deps = new Map<string, Dependency>();
    for (const table of tables) {
      for (const [key, spec] of Object.entries(table)) {
        const { dir: next, features, defaults, optional } = resolve(dir, key, spec);
        if (!next) continue;
        const seen = deps.get(key);
        if (!seen) deps.set(key, { dir: next, optional, defaults, features: new Set(features) });
        else {
          // Any mention that is not optional makes the dependency always on.
          seen.optional &&= optional;
          seen.defaults ||= defaults;
          for (const feature of features) seen.features.add(feature);
        }
      }
    }
    return { m, deps };
  };

  const expand = async (dir: string) => {
    const { m, deps } = await dependencies(dir);
    const on = enabled.get(dir) ?? new Set<string>();
    const table = m.features ?? {};
    const explicit = new Set<string>();
    for (const values of Object.values(table)) {
      for (const value of values) if (value.startsWith("dep:")) explicit.add(value.slice(4));
    }
    // Every feature that is on, followed through the feature table.
    const features = new Set<string>();
    const activeDeps = new Map<string, Set<string>>();
    const weak: [string, string][] = [];
    const addDepFeature = (key: string, feature?: string) => {
      const set = activeDeps.get(key) ?? new Set<string>();
      activeDeps.set(key, set);
      if (feature) set.add(feature);
    };
    const visit = (feature: string) => {
      if (features.has(feature)) return;
      features.add(feature);
      if (table[feature]) {
        for (const value of table[feature]) {
          if (value.startsWith("dep:")) addDepFeature(value.slice(4));
          else if (value.includes("/")) {
            const [left, right] = value.split("/");
            if (left.endsWith("?")) weak.push([left.slice(0, -1), right]);
            else addDepFeature(left, right);
          } else visit(value);
        }
      } else if (deps.get(feature)?.optional && !explicit.has(feature)) {
        // An optional dependency no `dep:` names is a feature of its own.
        addDepFeature(feature);
      }
    };
    for (const feature of on) visit(feature);
    // `dep?/feature` applies only when the dependency is on: always for one
    // that is not optional.
    for (const [key, feature] of weak) {
      if (deps.has(key) && (!deps.get(key)?.optional || activeDeps.has(key))) addDepFeature(key, feature);
    }

    for (const [key, dep] of deps) {
      if (dep.optional && !activeDeps.has(key)) continue;
      const wanted = [...dep.features, ...(activeDeps.get(key) ?? [])];
      if (dep.defaults) wanted.push("default");
      turnOn(dep.dir, wanted);
    }
  };

  // A `-p name@version` spec names one package where the workspace holds
  // several with that name; cargo uses the same syntax in manifests and CI.
  const locate = (spec: string) => {
    const direct = names.get(spec);
    if (direct) return direct;
    const at = spec.lastIndexOf("@");
    if (at > 0) {
      const name = spec.slice(0, at);
      const version = spec.slice(at + 1);
      return names.get(`${name}@${version}`);
    }
    return undefined;
  };
  for (const build of builds) {
    const dir = locate(build.name);
    if (!dir) throw new Error(`no workspace package ${build.name}`);
    const wanted = [...(build.features ?? [])];
    if (build.defaultFeatures !== false) wanted.push("default");
    turnOn(dir, wanted, build.dev);
    for (const [crate, feature] of build.crateFeatures ?? []) {
      const crateDir = locate(crate);
      if (crateDir) turnOn(crateDir, [feature]);
    }
  }
  while (queue.length) await expand(queue.shift() ?? "");
  return [...enabled.keys()].sort();
}

// The cargo invocations in a workflow job, as builds: every `cargo <verb>` line
// of any string in the job, with its -p packages and feature flags.
export function buildsOf(job: unknown): Build[] {
  const lines: string[] = [];
  const walk = (value: unknown) => {
    if (typeof value === "string") {
      const joined = value.replace(/\\\n\s*/g, " ");
      for (const line of joined.split("\n")) lines.push(line.trim());
    } else if (Array.isArray(value)) value.forEach(walk);
    else if (value && typeof value === "object") Object.values(value).forEach(walk);
  };
  walk(job);
  const builds: Build[] = [];
  for (const line of lines) {
    const match = /^(?:[A-Z_]+=\S+\s+)*cargo\s+(?:\+\S+\s+)?(clippy|test|check|build|nextest\s+run)\b(.*)$/.exec(line);
    if (!match) continue;
    const [, verb, rest] = match;
    const tokens = rest.trim().split(/\s+/);
    const packages: string[] = [];
    const features: string[] = [];
    let defaultFeatures = true;
    for (let i = 0; i < tokens.length; i++) {
      const token = tokens[i];
      if (token === "--") break;
      if (token === "-p" || token === "--package") packages.push(tokens[++i]);
      else if (token === "--features" || token === "-F") features.push(...tokens[++i].split(","));
      else if (token === "--no-default-features") defaultFeatures = false;
    }
    // Tests and examples compile for test runs and --all-targets, not for a
    // plain build, check or lib-only clippy.
    const dev = /^(test|nextest)/.test(verb) || / --all-targets\b| --tests?\b/.test(rest);
    const own = features.filter((feature) => !feature.includes("/"));
    const crateFeatures = features
      .filter((feature) => feature.includes("/"))
      .map((feature): [string, string] => {
        const [crate, name] = feature.split("/");
        return [crate, name];
      });
    for (const name of packages) {
      // `package/feature` on this package is one of its own features, whether
      // the `-p` spec names it bare or as `name@version`.
      const base = name.split("@")[0];
      const ownCrate = crateFeatures.filter(([crate]) => crate === base).map(([, feature]) => feature);
      builds.push({ name, features: [...own, ...ownCrate], defaultFeatures, dev, crateFeatures });
    }
  }
  return builds;
}
