//! `share`, `decrypt` and `finalize`, which DefraDB requires of a document
//! resource and Go does not have (`defra.acp.policy_language.share_decrypt`,
//! `defra.acp.policy_language.finalize`): a Go policy text gets `share` and
//! `decrypt` on every resource that names `read`, each with `read`'s
//! expression, and `finalize` with no expression after `decrypt`, which
//! keeps what the policy meant.

const ADDED: [&str; 2] = ["share", "decrypt"];

const FINALIZE: &str = "finalize";

fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

fn is_item(line: &str, at: usize) -> bool {
    indent(line) == at && line.trim_start_matches(' ').starts_with("- ")
}

/// The permission an item of a `permissions` list names.
fn item_name(lines: &[&str]) -> Option<String> {
    lines.iter().enumerate().find_map(|(i, line)| {
        let mut text = line.trim();
        if i == 0 {
            text = text.strip_prefix('-').unwrap_or(text).trim();
        }
        let name = text.strip_prefix("name:")?.trim().trim_matches(['\'', '"']);
        (!name.is_empty()).then(|| name.to_owned())
    })
}

/// The `[start, end)` line ranges of the items of the list that starts at
/// line `first`, each item at indent `at`.
fn items(lines: &[&str], first: usize, at: usize) -> Vec<(usize, usize)> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    let mut k = first;
    while k < lines.len() {
        let line = lines[k];
        if line.trim().is_empty() {
            let next = (k..lines.len()).find(|&n| !lines[n].trim().is_empty());
            match next {
                Some(n) if indent(lines[n]) > at || is_item(lines[n], at) => {
                    k = n;
                    continue;
                }
                _ => break,
            }
        }
        if is_item(line, at) {
            found.push((k, k + 1));
        } else if indent(line) > at && !found.is_empty() {
            if let Some(last) = found.last_mut() {
                last.1 = k + 1;
            }
        } else {
            break;
        }
        k += 1;
    }
    found
}

/// `text` with `share` and `decrypt` added after `read`, and `finalize`
/// after `decrypt`, in every `permissions` list that names `read` and lacks
/// one of them.
pub fn add(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        out.push(line.to_owned());
        i += 1;
        if line.trim() != "permissions:" {
            continue;
        }
        let Some(first) = (i..lines.len()).find(|&n| !lines[n].trim().is_empty()) else {
            continue;
        };
        let at = indent(lines[first]);
        if at < indent(line) || !is_item(lines[first], at) {
            continue;
        }
        let found = items(&lines, first, at);
        let Some(&(_, end)) = found.last() else {
            continue;
        };
        let names: Vec<Option<String>> = found
            .iter()
            .map(|&(start, stop)| item_name(&lines[start..stop]))
            .collect();
        let has = |name: &str| names.iter().any(|n| n.as_deref() == Some(name));
        let missing: Vec<&str> = ADDED.into_iter().filter(|p| !has(p)).collect();
        let finalize = !has(FINALIZE);
        if !has("read") || (missing.is_empty() && !finalize) {
            continue;
        }
        let bare_finalize = format!("{}- name: {FINALIZE}", " ".repeat(at));
        out.extend(lines[i..first].iter().map(|l| (*l).to_owned()));
        for (&(start, stop), name) in found.iter().zip(&names) {
            out.extend(lines[start..stop].iter().map(|l| (*l).to_owned()));
            let mut decrypt_here = name.as_deref() == Some("decrypt");
            if name.as_deref() == Some("read") {
                for permission in &missing {
                    out.extend(lines[start..stop].iter().map(|l| renamed(l, permission)));
                }
                decrypt_here |= missing.contains(&"decrypt");
            }
            if decrypt_here && finalize {
                out.push(bare_finalize.clone());
            }
        }
        i = end;
    }
    out.join("\n")
}

/// `line` with the `read` its `name:` names replaced by `permission`.
fn renamed(line: &str, permission: &str) -> String {
    match line.find("name:") {
        Some(at) => {
            let (head, tail) = line.split_at(at + "name:".len());
            let spaces = tail.len() - tail.trim_start().len();
            let (gap, value) = tail.split_at(spaces);
            let quote = value.chars().next().filter(|c| *c == '\'' || *c == '"');
            let skip = quote.map_or(0, char::len_utf8);
            match value[skip..].strip_prefix("read") {
                Some(rest) => {
                    let quote = quote.map(String::from).unwrap_or_default();
                    format!("{head}{gap}{quote}{permission}{rest}")
                }
                None => line.to_owned(),
            }
        }
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::add;

    #[test]
    fn adds_both_after_read_with_its_expression() {
        let text = "resources:\n- name: users\n  permissions:\n  - name: delete\n  - expr: reader\n    name: read\n  - name: update\n  relations:\n  - name: reader\n";
        assert_eq!(
            add(text),
            "resources:\n- name: users\n  permissions:\n  - name: delete\n  - expr: reader\n    name: read\n  - expr: reader\n    name: share\n  - expr: reader\n    name: decrypt\n  - name: finalize\n  - name: update\n  relations:\n  - name: reader\n"
        );
    }

    #[test]
    fn adds_only_the_missing_one_and_leaves_a_resource_without_read() {
        let text = "  permissions:\n    - name: read\n    - name: share\n      expr: relay\n  other: x\n- name: group\n  permissions:\n  - name: update\n";
        assert_eq!(
            add(text),
            "  permissions:\n    - name: read\n    - name: decrypt\n    - name: finalize\n    - name: share\n      expr: relay\n  other: x\n- name: group\n  permissions:\n  - name: update\n"
        );
        let full = "  permissions:\n  - name: read\n  - name: share\n  - name: decrypt\n  - name: finalize\n";
        assert_eq!(add(full), full);
        let no_finalize = "  permissions:\n  - name: read\n  - name: share\n  - name: decrypt\n    expr: relay\n  - name: update\n";
        assert_eq!(
            add(no_finalize),
            "  permissions:\n  - name: read\n  - name: share\n  - name: decrypt\n    expr: relay\n  - name: finalize\n  - name: update\n"
        );
    }
}
