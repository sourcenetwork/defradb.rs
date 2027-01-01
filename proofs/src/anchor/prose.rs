//! Source files named in prose: the models, the proofs crate, `SURVEY.md`, and
//! backticked names in the crates' and tools' docs.
//!
//! A bare `name.rs` or `dir/name.rs` is a file of this repository when it
//! names one tracked suffix, after a name beside it and the document's scopes
//! have been tried. A file of a dependency is named
//! `crate:path` (`regolith:src/sync/once_cell.rs`) and must exist in the
//! source of the version `Cargo.lock` pins. A file of a repository that is no
//! dependency is named `repo:path`, and only the repositories in [`FOREIGN`]
//! may be named so: their files cannot be checked.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::pinned::{self, Locked};

/// Repositories that are not dependencies, which models may still cite.
pub const FOREIGN: &[(&str, &str)] = &[(
    "gents",
    "source-inc/gents, the agent runtime whose claim protocol proofs/tla/Claim_DESIGN.md and DESIGN.md describe",
)];

/// A source file named in prose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The crate or repository before `:`; `None` for this repository.
    pub repo: Option<String>,
    pub path: String,
}

/// Every source file `text` names, with the line it is on.
pub fn mentions(text: &str) -> Vec<(usize, Named)> {
    mentions_at(text)
        .into_iter()
        .map(|(line, _, named)| (line, named))
        .collect()
}

fn mentions_at(text: &str) -> Vec<(usize, usize, Named)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find(".rs").map(|i| from + i) {
        from = at + 3;
        if bytes.get(at + 3).is_some_and(|&b| is_word(b)) {
            continue;
        }
        let start = after_last(&text[..at], |c| {
            !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
        });
        let raw = &text[start..at + 3];
        if raw.starts_with("//") {
            continue;
        }
        // `../a.rs`, `./a.rs`, `/.../a.rs` and `-a.rs` name the path after them.
        let path = raw.trim_start_matches(['.', '/', '-']);
        let stem = path.rsplit('/').next().unwrap_or(path);
        let Some(stem) = stem.strip_suffix(".rs") else {
            continue;
        };
        if stem.is_empty()
            || !stem
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            continue;
        }
        let line = text[..at].matches('\n').count() + 1;
        found.push((
            line,
            start,
            Named {
                repo: repo_before(text, start),
                path: path.to_string(),
            },
        ));
    }
    found
}

/// The source files `text` names inside backticks, each span exactly one name,
/// optionally followed by a line or line range.
pub fn backticked(text: &str) -> Vec<(usize, Named)> {
    let mut found = Vec::new();
    let mut offset = 0;
    for (i, span) in text.split('`').enumerate() {
        if i % 2 == 1 && !span.contains(char::is_whitespace) {
            let line = text[..offset].matches('\n').count() + 1;
            found.extend(
                mentions(span)
                    .into_iter()
                    .filter(|(_, named)| whole(span, named))
                    .map(|(_, named)| (line, named)),
            );
        }
        offset += span.len() + 1;
    }
    found
}

/// A symbol named beside a source file in a model header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderSymbol {
    pub line: usize,
    pub symbol: String,
    pub named: Named,
}

