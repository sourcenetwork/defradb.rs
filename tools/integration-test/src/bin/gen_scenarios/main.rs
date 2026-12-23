//! Generates the Rust conformance tests from the scenario corpus, and checks
//! that exporting them again gives the corpus back.
//!
//!   gen_scenarios generate --scenarios DIR --tests DIR --mantra DIR [--mantra DIR] --drift FILE
//!       [--go-repo DIR --pin COMMIT] [--area NAME]...
//!
//! With `--go-repo` and `--pin`, each test carries its Go `SupportedClientTypes`
//! and `MultiplierExcludes` read at the pin, files are stamped with the pin,
//! and a scenario already ported at the pin is generated even when its file
//! drifted.
//!   gen_scenarios check --scenarios DIR --exported DIR [--drift FILE] [--pin COMMIT] [--area NAME]...

mod check;
mod corpus;
mod deviations;
mod emit;
mod error;
mod go_excludes;
mod go_source;
mod lifecycle;
mod literal;
mod mantra;
mod multiplier_excludes;
mod names;
mod not_applying;
mod parallel;
mod required_permissions;
mod text;
mod tree;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use error::{io, GenError, Result};
use rapidhash::RapidHashSet;
use tree::Tree;

/// Go test files that are ported by hand, with their own test file. They are
/// not generated, but stay in the module tree.
const HAND_PORTED: &[&str] = &[
    // These scenarios use a gate to list a real action while it is held.
    "tests/integration/collection/refresh/list_actions_test.go",
    "tests/integration/collection/truncate/list_actions_test.go",
    "tests/integration/collection_version/similarity_test.go",
    // The peer-leave wait is maintained until the generator can emit it.
    "tests/integration/net/simple/peer/subscribe/document/with_add_remove_test.go",
];

#[derive(Default)]
struct Args {
    values: BTreeMap<String, Vec<String>>,
}

impl Args {
    fn parse(raw: &[String]) -> Result<Self> {
        let mut args = Args::default();
        let mut iter = raw.iter();
        while let Some(flag) = iter.next() {
            let name = flag
                .strip_prefix("--")
                .ok_or_else(|| GenError::Usage(format!("unexpected argument {flag}")))?;
            let value = iter
                .next()
                .ok_or_else(|| GenError::Usage(format!("--{name} needs a value")))?;
            args.values
                .entry(name.to_owned())
                .or_default()
                .push(value.clone());
        }
        Ok(args)
    }

    fn one(&self, name: &str) -> Result<PathBuf> {
        self.values
            .get(name)
            .and_then(|v| v.first())
            .map(PathBuf::from)
            .ok_or_else(|| GenError::Usage(format!("--{name} is required")))
    }

    fn many(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }
}

fn drift(args: &Args) -> Result<RapidHashSet<String>> {
    let Ok(path) = args.one("drift") else {
        return Ok(RapidHashSet::default());
    };
    let text = io(&path, std::fs::read_to_string(&path))?;
    Ok(text.lines().map(|l| l.trim().to_owned()).collect())
}

fn selected(loaded: &corpus::Loaded, areas: &[String]) -> bool {
    areas.is_empty() || areas.iter().any(|a| loaded.dir.first() == Some(a))
}

/// A scenario that starts a node with Go's `isDocumentAcpTest`: it runs on a
/// remote document ACP, which defradb.rs does not have, so it is not generated.
fn remote_document_acp(loaded: &corpus::Loaded) -> bool {
    loaded
        .scenario
        .steps
        .iter()
        .any(|step| step.args["isDocumentAcpTest"] == true)
}

