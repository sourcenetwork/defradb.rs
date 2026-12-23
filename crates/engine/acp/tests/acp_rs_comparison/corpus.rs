//! Every policy text in the repository: the string literals of its Rust
//! sources that hold a policy, and the fixtures beside this file (texts the
//! tests built at run time, the simulator's policies, and revision chains).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// One case: a chain of policy texts, the genesis first, the last one the
/// revision to check. A single text is a genesis.
#[derive(Clone, Debug)]
pub struct Case {
    pub texts: Vec<String>,
    /// Where the case was found, for people: a file and line, or a test name.
    pub origin: String,
}

impl Case {
    /// Where the case comes from, coarsely: a fixture file, or the first
    /// directories of a source path.
    pub fn area(&self) -> String {
        match self.origin.split_once(": ") {
            Some((fixture, _)) if fixture.ends_with(".policies") => fixture.to_owned(),
            _ => self.origin.split('/').take(3).collect::<Vec<_>>().join("/"),
        }
    }

    /// The first 12 hex digits of the SHA-256 of the texts: what the
    /// allow-list names a case by.
    pub fn key(&self) -> String {
        let mut hasher = Sha256::new();
        for text in &self.texts {
            hasher.update((text.len() as u64).to_be_bytes());
            hasher.update(text.as_bytes());
        }
        hasher
            .finalize()
            .iter()
            .take(6)
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// Every case, by key; a text found in several places keeps its first
/// origin.
pub fn gather() -> BTreeMap<String, Case> {
    let mut cases = BTreeMap::new();
    let root = repository_root();
    let mut sources = Vec::new();
    for top in ["crates", "tools"] {
        rust_files(&root.join(top), &mut sources);
    }
    sources.sort();
    for path in sources {
        let Ok(source) = std::fs::read_to_string(&path) else {
            continue;
        };
        let shown = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .display()
            .to_string();
        for (line, literal) in string_literals(&source) {
            if holds_policy(&literal) {
                add(
                    &mut cases,
                    Case {
                        texts: vec![literal],
                        origin: format!("{shown}:{line}"),
                    },
                );
            }
        }
    }
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/acp_rs_comparison/fixtures");
    let mut names: Vec<PathBuf> = std::fs::read_dir(&fixtures)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    names.sort();
    for path in names {
        let bytes = std::fs::read(&path).unwrap();
        for case in records(&bytes, &path) {
            add(&mut cases, case);
        }
    }
    cases
}

fn add(cases: &mut BTreeMap<String, Case>, case: Case) {
    cases.entry(case.key()).or_insert(case);
}

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            if name != "target"
                && name != "node_modules"
                && !name.to_string_lossy().starts_with('.')
            {
                rust_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// A literal that looks like a whole policy: a `name:` key and a
/// `resources:` key at the same indentation.
fn holds_policy(text: &str) -> bool {
    let keys = |key: &str| -> Vec<usize> {
        text.lines()
            .filter(|line| line.trim_start().starts_with(key))
            .map(|line| line.len() - line.trim_start().len())
            .collect()
    };
    let names = keys("name:");
    keys("resources:")
        .iter()
        .any(|indent| names.contains(indent))
}

/// The fixture records: `%%% <origin>\t<len>,<len>,...\n` and then each
/// text, of that many bytes, followed by a newline.
fn records(bytes: &[u8], path: &Path) -> Vec<Case> {
    let file = path.file_name().unwrap().to_string_lossy().to_string();
    let mut cases = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let end = at + bytes[at..].iter().position(|b| *b == b'\n').unwrap();
        let header = std::str::from_utf8(&bytes[at..end]).unwrap();
        let header = header
            .strip_prefix("%%% ")
            .unwrap_or_else(|| panic!("{file}: {header}"));
        let (origin, lengths) = header.rsplit_once('\t').unwrap();
        at = end + 1;
        let mut texts = Vec::new();
        for length in lengths.split(',') {
            let length: usize = length.parse().unwrap();
            texts.push(String::from_utf8(bytes[at..at + length].to_vec()).unwrap());
            at += length;
            assert_eq!(bytes[at], b'\n', "{file}: {origin}");
            at += 1;
        }
        cases.push(Case {
            texts,
            origin: format!("{file}: {origin}"),
        });
    }
    cases
}

/// Every string literal of a Rust source with the line it starts on, raw
/// strings and escapes read as the compiler reads them. Comments, character
/// literals and lifetimes are skipped.
fn string_literals(source: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut line = 1;
    let mut i = 0;
    let newlines = |from: usize, to: usize| chars[from..to].iter().filter(|c| **c == '\n').count();
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            let start = i;
            let mut depth = 0;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            line += newlines(start, i.min(chars.len()));
        } else if c == '\'' {
            i += char_or_lifetime(&chars, i);
        } else if (c == 'r' || (c == 'b' && next == Some('r')))
            && raw_start(&chars, i).is_some()
            && !ident_before(&chars, i)
        {
            let (hashes, body) = raw_start(&chars, i).unwrap();
            let closing: Vec<char> = std::iter::once('"')
                .chain(std::iter::repeat_n('#', hashes))
                .collect();
            let mut end = body;
            while end < chars.len() && chars[end..].iter().take(closing.len()).ne(closing.iter()) {
                end += 1;
            }
            out.push((line, chars[body..end].iter().collect()));
            line += newlines(i, end);
            i = end + closing.len();
        } else if c == '"' {
            let start = i;
            let (text, end) = cooked(&chars, i + 1);
            out.push((line, text));
            line += newlines(start, end);
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

fn ident_before(chars: &[char], i: usize) -> bool {
    i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_')
}

/// At `r"`, `r#"`, `br"` ...: the number of `#` and where the body starts.
fn raw_start(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let mut at = i + if chars[i] == 'b' { 2 } else { 1 };
    let mut hashes = 0;
    while chars.get(at) == Some(&'#') {
        hashes += 1;
        at += 1;
    }
    (chars.get(at) == Some(&'"')).then_some((hashes, at + 1))
}

/// How many characters a `'` starts: a character literal, or a lifetime's
/// quote alone.
fn char_or_lifetime(chars: &[char], i: usize) -> usize {
    match (chars.get(i + 1), chars.get(i + 2)) {
        (Some('\\'), _) => {
            let mut at = i + 2;
            while at < chars.len() && chars[at] != '\'' {
                at += 1;
            }
            at + 1 - i
        }
        (Some(_), Some('\'')) => 3,
        _ => 1,
    }
}

/// A `"..."` literal's text from just after its opening quote, and where it
/// ends (after the closing quote).
fn cooked(chars: &[char], mut i: usize) -> (String, usize) {
    let mut text = String::new();
    while i < chars.len() {
        match chars[i] {
            '"' => return (text, i + 1),
            '\\' => {
                let escape = chars.get(i + 1).copied().unwrap_or('\\');
                i += 2;
                match escape {
                    'n' => text.push('\n'),
                    't' => text.push('\t'),
                    'r' => text.push('\r'),
                    '0' => text.push('\0'),
                    '\n' => {
                        while i < chars.len() && chars[i].is_whitespace() {
                            i += 1;
                        }
                    }
                    'x' => {
                        let hex: String = chars[i..i + 2].iter().collect();
                        text.push(u8::from_str_radix(&hex, 16).unwrap() as char);
                        i += 2;
                    }
                    'u' => {
                        let close = i + chars[i..].iter().position(|c| *c == '}').unwrap();
                        let hex: String =
                            chars[i + 1..close].iter().filter(|c| **c != '_').collect();
                        text.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                        i = close + 1;
                    }
                    other => text.push(other),
                }
            }
            c => {
                text.push(c);
                i += 1;
            }
        }
    }
    (text, i)
}

#[test]
fn the_literal_reader_reads_rust_strings() {
    let source = "// \"no\"\nlet a = 'x'; let b: &'static str = \"a\\nb\\\"c\";\nlet c = r#\"x \"q\" y\"#; /* \"no\" */ let d = \"one \\\n    two\";";
    let found: Vec<(usize, String)> = string_literals(source);
    assert_eq!(
        found,
        vec![
            (2, "a\nb\"c".to_owned()),
            (3, "x \"q\" y".to_owned()),
            (3, "one two".to_owned()),
        ]
    );
}