/// The file-and-symbol pairs in a model's leading comment.
pub fn header_symbols(text: &str) -> Vec<HeaderSymbol> {
    let Some(header) = model_header(text) else {
        return Vec::new();
    };
    let lines: Vec<&str> = header.text.lines().collect();
    let anchored = anchor_lines(&lines);
    let code: Vec<Vec<(usize, usize, String)>> = lines
        .iter()
        .map(|line| header_code_on(line, header.backticked_only))
        .collect();
    let mentions_on: Vec<Vec<(usize, usize, Named)>> = lines
        .iter()
        .map(|line| {
            mentions_at(line)
                .into_iter()
                .map(|(_, start, named)| (start, start + named.path.len(), named))
                .collect()
        })
        .collect();
    let mut found = Vec::new();
    for index in 0..lines.len() {
        if !anchored[index] {
            continue;
        }
        let line = lines[index];
        let names = &mentions_on[index];
        if names.is_empty() {
            if let Some(earlier) = index.checked_sub(1).filter(|earlier| anchored[*earlier]) {
                if let Some((_, end, named)) = mentions_on[earlier].last() {
                    if separators_only(&lines[earlier][*end..]) && symbol_line(line, &code[index]) {
                        append_tokens(&mut found, (index, named), &code[index], header.start_line);
                    }
                }
            }
            continue;
        }
        for (position, (start, end, named)) in names.iter().enumerate() {
            let left = position
                .checked_sub(1)
                .map_or(0, |earlier| names[earlier].1);
            let prefix: Vec<_> = code[index]
                .iter()
                .filter(|(code_start, _, _)| *code_start >= left && *code_start < *start)
                .cloned()
                .collect();
            if let Some((_, prefix_end, _)) = prefix.last() {
                if link_is_in(&line[*prefix_end..*start]) {
                    append_tokens(&mut found, (index, named), &prefix, header.start_line);
                }
            }

            let mut tokens = Vec::new();
            if line[..*start].trim_matches(|c: char| c.is_whitespace() || c == '`') == "in"
                || index
                    .checked_sub(1)
                    .and_then(|earlier| lines.get(earlier))
                    .is_some_and(|earlier| earlier.trim_end().ends_with(" in"))
            {
                if let Some(earlier) = index.checked_sub(1).filter(|earlier| anchored[*earlier]) {
                    let tail: Vec<_> = mentions_on[earlier].last().map_or_else(
                        || code[earlier].clone(),
                        |last_path| {
                            code[earlier]
                                .iter()
                                .filter(|(code_start, _, _)| *code_start >= last_path.0)
                                .cloned()
                                .collect()
                        },
                    );
                    tokens.splice(0..0, tail);
                }
            }

            let next = names
                .get(position + 1)
                .map(|next| (index, next.0))
                .or_else(|| {
                    (index + 1..lines.len()).find_map(|later| {
                        anchored[later]
                            .then(|| mentions_on[later].first().map(|next| (later, next.0)))
                            .flatten()
                    })
                });
            let suffix: Vec<_> = code[index]
                .iter()
                .filter(|(code_start, code_end, _)| {
                    if *code_start < *end {
                        return false;
                    }
                    let direct = line[*end..*code_start]
                        .trim_matches(|c: char| c.is_whitespace() || matches!(c, '`' | ',' | ';'))
                        .is_empty();
                    direct
                        && next.is_none_or(|(later, next_start)| {
                            let between = if later == index {
                                if *code_start >= next_start {
                                    return false;
                                }
                                line[*code_end..next_start].to_string()
                            } else {
                                format!("{}\n{}", &line[*code_end..], &lines[later][..next_start])
                            };
                            !link_is_in(&between)
                        })
                })
                .cloned()
                .collect();
            tokens.extend(suffix);

            if tokens.is_empty()
                && line[*end..]
                    .trim_matches(|c: char| c.is_whitespace() || matches!(c, '`' | ';' | ',' | '.'))
                    .is_empty()
            {
                if let Some((later, next_start)) = next.filter(|(later, _)| *later == index + 1) {
                    let leading: Vec<_> = code[later]
                        .iter()
                        .filter(|(code_start, _, _)| *code_start < next_start)
                        .cloned()
                        .collect();
                    if leading.last().is_some_and(|(_, leading_end, _)| {
                        !link_is_in(&lines[later][*leading_end..next_start])
                    }) {
                        tokens.extend(leading);
                    }
                }
            }
            append_tokens(&mut found, (index, named), &tokens, header.start_line);
        }
    }
    found
}
fn append_tokens(
    found: &mut Vec<HeaderSymbol>,
    target: (usize, &Named),
    tokens: &[(usize, usize, String)],
    start_line: usize,
) {
    let (line, named) = target;
    found.extend(tokens.iter().map(|(_, _, symbol)| HeaderSymbol {
        line: line + start_line,
        symbol: symbol.clone(),
        named: named.clone(),
    }));
}

fn symbol_line(line: &str, code: &[(usize, usize, String)]) -> bool {
    if code.is_empty() {
        return false;
    }
    let mut spans: Vec<(usize, usize)> =
        code.iter().map(|(start, end, _)| (*start, *end)).collect();
    spans.sort_unstable_by_key(|(start, _)| *start);
    let mut cursor = 0;
    for (start, end) in spans {
        if !separators_only(&line[cursor..start]) {
            return false;
        }
        cursor = end;
    }
    separators_only(&line[cursor..])
}

fn separators_only(text: &str) -> bool {
    text.trim_matches(|c: char| {
        c.is_whitespace() || matches!(c, '`' | ',' | ';' | '.' | '\\' | '*')
    })
    .is_empty()
}

fn header_code_on(line: &str, backticked_only: bool) -> Vec<(usize, usize, String)> {
    let mut offset = 0;
    let mut occupied = Vec::new();
    let mut found = Vec::new();
    for (at, span) in line.split('`').enumerate() {
        let start = offset;
        offset += span.len() + 1;
        if at % 2 == 1 {
            occupied.push((start, start + span.len()));
            if is_header_code(span) {
                found.push((start, start + span.len(), span.to_string()));
            }
        }
    }
    if backticked_only {
        return found;
    }
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if !(bytes[at].is_ascii_alphanumeric() || matches!(bytes[at], b'_' | b':')) {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len()
            && (bytes[at].is_ascii_alphanumeric() || matches!(bytes[at], b'_' | b':'))
        {
            at += 1;
        }
        let word = &line[start..at];
        if is_bare_symbol(word)
            && !occupied
                .iter()
                .any(|(begin, end)| start < *end && at > *begin)
        {
            found.push((start, at, word.to_string()));
        }
    }
    found
}