fn generate(args: &Args) -> Result<()> {
    let tests = args.one("tests")?;
    let leaves = mantra::load(&args.many("mantra"))?;
    let drifted = drift(args)?;
    let areas = args.many("area");
    let all = corpus::load(&args.one("scenarios")?)?;
    let mut go = match (
        args.one("go-repo"),
        args.values.get("pin").and_then(|v| v.first()),
    ) {
        (Ok(repo), Some(pin)) => Some(go_source::GoSource::new(repo, pin.clone())),
        (Err(_), None) => None,
        _ => {
            return Err(GenError::Usage(
                "--go-repo and --pin go together".to_owned(),
            ))
        }
    };
    let pin = go.as_ref().map(|go| go.pin().to_owned());
    let mut unresolved: Vec<String> = Vec::new();
    let mut unresolved_excludes: Vec<String> = Vec::new();
    let mut emitted_excludes = Vec::new();
    let mut run_here: Vec<String> = Vec::new();

    let mut skipped_drift: Vec<String> = Vec::new();
    let mut unmapped: Vec<String> = Vec::new();
    let mut counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut ops: BTreeMap<String, usize> = BTreeMap::new();
    let mut kept: Vec<Vec<String>> = Vec::new();
    let mut trees: BTreeMap<String, Tree> = BTreeMap::new();
    let mut files: BTreeMap<Vec<String>, Vec<&corpus::Loaded>> = BTreeMap::new();

    for item in all
        .iter()
        .filter(|l| selected(l, &areas) && !remote_document_acp(l))
    {
        let top = item.dir[0].clone();
        let at_pin = pin.as_deref() == Some(item.scenario.source.revision.as_str());
        if drifted.contains(&item.scenario.source.path) && !at_pin {
            skipped_drift.push(format!(
                "{} ({})",
                item.scenario.id, item.scenario.source.path
            ));
            counts.entry(top).or_default().1 += 1;
            continue;
        }
        if HAND_PORTED.contains(&item.scenario.source.path.as_str()) {
            let modules = names::modules(item);
            if !kept.contains(&modules) {
                kept.push(modules);
            }
            continue;
        }
        counts.entry(top).or_default().0 += 1;
        for step in &item.scenario.steps {
            *ops.entry(step.wire_op()).or_default() += 1;
        }
        files.entry(names::modules(item)).or_default().push(item);
    }

    // A source file named like a directory next to it gets a `_tests` suffix.
    let mut dir_paths: RapidHashSet<Vec<String>> = RapidHashSet::default();
    for path in files.keys() {
        for end in 1..path.len() {
            dir_paths.insert(path[..end].to_vec());
        }
    }
    let mut placed: BTreeMap<Vec<String>, Vec<&corpus::Loaded>> = BTreeMap::new();
    for (mut path, items) in files {
        if dir_paths.contains(&path) {
            if let Some(last) = path.last_mut() {
                last.push_str("_tests");
            }
        }
        placed.entry(path).or_default().extend(items);
    }

    let mut formatted: Vec<PathBuf> = Vec::new();
    for (path, items) in &placed {
        let area = &path[0];
        trees.entry(area.clone()).or_default().insert(&path[1..]);
        let mut body = String::new();
        let mut used = emit::Used::default();
        let mut taken: RapidHashSet<String> = RapidHashSet::default();
        for item in items {
            let mut name = emit::function_name(item);
            while !taken.insert(name.clone()) {
                name.push_str("_2");
            }
            let key = mantra::key(&item.scenario.source.path, &item.scenario.source.test);
            let testo = format!("{}::{name}", path.join("::"));
            let leaf = leaves
                .get(&key)
                .or_else(|| leaves.get(&item.scenario.id))
                .or_else(|| leaves.get(&testo));
            if leaf.is_none() {
                unmapped.push(format!("{} ({key})", item.scenario.id));
            }
            let clients = match go
                .as_mut()
                .map(|go| go.clients(&item.scenario.source.path, &item.scenario.source.test))
            {
                Some(go_source::Clients::Only(clients)) => Some(clients),
                Some(go_source::Clients::Unresolved(reason)) => {
                    unresolved.push(format!("{} ({reason})", item.scenario.id));
                    None
                }
                Some(go_source::Clients::All) | None => None,
            };
            let source = &item.scenario.source;
            let go_excludes = match go
                .as_mut()
                .map(|go| go.multiplier_excludes(&source.path, &source.test))
            {
                Some(go_excludes::Excludes::Listed(listed)) => listed,
                Some(go_excludes::Excludes::Unresolved(reason)) => {
                    unresolved_excludes.push(format!("{} ({reason})", item.scenario.id));
                    Vec::new()
                }
                None => Vec::new(),
            };
            let excludes = multiplier_excludes::resolve(&source.path, &source.test, &go_excludes);
            if let Some((names, reason)) = &excludes {
                emitted_excludes.push(format!(
                    "{} {}: {reason}",
                    item.scenario.id,
                    names.join(", ")
                ));
            }
            let emitted = excludes.as_ref().map_or(&[][..], |(names, _)| names);
            for (multiplier, why) in multiplier_excludes::reported_runs_here(
                &source.path,
                &source.test,
                &go_excludes,
                emitted,
            ) {
                run_here.push(format!("{} {multiplier}: {why}", item.scenario.id));
            }
            body.push_str(&emit::test_fn(
                item,
                &name,
                leaf.map(|s| s.as_str()),
                clients.as_deref(),
                excludes.as_ref(),
                &mut used,
            ));
            body.push('\n');
        }
        let header =
            emit::file_header(items[0], pin.as_deref(), body.contains("m::"), &used, &body);
        let file = tree::file_path(&tests, area, path);
        tree::write_file(&file, &format!("{header}{body}"))?;
        formatted.push(file);
    }
    for modules in &kept {
        trees
            .entry(modules[0].clone())
            .or_default()
            .insert(&modules[1..]);
    }
    for (area, tree) in &trees {
        let root = tests.join(format!("{area}.rs"));
        tree::write_file(&root, &tree.root_source())?;
    }
    register_areas(&tests, trees.keys())?;
    for chunk in formatted.chunks(100) {
        let out = io(
            &chunk[0],
            Command::new("rustfmt")
                .args(["--edition", "2021"])
                .args(chunk)
                .output(),
        )?;
        if !out.status.success() {
            return Err(GenError::Rustfmt {
                path: chunk[0].clone(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }
    }

    println!("generated by area (generated, drift-skipped):");
    for (area, (generated, drifted)) in &counts {
        println!("  {area}: {generated} {drifted}");
    }
    println!(
        "areas: {}",
        trees.keys().cloned().collect::<Vec<_>>().join(" ")
    );
    println!("drift-skipped scenarios: {}", skipped_drift.len());
    for line in &skipped_drift {
        println!("  drift: {line}");
    }
    println!("scenarios without a mantra leaf: {}", unmapped.len());
    for line in &unmapped {
        println!("  unmapped: {line}");
    }
    println!("client types unresolved: {}", unresolved.len());
    for line in &unresolved {
        println!("  clients: {line}");
    }
    println!(
        "multiplier excludes unresolved: {}",
        unresolved_excludes.len()
    );
    for line in &unresolved_excludes {
        println!("  excludes: {line}");
    }
    println!("emitted multiplier excludes: {}", emitted_excludes.len());
    for line in &emitted_excludes {
        println!("  emitted: {line}");
    }
    println!("Go multiplier excludes run here: {}", run_here.len());
    for line in &run_here {
        println!("  runs here: {line}");
    }
    println!("steps by op (corpus names):");
    for (op, count) in &ops {
        println!("  op {op}: {count}");
    }
    Ok(())
}

/// Declares each new area as a module of the testo binary, `tests/testo/main.rs`.
fn register_areas<'a, I>(tests: &std::path::Path, areas: I) -> Result<()>
where
    I: IntoIterator<Item = &'a String>,
{
    let main = tests.join("main.rs");
    let text = io(&main, std::fs::read_to_string(&main))?;
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    for area in areas {
        let declaration = format!("mod {area};");
        if !lines.contains(&declaration) {
            lines.push(declaration);
        }
    }
    let first = lines
        .iter()
        .position(|line| line.starts_with("mod "))
        .unwrap_or(lines.len());
    lines[first..].sort();
    io(&main, std::fs::write(&main, lines.join("\n") + "\n"))
}

fn check(args: &Args) -> Result<()> {
    let scenarios = args.one("scenarios")?;
    let drifted = drift(args)?;
    let areas = args.many("area");
    let pin = args.values.get("pin").and_then(|v| v.first());
    let loaded: Vec<corpus::Loaded> = corpus::load(&scenarios)?
        .into_iter()
        .filter(|l| {
            selected(l, &areas)
                && (!drifted.contains(&l.scenario.source.path)
                    || pin == Some(&l.scenario.source.revision))
                && !HAND_PORTED.contains(&l.scenario.source.path.as_str())
                && !remote_document_acp(l)
        })
        .collect();
    let outcome = check::run(&loaded, &args.one("exported")?, &scenarios)?;
    println!(
        "round trip: {} checked, {} mismatched, {} not exported",
        outcome.checked,
        outcome.mismatched.len(),
        outcome.missing.len()
    );
    for id in &outcome.mismatched {
        println!("  mismatch: {id}");
    }
    for id in &outcome.missing {
        println!("  missing: {id}");
    }
    match outcome.mismatched.is_empty() && outcome.missing.is_empty() {
        true => Ok(()),
        false => Err(GenError::Usage("round trip failed".to_owned())),
    }
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let result = match raw.split_first() {
        Some((command, rest)) => Args::parse(rest).and_then(|args| match command.as_str() {
            "generate" => generate(&args),
            "check" => check(&args),
            other => Err(GenError::Usage(format!("unknown command {other}"))),
        }),
        None => Err(GenError::Usage(
            "usage: gen_scenarios generate|check ...".to_owned(),
        )),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