fn is_header_code(span: &str) -> bool {
    !span.ends_with(".rs")
        && !span.contains(char::is_whitespace)
        && span.split("::").all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

fn anchor_lines(lines: &[&str]) -> Vec<bool> {
    let mut anchored = vec![false; lines.len()];
    let mut active = false;
    for (index, line) in lines.iter().enumerate() {
        if [
            "Rust anchors:",
            "Rust owner:",
            "Rust owners:",
            "Rust:",
            "The code:",
            "This models",
            "Code it models",
        ]
        .iter()
        .any(|trigger| line.contains(trigger))
        {
            active = true;
        }
        if active && line.trim().is_empty() {
            active = false;
            continue;
        }
        anchored[index] = active;
    }
    anchored
}

fn link_is_in(text: &str) -> bool {
    text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '`' | ';' | ',' | '(' | ')' | ':'))
        .split_whitespace()
        .last()
        == Some("in")
}

#[cfg(test)]
fn beside_source(path: &str, line: usize, beside: Option<&(usize, String)>) -> String {
    beside
        .filter(|(at, _)| *at == line)
        .map_or_else(|| path.to_string(), |(_, source)| source.clone())
}

struct ModelHeader {
    text: String,
    start_line: usize,
    backticked_only: bool,
}

fn model_header(text: &str) -> Option<ModelHeader> {
    lean_model_header(text).or_else(|| tla_model_header(text))
}

fn lean_model_header(text: &str) -> Option<ModelHeader> {
    let mut offset = 0;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty()
            || trimmed == "import"
            || trimmed.starts_with("import ")
            || trimmed.starts_with("--")
        {
            offset += line.len() + 1;
            continue;
        }
        let marker_len = if trimmed.starts_with("/-!") {
            3
        } else if trimmed.starts_with("/-") {
            2
        } else {
            return None;
        };
        let at = offset + line.len() - trimmed.len();
        let body_at = at + marker_len;
        let body = &text[body_at..];
        let end = body.find("-/")?;
        return Some(ModelHeader {
            text: body[..end].to_string(),
            start_line: text[..body_at].matches('\n').count() + 1,
            backticked_only: true,
        });
    }
    None
}

fn tla_model_header(text: &str) -> Option<ModelHeader> {
    let lines: Vec<&str> = text.lines().collect();
    let module = lines.iter().position(|line| {
        let line = line.trim_start();
        line.starts_with("----") && line.contains(" MODULE ")
    })?;
    let first = module + 1;
    let mut end = first;
    while let Some(line) = lines.get(end) {
        let line = line.trim_start();
        if !(line.is_empty() || line.starts_with("\\*") || line.starts_with("EXTENDS")) {
            break;
        }
        end += 1;
    }
    (end > first).then(|| ModelHeader {
        text: lines[first..end].join("\n"),
        start_line: first + 1,
        backticked_only: false,
    })
}

fn is_code(span: &str) -> bool {
    !span.ends_with(".rs")
        && !span.contains(char::is_whitespace)
        && span.split("::").all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
        && (span.contains("::")
            || span.contains('_')
            || span
                .chars()
                .next()
                .is_some_and(|character| character.is_ascii_uppercase())
            || span.chars().skip(1).any(|c| c.is_ascii_uppercase()))
}

fn is_bare_symbol(span: &str) -> bool {
    (span.contains("::")
        || span.contains('_')
        || (span.chars().skip(1).any(|c| c.is_ascii_uppercase())
            && span.chars().any(|c| c.is_ascii_lowercase())))
        && is_code(span)
}

fn whole(span: &str, named: &Named) -> bool {
    let expected = match &named.repo {
        Some(repo) => format!("{repo}:{}", named.path),
        None => named.path.clone(),
    };
    span.strip_prefix(&expected)
        .is_some_and(|suffix| suffix.is_empty() || line_suffix(suffix))
}

fn line_suffix(suffix: &str) -> bool {
    let Some(lines) = suffix.strip_prefix(':') else {
        return false;
    };
    let mut lines = lines.split('-');
    let Some(start) = lines.next() else {
        return false;
    };
    let number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    number(start) && lines.next().is_none_or(number) && lines.next().is_none()
}

trait CharMatch: Fn(char) -> bool {}

impl<F> CharMatch for F where F: Fn(char) -> bool {}

/// The byte index just past the last char of `text` that `stop` matches.
fn after_last<F>(text: &str, stop: F) -> usize
where
    F: CharMatch,
{
    text.char_indices()
        .rev()
        .find(|&(_, c)| stop(c))
        .map_or(0, |(i, c)| i + c.len_utf8())
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[cfg(test)]
fn source_scopes(path: &str) -> BTreeSet<String> {
    let mut scopes = BTreeSet::new();
    let mut current = path.rsplit_once('/').map(|(dir, _)| dir);
    while let Some(dir) = current {
        if dir.starts_with("crates/") || dir.starts_with("tools/") || dir.starts_with("proofs/") {
            scopes.insert(format!("{dir}/"));
        }
        current = dir.rsplit_once('/').map(|(parent, _)| parent);
    }
    scopes
}

fn repo_before(text: &str, start: usize) -> Option<String> {
    let head = text[..start].strip_suffix(':')?;
    let name_start = after_last(head, |c| {
        !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    let name = &head[name_start..];
    let before = head[..name_start].chars().next_back();
    let free =
        before.is_none_or(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '/' | '.')));
    (!name.is_empty() && free).then(|| name.to_string())
}

/// What a name is checked against.
pub struct Tree {
    root: PathBuf,
    tracked: BTreeSet<String>,
    baseline: BTreeSet<String>,
    locked: Vec<Locked>,
    home: Option<PathBuf>,
}

impl Tree {
    /// `tracked` are repository paths; `baseline` the bare words that look
    /// like file names but are not.
    pub fn new<'a, T, B>(
        tracked: T,
        baseline: B,
        locked: Vec<Locked>,
        home: Option<PathBuf>,
    ) -> Self
    where
        T: IntoIterator<Item = &'a str>,
        B: IntoIterator<Item = &'a str>,
    {
        Self {
            root: super::repository_root(),
            tracked: tracked.into_iter().map(str::to_string).collect(),
            baseline: baseline.into_iter().map(str::to_string).collect(),
            locked,
            home,
        }
    }

    /// Why `named` does not resolve, or `None` when it does.
    pub fn problem(&self, named: &Named) -> Option<String> {
        self.problem_from(None, named)
    }

    /// Why `named` does not resolve from the document at `source`, or `None`.
    pub fn problem_from(&self, source: Option<&str>, named: &Named) -> Option<String> {
        match &named.repo {
            None => self.local(source, &named.path),
            Some(repo) => self.external(repo, &named.path),
        }
    }

    /// The tracked path `named` resolves to from `source`.
    pub fn resolved(&self, source: Option<&str>, named: &Named) -> Option<String> {
        let Some(repo) = &named.repo else {
            if let Some(beside) = self.resolves_beside_path(source, &named.path) {
                return Some(beside);
            }
            let matches: Vec<&str> = self.matches(&named.path).collect();
            return match matches.as_slice() {
                [found] => Some((*found).to_string()),
                _ => None,
            };
        };
        let packages: Vec<&Locked> = self.locked.iter().filter(|p| p.name == *repo).collect();
        let home = self.home.as_ref()?;
        packages.iter().find_map(|package| {
            let root = pinned::source_root(home, package)?;
            Path::new(&root)
                .join(&named.path)
                .is_file()
                .then(|| format!("{repo}:{}", named.path))
        })
    }

    /// Why `symbol` is not declared by the tracked file `path`, or `None`.
    pub fn symbol_problem(&self, path: &str, symbol: &str) -> Option<String> {
        super::problems(&self.root, &format!("{path} `{symbol}`"))
            .into_iter()
            .next()
    }

    #[cfg(test)]
    fn unique_in_scopes(&self, path: &str, scopes: &BTreeSet<String>) -> Option<String> {
        let mut ordered: Vec<&String> = scopes.iter().collect();
        ordered.sort_by_key(|scope| std::cmp::Reverse(scope.len()));
        for scope in ordered {
            let matches: Vec<&str> = self
                .matches(path)
                .filter(|tracked| tracked.as_bytes().starts_with(scope.as_bytes()))
                .collect();
            match matches.as_slice() {
                [found] => return Some((*found).to_string()),
                [] => continue,
                _ => return None,
            }
        }
        None
    }

    fn local(&self, source: Option<&str>, path: &str) -> Option<String> {
        if self.resolves_beside_path(source, path).is_some() {
            return None;
        }
        let base = path.rsplit('/').next().unwrap_or(path);
        let matches: Vec<&str> = self.matches(path).collect();
        match matches.as_slice() {
            [_] => return None,
            [] if self.baseline.contains(base) => return None,
            [] => {}
            _ => {
                return Some(format!(
                    "`{path}` is ambiguous; add enough trailing path to name one tracked file"
                ));
            }
        }
        let module = format!("{}/mod.rs", path.trim_end_matches(".rs"));
        if let [found] = self.matches(&module).collect::<Vec<_>>().as_slice() {
            return Some(format!("`{path}` is now the directory module `{found}`"));
        }
        Some(format!("`{path}` names no tracked file"))
    }

    fn resolves_beside_path(&self, source: Option<&str>, path: &str) -> Option<String> {
        let source = source?;
        if ["crates/", "tools/", "proofs/"]
            .iter()
            .any(|root| path.starts_with(root))
        {
            return self.tracked.contains(path).then(|| path.to_string());
        }
        let mut dir = source.rsplit_once('/').map(|(dir, _)| dir);
        while let Some(current) = dir {
            if self.tracked.contains(&format!("{current}/{path}")) {
                return Some(format!("{current}/{path}"));
            }
            dir = current.rsplit_once('/').map(|(parent, _)| parent);
        }
        None
    }

    fn matches<'a>(&'a self, path: &'a str) -> impl Iterator<Item = &'a str> {
        self.tracked
            .iter()
            .map(String::as_str)
            .filter(move |tracked| {
                *tracked == path
                    || tracked
                        .strip_suffix(path)
                        .is_some_and(|prefix| prefix.ends_with('/'))
            })
    }

    fn external(&self, repo: &str, path: &str) -> Option<String> {
        let packages: Vec<&Locked> = self.locked.iter().filter(|p| p.name == repo).collect();
        if packages.is_empty() {
            return (!FOREIGN.iter().any(|(name, _)| *name == repo))
                .then(|| format!("`{repo}:{path}`: `{repo}` is neither in Cargo.lock nor a listed foreign repository"));
        }
        let Some(home) = &self.home else {
            return Some(format!(
                "`{repo}:{path}`: no cargo home to find `{repo}`'s source in"
            ));
        };
        packages.iter().find_map(|package| {
            if package.source.is_none() {
                return Some(format!(
                    "`{repo}:{path}`: `{repo}` is a workspace crate; name its repository path"
                ));
            }
            let found = pinned::source_root(home, package);
            let at = format!("{repo} {}", package.version);
            match found {
                None => Some(format!(
                    "`{repo}:{path}`: the source of {at} is not fetched; run `cargo fetch`"
                )),
                Some(root) if !Path::new(&root).join(path).is_file() => {
                    Some(format!("`{repo}:{path}` names no file in {at}"))
                }
                Some(_) => None,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use super::*;
    use crate::anchor::repository_root;

    fn named(repo: Option<&str>, path: &str) -> Named {
        Named {
            repo: repo.map(str::to_string),
            path: path.to_string(),
        }
    }

    fn found(text: &str) -> Vec<Named> {
        mentions(text).into_iter().map(|(_, named)| named).collect()
    }

    #[test]
    fn mentions_read_bare_names_paths_and_dependency_paths() {
        assert_eq!(
            found("drain.rs:12 and crates/db/src/a.rs::f, then regolith:src/sync/once_cell.rs:78."),
            vec![
                named(None, "drain.rs"),
                named(None, "crates/db/src/a.rs"),
                named(Some("regolith"), "src/sync/once_cell.rs"),
            ]
        );
        assert_eq!(
            found("(acp-light-client:src/term.rs certify)"),
            vec![named(Some("acp-light-client"), "src/term.rs")]
        );
    }

    #[test]
    fn mentions_skip_urls_rust_paths_and_braces() {
        assert_eq!(found("https://github.com/x/y/blob/main/src/a.rs"), vec![]);
        assert_eq!(found("db::merge::x.rs"), vec![named(None, "x.rs")]);
        assert_eq!(found("one—a.rs"), vec![named(None, "a.rs")]);
        assert_eq!(
            found("../block/a.rs and /.../b.rs"),
            vec![named(None, "block/a.rs"), named(None, "b.rs")]
        );
        assert_eq!(found("crates/x/{a,b}.rs and a.rsx and Foo.rs"), vec![]);
    }

    #[test]
    fn backticks_count_only_a_whole_name() {
        let text = "one `a.rs`, then\n`regolith:src/b.rs:78` and `see c.rs`\n\
                    `d.rs:526-530` and `e.rs:` and `f.rs::1`";
        let names: Vec<(usize, Named)> = backticked(text);
        assert_eq!(
            names,
            vec![
                (1, named(None, "a.rs")),
                (2, named(Some("regolith"), "src/b.rs")),
                (3, named(None, "d.rs"))
            ]
        );
    }

    #[test]
    fn model_headers_pair_symbols_with_the_nearest_source_file() {
        let text = r#"import Demo

/-!
Rust anchors: `Queue::push` and `Queue::pop` in crates/demo/src/queue.rs; ExactMatch is prose.
The other queue's `Queue` anchors in
`crates/demo/src/other.rs`.
-/
theorem later := True
"#;
        let pairs = header_symbols(text);
        assert_eq!(
            pairs,
            vec![
                HeaderSymbol {
                    line: 4,
                    symbol: "Queue::push".into(),
                    named: named(None, "crates/demo/src/queue.rs"),
                },
                HeaderSymbol {
                    line: 4,
                    symbol: "Queue::pop".into(),
                    named: named(None, "crates/demo/src/queue.rs"),
                },
                HeaderSymbol {
                    line: 6,
                    symbol: "Queue".into(),
                    named: named(None, "crates/demo/src/other.rs"),
                },
            ]
        );
    }

    #[test]
    fn a_lean_model_header_follows_its_imports() {
        let text = r#"import Demo

/-
Rust anchors: `Queue::push` in `crates/demo/src/queue.rs`.
-/
theorem later := True
"#;
        assert_eq!(
            header_symbols(text),
            vec![HeaderSymbol {
                line: 4,
                symbol: "Queue::push".into(),
                named: named(None, "crates/demo/src/queue.rs"),
            }]
        );
    }

    #[test]
    fn header_symbols_pair_symbol_only_lines_with_the_path_beside_them() {
        let text = r#"import Demo

/-
Rust anchors: `crates/demo/src/first.rs`
`First::call`, `first_call`;
`crates/demo/src/second.rs`
`second_call`.
`Next::Thing`
in `crates/demo/src/third.rs`.
`crates/demo/src/fourth.rs`
`fourth_call`.
-/
"#;
        let pairs = header_symbols(text);
        let got: Vec<_> = pairs
            .iter()
            .map(|pair| (pair.symbol.as_str(), pair.named.path.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("First::call", "crates/demo/src/first.rs"),
                ("first_call", "crates/demo/src/first.rs"),
                ("second_call", "crates/demo/src/second.rs"),
                ("Next::Thing", "crates/demo/src/third.rs"),
                ("fourth_call", "crates/demo/src/fourth.rs"),
            ]
        );
    }

    #[test]
    fn a_tla_symbol_only_line_pairs_with_the_path_beside_it() {
        let text = r#"---------------- MODULE Demo ----------------
\* Rust anchors: crates/demo/src/queue.rs
\* `Queue::push`, `queue_pop`;
EXTENDS Naturals
"#;
        let pairs = header_symbols(text);
        let got: Vec<_> = pairs
            .iter()
            .map(|pair| (pair.symbol.as_str(), pair.named.path.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Queue::push", "crates/demo/src/queue.rs"),
                ("queue_pop", "crates/demo/src/queue.rs"),
            ]
        );
    }

    #[test]
    fn a_tla_model_header_follows_any_length_module_rule() {
        let text = r#"--------------------------- MODULE Demo ---------------------------
EXTENDS Naturals
\* Rust anchors: `Records::providers` in proofs/src/anchor/prose.rs.

Next == TRUE
"#;
        assert_eq!(
            header_symbols(text),
            vec![HeaderSymbol {
                line: 3,
                symbol: "Records::providers".into(),
                named: named(None, "proofs/src/anchor/prose.rs"),
            }]
        );
    }

    #[test]
    fn a_header_symbol_must_resolve_in_the_tracked_fixture() {
        let text = r#"-------------------- MODULE Demo --------------------
\* Rust anchors: `header_symbols_missing` in proofs/src/anchor/prose.rs.
EXTENDS Naturals
"#;
        let symbol = header_symbols(text).pop().unwrap();
        assert_eq!(symbol.symbol, "header_symbols_missing");
        let problem = tree(vec![], None)
            .symbol_problem("proofs/src/anchor/prose.rs", &symbol.symbol)
            .unwrap();
        assert!(
            problem.contains("no `header_symbols_missing` declared"),
            "{problem}"
        );
    }

    #[test]
    fn a_beside_name_only_follows_the_previous_name_on_its_line() {
        let previous = (7, "crates/database/db/src/index/manager/mod.rs".to_string());
        assert_eq!(
            beside_source("proofs/tla/SharedQuantizer.tla", 7, Some(&previous)),
            previous.1
        );
        assert_eq!(
            beside_source("proofs/tla/SharedQuantizer.tla", 8, Some(&previous)),
            "proofs/tla/SharedQuantizer.tla"
        );
    }

    #[test]
    fn a_header_symbol_must_be_declared_by_its_file() {
        let tree = tree(vec![], None);
        assert_eq!(
            tree.symbol_problem("proofs/src/anchor/prose.rs", "header_symbols"),
            None
        );
        let problem = tree
            .symbol_problem("proofs/src/anchor/prose.rs", "header_symbols_missing")
            .unwrap();
        assert!(
            problem.contains("no `header_symbols_missing` declared"),
            "{problem}"
        );
    }

    fn tree(locked: Vec<Locked>, home: Option<PathBuf>) -> Tree {
        Tree::new(
            [
                "crates/db/src/index/deferred/drain.rs",
                "crates/p2p/src/sync/pending_store/mod.rs",
            ],
            ["defradb.rs"],
            locked,
            home,
        )
    }

    fn header_path(
        tree: &Tree,
        source: &str,
        scopes: &BTreeSet<String>,
        symbol: &HeaderSymbol,
    ) -> Option<String> {
        let direct = tree
            .resolved(Some(source), &symbol.named)
            .or_else(|| tree.unique_in_scopes(&symbol.named.path, scopes));
        if let Some(direct) = direct {
            return Some(direct);
        }
        if symbol.named.repo.is_some() {
            return None;
        }
        let mut matching = tree
            .matches(&symbol.named.path)
            .filter(|path| tree.symbol_problem(path, &symbol.symbol).is_none());
        let found = matching.next()?.to_string();
        matching.next().is_none().then_some(found)
    }

    #[test]
    fn a_local_name_resolves_by_its_trailing_path() {
        let tree = tree(vec![], None);
        for path in [
            "drain.rs",
            "deferred/drain.rs",
            "crates/db/src/index/deferred/drain.rs",
            "defradb.rs",
        ] {
            assert_eq!(tree.problem(&named(None, path)), None, "{path}");
        }
        assert!(tree
            .problem(&named(None, "manager/drain.rs"))
            .unwrap()
            .contains("names no tracked file"));
        assert!(tree
            .problem(&named(None, "replace.rs"))
            .unwrap()
            .contains("names no tracked file"));
    }

    #[test]
    fn a_module_moved_into_a_directory_is_named_by_its_mod_rs() {
        let tree = tree(vec![], None);
        let problem = tree.problem(&named(None, "sync/pending_store.rs")).unwrap();
        assert!(
            problem.contains("directory module `crates/p2p/src/sync/pending_store/mod.rs`"),
            "{problem}"
        );
        assert_eq!(tree.problem(&named(None, "pending_store/mod.rs")), None);
    }

    #[test]
    fn an_ambiguous_suffix_must_name_enough_path() {
        let tree = Tree::new(
            [
                "crates/alpha/src/drain.rs",
                "crates/beta/src/drain.rs",
                "crates/beta/src/keep.rs",
            ],
            [],
            vec![],
            None,
        );
        let problem = tree.problem(&named(None, "drain.rs")).unwrap();
        assert!(problem.contains("is ambiguous"), "{problem}");
        let problem = tree.problem(&named(None, "src/drain.rs")).unwrap();
        assert!(problem.contains("is ambiguous"), "{problem}");
        assert_eq!(tree.problem(&named(None, "beta/src/drain.rs")), None);
        assert_eq!(tree.problem(&named(None, "crates/beta/src/drain.rs")), None);
    }

    #[test]
    fn an_external_name_resolves_in_the_pinned_source_only() {
        let home = std::env::temp_dir().join(format!("conformance-prose-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        let root = home.join("registry/src/index-1/regolith-0.2.5");
        fs::create_dir_all(root.join("src/sync")).unwrap();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        fs::write(root.join("src/sync/once_cell.rs"), "").unwrap();
        let old = home.join("registry/src/index-1/regolith-0.2.1/src");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("atom.rs"), "").unwrap();
        let locked = pinned::locked(
            "[[package]]\nname = \"regolith\"\nversion = \"0.2.5\"\nsource = \"registry+x\"\n\
             [[package]]\nname = \"db\"\nversion = \"0.1.0\"\n\
             [[package]]\nname = \"nuclei\"\nversion = \"0.5.9\"\nsource = \"registry+x\"\n",
        );
        let tree = tree(locked, Some(home.clone()));
        assert_eq!(
            tree.problem(&named(Some("regolith"), "src/sync/once_cell.rs")),
            None
        );
        let cases = [
            (
                named(Some("regolith"), "src/atom.rs"),
                "names no file in regolith 0.2.5",
            ),
            (
                named(Some("nuclei"), "src/coop.rs"),
                "the source of nuclei 0.5.9 is not fetched",
            ),
            (named(Some("db"), "src/lib.rs"), "is a workspace crate"),
            (
                named(Some("kovan"), "src/atom.rs"),
                "neither in Cargo.lock nor a listed foreign",
            ),
        ];
        for (name, expected) in cases {
            let problem = tree.problem(&name).unwrap_or_default();
            assert!(problem.contains(expected), "{name:?}: {problem}");
        }
        assert_eq!(
            tree.problem(&named(Some("gents"), "crates/gents/src/watcher.rs")),
            None
        );
        fs::remove_dir_all(&home).unwrap();
    }

    /// The checker's own fixtures name files that do not exist on purpose.
    fn is_fixture(path: &str) -> bool {
        path == "proofs/src/anchor.rs" || path.starts_with("proofs/src/anchor/")
    }

    fn git(folder: &Path) -> Command {
        let mut command = Command::new("git");
        command.current_dir(folder);
        // A git hook or `git rebase -x` exports these, and they name a repository whatever the folder is.
        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
        ] {
            command.env_remove(variable);
        }
        command
    }

    /// `git ls-files -z` of the repository at `folder`. A listing that fails or
    /// is empty would check no file and pass, so both panic.
    fn git_listing(folder: &Path) -> String {
        let listing = git(folder)
            // A repository above `folder` must not answer for it, so name its own.
            .args(["--git-dir=.git", "ls-files", "-z"])
            // git's error text in English, whatever the caller's locale.
            .env("LC_ALL", "C")
            .output()
            .expect("git ls-files runs: run this test in a git checkout");
        assert!(
            listing.status.success(),
            "`git ls-files` failed in {}: run this test in a git checkout. git said: {}",
            folder.display(),
            String::from_utf8_lossy(&listing.stderr)
        );
        assert!(
            !listing.stdout.is_empty(),
            "`git ls-files` listed no files: run this test in a git checkout ({})",
            folder.display()
        );
        String::from_utf8(listing.stdout).expect("tracked paths are UTF-8")
    }

    fn init(folder: &Path) {
        let status = git(folder).args(["init", "--quiet"]).status().unwrap();
        assert!(status.success());
    }

    #[test]
    #[should_panic(
        expected = "run this test in a git checkout. git said: fatal: not a git repository"
    )]
    fn a_folder_without_a_repository_is_not_listed() {
        let outer = tempfile::tempdir().unwrap();
        init(outer.path());
        // git splits its path lists on `:`, so the listing must not rely on one. Windows can't create the name.
        let parent = if cfg!(unix) { "with:colon" } else { "parent" };
        let folder = outer.path().join(parent).join("copy");
        fs::create_dir_all(&folder).unwrap();
        git_listing(&folder);
    }

    #[test]
    #[should_panic(expected = "`git ls-files` listed no files: run this test in a git checkout")]
    fn an_empty_repository_is_not_listed() {
        let folder = tempfile::tempdir().unwrap();
        init(folder.path());
        git_listing(folder.path());
    }

    #[test]
    fn every_source_file_named_in_prose_resolves() {
        let root = repository_root();
        let listing = git_listing(&root);
        let tracked: Vec<&str> = listing
            .split('\0')
            .filter(|path| !path.is_empty())
            .collect();
        let baseline =
            fs::read_to_string(root.join("proofs/anchor-baseline.txt")).unwrap_or_default();
        let words = baseline
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'));
        let lock = fs::read_to_string(root.join("Cargo.lock")).expect("Cargo.lock is tracked");
        let tree = Tree::new(
            tracked.iter().copied(),
            words,
            pinned::locked(&lock),
            pinned::cargo_home(),
        );
        let mut problems = Vec::new();
        for path in &tracked {
            let prose = path.starts_with("proofs/") || *path == "SURVEY.md";
            let docs = path.starts_with("crates/") || path.starts_with("tools/");
            if !(prose || docs) || is_fixture(path) {
                continue;
            }
            let Ok(text) = fs::read_to_string(root.join(path)) else {
                continue;
            };
            let names = if prose {
                mentions(&text)
            } else {
                backticked(&text)
            };
            let mut scopes = BTreeSet::new();
            scopes.extend(source_scopes(path));
            for (_, name) in &names {
                if let Some(resolved) = tree.resolved(Some(path), name) {
                    scopes.extend(source_scopes(&resolved));
                }
            }
            let header = header_symbols(&text);
            let mut declared = BTreeMap::new();
            for symbol in &header {
                if let Some(resolved) = header_path(&tree, path, &scopes, symbol) {
                    declared.insert(symbol.named.path.clone(), resolved);
                }
            }
            let mut beside: Option<(usize, String)> = None;
            for (line, name) in names {
                let source = beside_source(path, line, beside.as_ref());
                let resolved = tree
                    .resolved(Some(&source), &name)
                    .or_else(|| tree.unique_in_scopes(&name.path, &scopes))
                    .or_else(|| declared.get(&name.path).cloned());
                if let Some(resolved) = resolved {
                    beside = Some((line, resolved));
                } else if let Some(problem) = tree.problem_from(Some(&source), &name) {
                    problems.push(format!("{path}:{line}: {problem}"));
                }
            }
            for symbol in header {
                let Some(resolved) = tree
                    .resolved(Some(path), &symbol.named)
                    .or_else(|| tree.unique_in_scopes(&symbol.named.path, &scopes))
                    .or_else(|| declared.get(&symbol.named.path).cloned())
                else {
                    continue;
                };
                if let Some(problem) = tree.symbol_problem(&resolved, &symbol.symbol) {
                    problems.push(format!("{path}:{}: {problem}", symbol.line));
                }
            }
        }
        assert!(
            problems.is_empty(),
            "source files named in prose that resolve to nothing (retarget them; name a dependency's \
             file `crate:path`):\n{}",
            problems.join("\n")
        );
    }

    #[test]
    fn a_document_scope_can_disambiguate_a_bare_suffix() {
        let tree = Tree::new(
            [
                "crates/alpha/src/connect.rs",
                "crates/alpha/tests/connect.rs",
                "crates/beta/src/connect.rs",
            ],
            [],
            vec![],
            None,
        );
        let scopes = BTreeSet::from(["crates/alpha/src/".to_string()]);
        assert_eq!(
            tree.unique_in_scopes("connect.rs", &scopes),
            Some("crates/alpha/src/connect.rs".into())
        );
    }
}
